#!/usr/bin/env bash
# WP-07 扩展测试：R-32 输入方案引擎 + R-30 内置双拼方案（7 套）。
# 覆盖：方案数据构建/解析/校验/损坏拒绝（core）、7 套方案键位抽查与转换、
#       引擎双拼输入/编辑区全拼/大写 V 面板与计算器/分段上屏/回车原样上屏/切换清空、
#       配置键默认值与回退、FFI 方案切换与独立用户词频文件/缺失损坏回退、
#       rstype-dict build-scheme / check-scheme 确定性、CLI 隔离配置验证（7 套方案/全拼/回退）、
#       设置窗口方案可用性校验（缺失/损坏置灰依据）。
# 用法: scripts/v02-scheme-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
pass=0
fail=0

run_group() {
    # $1=说明 $2=包名 $3=测试过滤词
    local label="$1" pkg="$2" filter="$3"
    if cargo test --release -p "$pkg" "$filter" -- --nocapture > /tmp/rstype-v02s-$$-$pass.log 2>&1; then
        local n
        n=$(grep -o 'test result: ok\. [0-9]* passed' /tmp/rstype-v02s-$$-$pass.log | grep -o '[0-9]*' | head -1)
        if [ "${n:-0}" -gt 0 ]; then
            echo "OK: $label（${n} 个用例）"
            pass=$((pass + 1))
        else
            echo "FAIL: $label（过滤后 0 个用例）"
            tail -10 /tmp/rstype-v02s-$$-$pass.log
            fail=$((fail + 1))
        fi
    else
        echo "FAIL: $label"
        tail -20 /tmp/rstype-v02s-$$-$pass.log
        fail=$((fail + 1))
    fi
    rm -f /tmp/rstype-v02s-$$-$pass.log
}

run_group "R-32 方案数据解析/校验/转换与引擎双拼行为（core）" rstype-core "scheme"
run_group "R-32 输入方案配置键默认值与回退（config）" rstype-config "scheme"
run_group "R-32 方案 FFI 双拼输入/大写 V/独立词频/缺失损坏回退" rstype-ffi "scheme_ffi"

CLI="$ROOT/target/release/rstype-cli"
DICT="$ROOT/target/release/rstype-dict"
TMP="$(mktemp -d /tmp/rstype-scheme-cli-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
LEX="$ROOT/data/lexicon.bin"
[ -f "$LEX" ] || LEX="$HOME/.local/share/rstype/lexicon.bin"
SRC="$ROOT/data/schemes"
OUT="$ROOT/data/schemes"

cli_fail=0
if [ ! -x "$CLI" ] || [ ! -x "$DICT" ] || [ ! -f "$LEX" ] || [ ! -d "$SRC" ]; then
    echo "FAIL: 方案验证缺少依赖（cli=$([ -x "$CLI" ] && echo ok || echo missing)，dict=$([ -x "$DICT" ] && echo ok || echo missing)，lexicon=$([ -f "$LEX" ] && echo ok || echo missing)）"
    cli_fail=1
else
    # 1) 数据管线：构建到临时目录并自检，7 套齐全
    if ! "$DICT" build-scheme --dir "$SRC" --out "$TMP/schemes" >"$TMP/build.txt" 2>&1; then
        echo "FAIL: build-scheme 失败"; tail -5 "$TMP/build.txt"; cli_fail=1
    fi
    n_schemes=0
    for id in natural flypy mspy sogou abc ziguang jiajia; do
        [ -f "$TMP/schemes/$id.scheme" ] || { echo "FAIL: 缺少方案产物 $id.scheme"; cli_fail=1; }
        n_schemes=$((n_schemes + 1))
    done
    if ! "$DICT" check-scheme "$TMP/schemes" >"$TMP/check.txt" 2>&1; then
        echo "FAIL: check-scheme 失败"; tail -5 "$TMP/check.txt"; cli_fail=1
    fi
    grep -q "方案自检完成: ${n_schemes} 个文件全部通过" "$TMP/check.txt" || {
        echo "FAIL: check-scheme 输出异常"; tail -5 "$TMP/check.txt"; cli_fail=1; }
    # 2) 确定性：仓库内已构建产物与重新构建逐字节一致
    if [ ! -f "$OUT/natural.scheme" ]; then
        "$DICT" build-scheme --dir "$SRC" --out "$OUT" >/dev/null 2>&1 || true
    fi
    for id in natural flypy mspy sogou abc ziguang jiajia; do
        if [ ! -f "$OUT/$id.scheme" ]; then
            echo "FAIL: 仓库内缺少 $id.scheme（安装/打包会重新构建）"; cli_fail=1
        elif ! cmp -s "$OUT/$id.scheme" "$TMP/schemes/$id.scheme"; then
            echo "FAIL: $id.scheme 重新构建与现有产物不一致"; cli_fail=1
        fi
    done

    mkdir -p "$TMP/cfg/rstype"
    CONF="$TMP/cfg/rstype/rstype.conf"
    run_type() { # $1=config内容 $2=RSTYPE_SCHEMES 目录 $3=输入
        printf '%s' "$1" > "$CONF"
        XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" RSTYPE_SCHEMES="$2" \
            "$CLI" --lexicon "$LEX" --config "$CONF" type "$3" 2>"$TMP/err.txt"
    }
    # 3) 7 套方案键位抽查（编辑区显示全拼 + 首选候选）
    check_scheme_case() { # $1=说明 $2=方案id $3=按键 $4=预编辑 $5=首选候选
        local desc="$1" id="$2" keys="$3" preedit="$4" top="$5" out
        out="$(run_type "Scheme=$id
" "$TMP/schemes" "$keys")"
        echo "$out" | grep -q "方案: .*（$id）" || { echo "FAIL: $desc 未加载方案 $id"; echo "$out" | head -4; cli_fail=1; return; }
        echo "$out" | grep -q "预编辑: $preedit" || { echo "FAIL: $desc 预编辑不是 $preedit"; echo "$out" | head -5; cli_fail=1; return; }
        echo "$out" | grep -q "1\. \[[SWC]\] $top " || { echo "FAIL: $desc 首选候选不是 $top"; echo "$out" | head -7; cli_fail=1; return; }
    }
    check_scheme_case "自然码 zhongguo" natural "vsgo" "zhong'guo" "中国"
    check_scheme_case "自然码 xue" natural "xt" "xue" "学"
    check_scheme_case "小鹤双拼 ming" flypy "mk" "ming" "名"
    check_scheme_case "微软双拼分号韵母 jing" mspy "j;" "jing" "经"
    check_scheme_case "微软双拼 ming" mspy "m;" "ming" "名"
    check_scheme_case "智能ABC zhongguo" abc "asgo" "zhong'guo" "中国"
    check_scheme_case "拼音加加 zhongguo" jiajia "vygo" "zhong'guo" "中国"
    check_scheme_case "紫光双拼 zhongguo" ziguang "uhgo" "zhong'guo" "中国"

    # 4) 全拼默认 / 未知方案回退 / 大写 V 计算器 / 小写 v 为声母键
    out="$(run_type 'Scheme=full
' "$TMP/schemes" nihao)"
    echo "$out" | grep -q '方案: 全拼' && echo "$out" | grep -q "1\. \[[SWC]\] 你好 " && echo "$out" | grep -q "预编辑: ni'hao" \
        || { echo "FAIL: 全拼默认方案异常"; echo "$out" | head -5; cli_fail=1; }
    out="$(run_type 'Scheme=unknown
' "$TMP/schemes" nihao)"
    echo "$out" | grep -q '方案: 全拼' || { echo "FAIL: 未知方案未回退全拼"; echo "$out" | head -4; cli_fail=1; }
    out="$(run_type 'Scheme=natural
' "$TMP/schemes" "V=1+2")"
    echo "$out" | grep -q "预编辑: v1+2" && echo "$out" | grep -q "1\. \[P\] 3 " \
        || { echo "FAIL: 双拼大写 V 未进入计算器"; echo "$out" | head -6; cli_fail=1; }
    out="$(run_type 'Scheme=natural
' "$TMP/schemes" "v")"
    echo "$out" | grep -q "预编辑: zh" || { echo "FAIL: 双拼小写 v 未作声母键"; echo "$out" | head -4; cli_fail=1; }

    # 5) 方案数据缺失 / 损坏 / id 不一致：回退全拼并提示，不崩溃
    mkdir -p "$TMP/empty-schemes"
    out="$(run_type 'Scheme=natural
' "$TMP/empty-schemes" nihao)"
    echo "$out" | grep -q '方案: 全拼' && echo "$out" | grep -q "你好" && grep -q '回退全拼' "$TMP/err.txt" \
        || { echo "FAIL: 方案缺失未回退全拼/缺提示"; echo "$out" | head -4; cat "$TMP/err.txt"; cli_fail=1; }
    mkdir -p "$TMP/bad-schemes"
    cp "$TMP/schemes/natural.scheme" "$TMP/bad-schemes/natural.scheme"
    printf '\x00' | dd of="$TMP/bad-schemes/natural.scheme" bs=1 seek=40 conv=notrunc status=none
    out="$(run_type 'Scheme=natural
' "$TMP/bad-schemes" nihao)"
    echo "$out" | grep -q '方案: 全拼' && echo "$out" | grep -q "你好" && grep -q '回退全拼' "$TMP/err.txt" \
        || { echo "FAIL: 方案损坏未回退全拼/缺提示"; echo "$out" | head -4; cat "$TMP/err.txt"; cli_fail=1; }
    rm -rf "$TMP/wrongid-schemes"; mkdir -p "$TMP/wrongid-schemes"
    cp "$TMP/schemes/flypy.scheme" "$TMP/wrongid-schemes/natural.scheme"
    out="$(run_type 'Scheme=natural
' "$TMP/wrongid-schemes" nihao)"
    echo "$out" | grep -q '方案: 全拼' && grep -q '回退全拼' "$TMP/err.txt" \
        || { echo "FAIL: 方案 id 不一致未回退全拼"; echo "$out" | head -4; cat "$TMP/err.txt"; cli_fail=1; }
    rm -rf "$TMP/empty-schemes" "$TMP/bad-schemes" "$TMP/wrongid-schemes"
fi
if [ "$cli_fail" = 0 ]; then
    echo "OK: R-32 方案数据管线与 CLI 隔离验证（7 套方案/全拼/缺失损坏回退）"
    pass=$((pass + 1))
else
    echo "FAIL: R-32 方案数据管线与 CLI 隔离验证"
    fail=$((fail + 1))
fi

# 设置窗口：语法检查 + 方案可用性校验（缺失/损坏置灰依据，与核心校验规则一致）
SETTINGS_PY="python3"
[ -x /usr/bin/python3 ] && SETTINGS_PY="/usr/bin/python3"
if "$SETTINGS_PY" -m py_compile "$ROOT/settings/rstype-settings.py" >/dev/null 2>&1; then
    mkdir -p "$TMP/good" "$TMP/bad" "$TMP/miss"
    cp "$OUT"/*.scheme "$TMP/good/" 2>/dev/null || true
    cp "$TMP/good/natural.scheme" "$TMP/bad/natural.scheme" 2>/dev/null || true
    printf '\x00' | dd of="$TMP/bad/natural.scheme" bs=1 seek=40 conv=notrunc status=none 2>/dev/null || true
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
os.environ["RSTYPE_SCHEMES"] = os.path.join(tmp, "good")
assert mod.scheme_status("full")[0] is True
assert mod.scheme_status("natural")[0] is True
os.environ["RSTYPE_SCHEMES"] = os.path.join(tmp, "bad")
assert mod.scheme_status("natural")[0] is False
os.environ["RSTYPE_SCHEMES"] = os.path.join(tmp, "miss")
assert mod.scheme_status("natural")[0] is False
PY
    then
        echo "OK: 设置窗口方案选择校验（可用/缺失/损坏置灰依据）"
        pass=$((pass + 1))
    else
        py_rc=$?
        if [ "$py_rc" = 3 ]; then
            echo "OK: 设置窗口语法检查通过（宿主无 PyQt5，跳过可用性校验）"
            pass=$((pass + 1))
        else
            echo "FAIL: 设置窗口方案选择校验未通过（rc=$py_rc）"
            fail=$((fail + 1))
        fi
    fi
else
    echo "FAIL: settings/rstype-settings.py 语法检查失败"
    fail=$((fail + 1))
fi

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
