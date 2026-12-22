#!/usr/bin/env bash
# WP-08 扩展测试：R-31 内置五笔 86（码表型方案）。
# 覆盖：码表数据解析/校验/查询/余码/反查（core）、四码唯一自动上屏可关、
#       第五码顶字、标点顶字（候选顶字）、空码提示、余码提示可关、z 临时拼音、
#       与拼音用户词库隔离、配置键默认值与映射、FFI 全链路与回退、
#       码表构建/确定性/损坏拒绝、CLI 隔离配置验证、设置窗口方案可用性校验。
# 用法: scripts/v02-wubi-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
pass=0
fail=0

run_group() {
    # $1=说明 $2=包名 $3=测试过滤词
    local label="$1" pkg="$2" filter="$3"
    if cargo test --release -p "$pkg" "$filter" -- --nocapture > /tmp/rstype-v02w-$$-$pass.log 2>&1; then
        local n
        n=$(grep -o 'test result: ok\. [0-9]* passed' /tmp/rstype-v02w-$$-$pass.log | grep -o '[0-9]*' | head -1)
        if [ "${n:-0}" -gt 0 ]; then
            echo "OK: $label（${n} 个用例）"
            pass=$((pass + 1))
        else
            echo "FAIL: $label（过滤后 0 个用例）"
            tail -10 /tmp/rstype-v02w-$$-$pass.log
            fail=$((fail + 1))
        fi
    else
        echo "FAIL: $label"
        tail -20 /tmp/rstype-v02w-$$-$pass.log
        fail=$((fail + 1))
    fi
    rm -f /tmp/rstype-v02w-$$-$pass.log
}

run_group "R-31 码表数据解析/查询/余码/反查与损坏拒绝（core）" rstype-core "codetable"
run_group "R-31 五笔规则：自动上屏/顶字/空码/z 临时拼音/隔离（core）" rstype-core "wubi"
run_group "R-31 五笔规则配置键默认值与映射（config）" rstype-config "wubi"
run_group "R-31 五笔 FFI 规则/回退/拼音词库隔离" rstype-ffi "wubi_ffi"

CLI="$ROOT/target/release/rstype-cli"
DICT="$ROOT/target/release/rstype-dict"
TMP="$(mktemp -d /tmp/rstype-wubi-cli-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
LEX="$ROOT/data/lexicon.bin"
[ -f "$LEX" ] || LEX="$HOME/.local/share/rstype/lexicon.bin"
OUT="$ROOT/data/schemes"
DICT_SRC="$ROOT/.cache/wubi/wubi86.dict.yaml"
DICT98_SRC="$ROOT/.cache/wubi98/wubi98.dict.yaml"

pipe_fail=0
if [ ! -x "$CLI" ] || [ ! -x "$DICT" ] || [ ! -f "$LEX" ]; then
    echo "FAIL: 五笔验证缺少依赖（cli=$([ -x "$CLI" ] && echo ok || echo missing)，dict=$([ -x "$DICT" ] && echo ok || echo missing)，lexicon=$([ -f "$LEX" ] && echo ok || echo missing)）"
    pipe_fail=1
else
    # 1) 码表源：缺失时自动获取（rime-wubi / wubi98，LGPL-3.0）
    if [ ! -s "$DICT_SRC" ] || [ ! -s "$DICT98_SRC" ]; then
        "$ROOT/scripts/fetch-wubi.sh" || true
    fi
    if [ ! -s "$DICT_SRC" ] || [ ! -s "$DICT98_SRC" ]; then
        echo "FAIL: 缺少五笔码表源（86=$DICT_SRC，98=$DICT98_SRC；scripts/fetch-wubi.sh 获取失败）"
        pipe_fail=1
    else
        # 2) 构建到临时目录 + 仓库产物（缺失时重建）+ 确定性逐字节一致（86 / 98）
        if ! "$DICT" build-wubi --dict "$DICT_SRC" --id wubi86 --name 五笔86 --out "$TMP/wubi86.scheme" >"$TMP/build.txt" 2>&1; then
            echo "FAIL: build-wubi 86 失败"; tail -5 "$TMP/build.txt"; pipe_fail=1
        fi
        if ! "$DICT" build-wubi --dict "$DICT98_SRC" --id wubi98 --name 五笔98 --out "$TMP/wubi98.scheme" >"$TMP/build98.txt" 2>&1; then
            echo "FAIL: build-wubi 98 失败"; tail -5 "$TMP/build98.txt"; pipe_fail=1
        fi
        if [ ! -f "$OUT/wubi86.scheme" ]; then
            "$DICT" build-wubi --dict "$DICT_SRC" --id wubi86 --name 五笔86 --out "$OUT/wubi86.scheme" >/dev/null 2>&1 || true
        fi
        if [ ! -f "$OUT/wubi98.scheme" ]; then
            "$DICT" build-wubi --dict "$DICT98_SRC" --id wubi98 --name 五笔98 --out "$OUT/wubi98.scheme" >/dev/null 2>&1 || true
        fi
        if [ ! -f "$OUT/wubi86.scheme" ] || ! cmp -s "$OUT/wubi86.scheme" "$TMP/wubi86.scheme"; then
            echo "FAIL: wubi86.scheme 缺失或重新构建结果不一致"; pipe_fail=1
        fi
        if [ ! -f "$OUT/wubi98.scheme" ] || ! cmp -s "$OUT/wubi98.scheme" "$TMP/wubi98.scheme"; then
            echo "FAIL: wubi98.scheme 缺失或重新构建结果不一致"; pipe_fail=1
        fi
        # 3) check-scheme 自检（含真实编码/余码样例）与损坏拒绝
        if ! "$DICT" check-scheme "$TMP/wubi86.scheme" "$TMP/wubi98.scheme" >"$TMP/check.txt" 2>&1; then
            echo "FAIL: check-scheme 失败"; tail -5 "$TMP/check.txt"; pipe_fail=1
        fi
        for pat in "id=wubi86" "名称=五笔86" "id=wubi98" "名称=五笔98" "码表型" "条目 93352" "编码 79665" "条目 91571" "编码 73770" "方案自检完成: 2 个文件全部通过"; do
            grep -qF "$pat" "$TMP/check.txt" || { echo "FAIL: check-scheme 缺少预期内容: $pat"; tail -5 "$TMP/check.txt"; pipe_fail=1; }
        done
        mkdir -p "$TMP/bad"
        cp "$TMP/wubi86.scheme" "$TMP/bad/wubi86.scheme"
        printf '\xff' | dd of="$TMP/bad/wubi86.scheme" bs=1 seek=100 conv=notrunc status=none
        if "$DICT" check-scheme "$TMP/bad/wubi86.scheme" >/dev/null 2>&1; then
            echo "FAIL: 损坏的 wubi86.scheme 未被 check-scheme 拒绝"; pipe_fail=1
        fi
        cp "$TMP/wubi98.scheme" "$TMP/bad/wubi98.scheme"
        printf '\xff' | dd of="$TMP/bad/wubi98.scheme" bs=1 seek=100 conv=notrunc status=none
        if "$DICT" check-scheme "$TMP/bad/wubi98.scheme" >/dev/null 2>&1; then
            echo "FAIL: 损坏的 wubi98.scheme 未被 check-scheme 拒绝"; pipe_fail=1
        fi
        rm -rf "$TMP/bad"

        mkdir -p "$TMP/schemes" "$TMP/cfg/rstype"
        cp "$TMP/wubi86.scheme" "$TMP/schemes/wubi86.scheme"
        cp "$TMP/wubi98.scheme" "$TMP/schemes/wubi98.scheme"
        cp "$OUT"/*.scheme "$TMP/schemes/" 2>/dev/null || true
        CONF="$TMP/cfg/rstype/rstype.conf"
        run_type() { # $1=config内容 $2=RSTYPE_SCHEMES 目录 $3=输入
            printf '%s' "$1" > "$CONF"
            XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" RSTYPE_SCHEMES="$2" \
                "$CLI" --lexicon "$LEX" --config "$CONF" type "$3" 2>"$TMP/err.txt"
        }
        WUBI='Scheme=wubi86
'
        # 4) 基本编码 / 余码 / 自动上屏 / 多候选 / 空码 / z 临时拼音 / 大写 V
        out="$(run_type "$WUBI" "$TMP/schemes" "g")"
        echo "$out" | grep -q "方案: 五笔86（wubi86）" && echo "$out" | grep -q "预编辑: g" \
            && echo "$out" | grep -q "1\. \[C\] 一 " && echo "$out" | grep -q "码: gll" \
            || { echo "FAIL: 五笔单字 g 输出异常"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI" "$TMP/schemes" "vb")"
        echo "$out" | grep -q "1\. \[C\] 好 " && echo "$out" | grep -q "码: g" \
            || { echo "FAIL: 五笔余码提示异常"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI" "$TMP/schemes" "ggll")"
        echo "$out" | grep -q "^上屏: 一$" && echo "$out" | grep -q "候选 (0 个" \
            || { echo "FAIL: 四码唯一自动上屏未生效"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI" "$TMP/schemes" "mquh")"
        echo "$out" | grep -q "^上屏: 网站$" || { echo "FAIL: 词组自动上屏未生效"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI" "$TMP/schemes" "gggg")"
        echo "$out" | grep -q "预编辑: gggg" && echo "$out" | grep -q "1\. \[C\] 王 " \
            && echo "$out" | grep -q "2\. \[W\] 五一 " \
            || { echo "FAIL: 四码多候选输出异常"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI" "$TMP/schemes" "xxb")"
        echo "$out" | grep -q "提示: 空码" && echo "$out" | grep -q "候选 (0 个" \
            || { echo "FAIL: 空码提示异常"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI" "$TMP/schemes" "znihao")"
        echo "$out" | grep -q "预编辑: z'ni'hao" && echo "$out" | grep -q "1\. \[S\] 你好 " \
            && echo "$out" | grep -q "码: wqvb" \
            || { echo "FAIL: z 临时拼音反查异常"; echo "$out" | head -10; pipe_fail=1; }
        out="$(run_type "$WUBI" "$TMP/schemes" "V=1+2")"
        echo "$out" | grep -q "预编辑: v1+2" && echo "$out" | grep -q "1\. \[P\] 3 " \
            || { echo "FAIL: 五笔大写 V 计算器异常"; echo "$out" | head -8; pipe_fail=1; }

        # 4b) 五笔 98：独立 id/名称/编码、自动上屏、余码与 z 临时拼音
        WUBI98='Scheme=wubi98
'
        out="$(run_type "$WUBI98" "$TMP/schemes" "g")"
        echo "$out" | grep -q "方案: 五笔98（wubi98）" && echo "$out" | grep -q "预编辑: g" \
            && echo "$out" | grep -q "1\. \[C\] 一 " \
            || { echo "FAIL: 五笔98单字 g 输出异常"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI98" "$TMP/schemes" "vb")"
        echo "$out" | grep -q "1\. \[C\] 好 " \
            || { echo "FAIL: 五笔98候选 vb 输出异常"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI98" "$TMP/schemes" "mruh")"
        echo "$out" | grep -q "^上屏: 网站$" && echo "$out" | grep -q "候选 (0 个" \
            || { echo "FAIL: 五笔98词组自动上屏未生效"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI98" "$TMP/schemes" "wqvb")"
        echo "$out" | grep -q "1\. \[W\] 你好 " \
            || { echo "FAIL: 五笔98词组候选输出异常"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type "$WUBI98" "$TMP/schemes" "znihao")"
        echo "$out" | grep -q "预编辑: z'ni'hao" && echo "$out" | grep -q "1\. \[S\] 你好 " \
            && echo "$out" | grep -q "码: wqvb" \
            || { echo "FAIL: 五笔98 z 临时拼音反查异常"; echo "$out" | head -10; pipe_fail=1; }
        out="$(run_type "$WUBI98" "$TMP/schemes" "V=1+2")"
        echo "$out" | grep -q "预编辑: v1+2" && echo "$out" | grep -q "1\. \[P\] 3 " \
            || { echo "FAIL: 五笔98大写 V 计算器异常"; echo "$out" | head -8; pipe_fail=1; }

        # 5) 开关生效：自动上屏关 / 余码提示关
        out="$(run_type $'Scheme=wubi86\nWubiAutoCommit=False\n' "$TMP/schemes" "ggll")"
        if echo "$out" | grep -q "^上屏:"; then
            echo "FAIL: 关闭自动上屏后仍自动上屏"; pipe_fail=1
        fi
        echo "$out" | grep -q "预编辑: ggll" && echo "$out" | grep -q "1\. \[C\] 一 " \
            || { echo "FAIL: 关闭自动上屏后未保持组合"; echo "$out" | head -8; pipe_fail=1; }
        out="$(run_type $'Scheme=wubi86\nWubiShowRemaining=False\n' "$TMP/schemes" "vb")"
        echo "$out" | grep -q "1\. \[C\] 好 " || { echo "FAIL: 关闭余码提示后候选异常"; echo "$out" | head -6; pipe_fail=1; }
        if echo "$out" | grep -q "码: g"; then
            echo "FAIL: 关闭余码提示后仍显示余码"; pipe_fail=1
        fi

        # 6) 全拼回归 + 缺失/损坏回退
        out="$(run_type 'Scheme=full
' "$TMP/schemes" "nihao")"
        echo "$out" | grep -q "方案: 全拼" && echo "$out" | grep -q "你好" \
            || { echo "FAIL: 全拼回归异常"; echo "$out" | head -6; pipe_fail=1; }
        mkdir -p "$TMP/empty-schemes"
        out="$(run_type "$WUBI" "$TMP/empty-schemes" "nihao")"
        echo "$out" | grep -q "方案: 全拼" && echo "$out" | grep -q "你好" && grep -q "回退全拼" "$TMP/err.txt" \
            || { echo "FAIL: 五笔数据缺失未回退全拼/缺提示"; echo "$out" | head -5; cat "$TMP/err.txt"; pipe_fail=1; }
        mkdir -p "$TMP/bad-schemes"
        cp "$TMP/schemes/wubi86.scheme" "$TMP/bad-schemes/wubi86.scheme"
        printf '\xff' | dd of="$TMP/bad-schemes/wubi86.scheme" bs=1 seek=100 conv=notrunc status=none
        out="$(run_type "$WUBI" "$TMP/bad-schemes" "nihao")"
        echo "$out" | grep -q "方案: 全拼" && echo "$out" | grep -q "你好" && grep -q "回退全拼" "$TMP/err.txt" \
            || { echo "FAIL: 五笔数据损坏未回退全拼/缺提示"; echo "$out" | head -5; cat "$TMP/err.txt"; pipe_fail=1; }
        rm -rf "$TMP/empty-schemes" "$TMP/bad-schemes"
    fi
fi
if [ "$pipe_fail" = 0 ]; then
    echo "OK: R-31 码表数据管线与 CLI 隔离验证（自动上屏/余码/空码/z 临时拼音/缺失损坏回退）"
    pass=$((pass + 1))
else
    echo "FAIL: R-31 码表数据管线与 CLI 隔离验证"
    fail=$((fail + 1))
fi

# 设置窗口：方案选择含五笔 86、码表方案可用性校验、五笔规则默认开关
SETTINGS_PY="python3"
[ -x /usr/bin/python3 ] && SETTINGS_PY="/usr/bin/python3"
if "$SETTINGS_PY" -m py_compile "$ROOT/settings/rstype-settings.py" >/dev/null 2>&1; then
    mkdir -p "$TMP/good" "$TMP/bad" "$TMP/miss"
    cp "$OUT"/*.scheme "$TMP/good/" 2>/dev/null || true
    cp "$TMP/good/wubi86.scheme" "$TMP/bad/wubi86.scheme" 2>/dev/null || true
    cp "$TMP/good/wubi98.scheme" "$TMP/bad/wubi98.scheme" 2>/dev/null || true
    printf '\xff' | dd of="$TMP/bad/wubi86.scheme" bs=1 seek=100 conv=notrunc status=none 2>/dev/null || true
    printf '\xff' | dd of="$TMP/bad/wubi98.scheme" bs=1 seek=100 conv=notrunc status=none 2>/dev/null || true
    if "$SETTINGS_PY" - "$ROOT/settings/rstype-settings.py" "$TMP" <<'PY' >/dev/null 2>&1
import importlib.util, os, sys
path, tmp = sys.argv[1], sys.argv[2]
try:
    from PyQt5 import QtWidgets  # noqa: F401
except Exception:
    sys.exit(3)
spec = importlib.util.spec_from_file_location("rstype_settings", path)
mod = importlib.util.module_from_spec(spec)
os.environ["XDG_DATA_HOME"] = os.path.join(tmp, "xdg")
spec.loader.exec_module(mod)
assert any(k == "wubi86" for k, _ in mod.SCHEME_CHOICES)
assert any(k == "wubi98" for k, _ in mod.SCHEME_CHOICES)
assert mod.DEFAULT_RSTYPE.get("WubiAutoCommit") == "True"
assert mod.DEFAULT_RSTYPE.get("WubiShowRemaining") == "True"
os.environ["RSTYPE_SCHEMES"] = os.path.join(tmp, "good")
assert mod.scheme_status("wubi86")[0] is True
assert mod.scheme_status("wubi98")[0] is True
os.environ["RSTYPE_SCHEMES"] = os.path.join(tmp, "bad")
assert mod.scheme_status("wubi86")[0] is False
assert mod.scheme_status("wubi98")[0] is False
os.environ["RSTYPE_SCHEMES"] = os.path.join(tmp, "miss")
assert mod.scheme_status("wubi86")[0] is False
assert mod.scheme_status("wubi98")[0] is False
PY
    then
        echo "OK: 设置窗口五笔方案选择与规则开关校验"
        pass=$((pass + 1))
    else
        py_rc=$?
        if [ "$py_rc" = 3 ]; then
            echo "OK: 设置窗口语法检查通过（宿主无 PyQt5，跳过可用性校验）"
            pass=$((pass + 1))
        else
            echo "FAIL: 设置窗口五笔方案选择校验未通过（rc=$py_rc）"
            fail=$((fail + 1))
        fi
    fi
else
    echo "FAIL: settings/rstype-settings.py 语法检查失败"
    fail=$((fail + 1))
fi

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
