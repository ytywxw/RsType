#!/usr/bin/env bash
# WP-05/WP-06 扩展测试：R-83 u 模式字库（glyph.bin）数据管线与 u 模式行为。
# 当前覆盖（WP-05）：字库结构解析/构建校验（core）、数据管线生成与自检、
#                   8105 字覆盖、拆字/排名统计、源数据到产物的可复现性。
# 用法: scripts/v02-umode-glyph-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
pass=0
fail=0

run_group() {
    # $1=说明 $2=包名 $3=测试过滤词
    local label="$1" pkg="$2" filter="$3"
    if cargo test --release -p "$pkg" "$filter" -- --nocapture > /tmp/rstype-v02g-$$-$pass.log 2>&1; then
        local n
        n=$(grep -o 'test result: ok\. [0-9]* passed' /tmp/rstype-v02g-$$-$pass.log | grep -o '[0-9]*' | head -1)
        if [ "${n:-0}" -gt 0 ]; then
            echo "OK: $label（${n} 个用例）"
            pass=$((pass + 1))
        else
            echo "FAIL: $label（过滤后 0 个用例）"
            tail -10 /tmp/rstype-v02g-$$-$pass.log
            fail=$((fail + 1))
        fi
    else
        echo "FAIL: $label"
        tail -20 /tmp/rstype-v02g-$$-$pass.log
        fail=$((fail + 1))
    fi
    rm -f /tmp/rstype-v02g-$$-$pass.log
}

run_group "R-83 字库格式构建/解析/校验（core）" rstype-core "glyph_"
run_group "R-83 u 模式笔画/通配/拆字/退出回退/关闭回退（core）" rstype-core "umode"
run_group "R-83 u 模式配置键默认值与映射（config）" rstype-config "umode"
run_group "R-83 u 模式 FFI 笔画/拆字/关闭与数据缺失回退" rstype-ffi "umode_ffi"

DICT="$ROOT/target/release/rstype-dict"
GLYPH="$ROOT/data/glyph.bin"
SRC="$ROOT/.cache/glyph"
TMP="$(mktemp -d /tmp/rstype-glyph-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

if [ ! -f "$GLYPH" ]; then
    if [ ! -s "$SRC/official.txt" ]; then
        "$ROOT/scripts/fetch-glyph-data.sh" >/dev/null 2>&1 || true
    fi
    if [ -s "$SRC/official.txt" ]; then
        "$DICT" build-glyph --data-dir "$SRC" --out "$GLYPH" >/dev/null 2>&1 || true
    fi
fi

pipe_fail=0
if [ ! -f "$GLYPH" ] || [ ! -x "$DICT" ]; then
    echo "FAIL: 字库数据管线缺少产物或工具（glyph=$([ -f "$GLYPH" ] && echo ok || echo missing)）"
    pipe_fail=1
else
    # 1) 体检与关键样例（8105 字、拆字、排名、Conway 正则展开补全）
    if ! "$DICT" check-glyph "$GLYPH" >"$TMP/check.txt" 2>&1; then
        echo "FAIL: check-glyph 失败"; tail -10 "$TMP/check.txt"; pipe_fail=1
    fi
    for pat in \
        '条目 8105 字' \
        '有拆字 6273' \
        '有排名 2851' \
        '明: 笔画 25113511，部件 "日月"，排名 186' \
        '一: 笔画 1，部件 ""，排名 3' \
        '㤘: 笔画 24435511'; do
        if ! grep -qF "$pat" "$TMP/check.txt"; then
            echo "FAIL: check-glyph 缺少预期内容: $pat"
            pipe_fail=1
        fi
    done
    # 2) 从源数据重新构建应与 data/glyph.bin 逐字节一致（确定性）
    if [ -s "$SRC/official.txt" ] && [ -s "$SRC/strokes_conway.tsv" ]; then
        if ! "$DICT" build-glyph --data-dir "$SRC" --out "$TMP/rebuild.bin" >"$TMP/build.txt" 2>&1; then
            echo "FAIL: 重新构建 glyph.bin 失败"; tail -5 "$TMP/build.txt"; pipe_fail=1
        elif ! cmp -s "$GLYPH" "$TMP/rebuild.bin"; then
            echo "FAIL: 源数据重建结果与 data/glyph.bin 不一致"
            pipe_fail=1
        fi
    fi
    # 3) 损坏文件应被拒绝（校验失败而非静默加载）
    cp -f "$GLYPH" "$TMP/bad.bin"
    printf 'x' >> "$TMP/bad.bin"
    if "$DICT" check-glyph "$TMP/bad.bin" >/dev/null 2>&1; then
        echo "FAIL: 篡改后的 glyph.bin 未被拒绝"; pipe_fail=1
    fi
fi
if [ "$pipe_fail" = 0 ]; then
    echo "OK: R-83 字库数据管线与自检（8105 字/可复现/损坏拒绝）"
    pass=$((pass + 1))
else
    echo "FAIL: R-83 字库数据管线与自检"
    fail=$((fail + 1))
fi

# WP-06：u 模式 CLI 隔离验证（开启/关闭/通配/拆字/数据缺失与损坏回退 + 首键延迟）
CLI="$ROOT/target/release/rstype-cli"
U_TMP="$(mktemp -d /tmp/rstype-umode-cli-XXXXXX)"
trap 'rm -rf "$U_TMP"' EXIT
LEX="$ROOT/data/lexicon.bin"
[ -f "$LEX" ] || LEX="$HOME/.local/share/rstype/lexicon.bin"
cli_fail=0
if [ ! -f "$GLYPH" ] || [ ! -f "$LEX" ] || [ ! -x "$CLI" ]; then
    echo "FAIL: u 模式 CLI 验证缺少依赖（glyph=$([ -f "$GLYPH" ] && echo ok || echo missing)，lexicon=$([ -f "$LEX" ] && echo ok || echo missing)）"
    cli_fail=1
else
    mkdir -p "$U_TMP/cfg/rstype" "$U_TMP/xdg"
    U_CONF="$U_TMP/cfg/rstype/rstype.conf"
    u_run() { # $1=配置文本 $2=RSTYPE_GLYPH $3=输入
        printf '%s' "$1" > "$U_CONF"
        XDG_CONFIG_HOME="$U_TMP/cfg" XDG_DATA_HOME="$U_TMP/xdg" RSTYPE_GLYPH="$2" \
            "$CLI" --lexicon "$LEX" --config "$U_CONF" type "$3" 2>"$U_TMP/err.txt"
    }
    ON='UmodeEnabled=True
'
    OFF='UmodeEnabled=False
'
    # 1) 笔画 + 通配 + 首键延迟（10 次取最大）
    out="$(u_run "$ON" "$GLYPH" uh)"
    echo "$out" | grep -q '1\. \[C\] 一' || { echo "FAIL: u 模式笔画 uh 未命中「一」"; echo "$out" | head -4; cli_fail=1; }
    out="$(u_run "$ON" "$GLYPH" 'uh*')"
    echo "$out" | grep -q '1\. \[C\] 二' || { echo "FAIL: u 模式通配 uh* 未命中「二」"; echo "$out" | head -4; cli_fail=1; }
    max_ms=0
    for i in 1 2 3 4 5 6 7 8 9 10; do
        ms="$(u_run "$ON" "$GLYPH" uh | sed -n 's/.*候选 ([0-9]* 个，\([0-9.]*\) ms).*/\1/p')"
        if [ -z "$ms" ]; then echo "FAIL: 无法解析 u 模式候选耗时"; cli_fail=1; break; fi
        max_ms="$(awk -v a="$ms" -v b="$max_ms" 'BEGIN{print (a>b)?a:b}')"
    done
    if awk -v m="$max_ms" 'BEGIN{exit !(m >= 50)}'; then
        echo "FAIL: u 模式笔画首键延迟 ${max_ms} ms 超过 50 ms"; cli_fail=1
    fi
    # 2) 拆字（含 ' 分隔、3 部件、2 部件）与首次拆字延迟
    out="$(u_run "$ON" "$GLYPH" uriyue)"
    echo "$out" | grep -q '1\. \[C\] 明' || { echo "FAIL: u 模式拆字 uriyue 未命中「明」"; echo "$out" | head -4; cli_fail=1; }
    out="$(u_run "$ON" "$GLYPH" "uri'yue")"
    echo "$out" | grep -q '1\. \[C\] 明' || { echo "FAIL: u 模式拆字 uri'yue 未命中「明」"; echo "$out" | head -4; cli_fail=1; }
    echo "$out" | grep -q '预编辑: uri'\''yue' || { echo "FAIL: u 模式预编辑未保留原始输入 uri'yue"; cli_fail=1; }
    out="$(u_run "$ON" "$GLYPH" ushuishuishui)"
    echo "$out" | grep -q '1\. \[C\] 淼' || { echo "FAIL: u 模式拆字 ushuishuishui 未命中「淼」"; echo "$out" | head -4; cli_fail=1; }
    out="$(u_run "$ON" "$GLYPH" unvzi)"
    echo "$out" | grep -q '1\. \[C\] 好' || { echo "FAIL: u 模式拆字 unvzi 未命中「好」"; echo "$out" | head -4; cli_fail=1; }
    # 拆字逐步出候选：拼出首个完整部件即列出前缀候选（明），不必等所有部件拼完
    out="$(u_run "$ON" "$GLYPH" uri)"
    echo "$out" | grep -q '明' || { echo "FAIL: u 模式拆字 uri 未逐步列出「明」前缀候选"; echo "$out" | head -4; cli_fail=1; }
    out="$(u_run "$ON" "$GLYPH" uriy)"
    echo "$out" | grep -q '明' || { echo "FAIL: u 模式拆字 uriy 应保留「明」前缀候选"; echo "$out" | head -4; cli_fail=1; }
    # 拼出第一个部件的前半个音节（ur）：尚未拼出完整部件，不刷候选、保持引导提示
    out="$(u_run "$ON" "$GLYPH" ur)"
    if echo "$out" | grep -q '\[C\]'; then
        echo "FAIL: u 模式拆字 ur 尚未拼出完整部件时不应出候选"; echo "$out" | head -4; cli_fail=1
    fi
    # u 开头英文整词/前缀与未知字母串：像 v 模式一样给候选，而不是一直提示继续输入部件
    for pair in "user:user" "update:update" "unix:Unix" "usb:USB" "upd:update"; do
        w="${pair%%:*}"; exp="${pair#*:}"
        out="$(u_run "$ON" "$GLYPH" "$w")"
        if ! echo "$out" | grep -qi "1\. \[W\] ${exp}"; then
            echo "FAIL: u 模式英文 ${w} 首选候选应为 ${exp}"; echo "$out" | head -6; cli_fail=1
        fi
        if echo "$out" | grep -q '继续输入部件'; then
            echo "FAIL: u 模式英文 ${w} 不应停留在继续输入部件提示"; echo "$out" | head -6; cli_fail=1
        fi
    done
    out="$(u_run "$ON" "$GLYPH" uqqq)"
    if ! echo "$out" | grep -q '1\. \[W\] uqqq'; then
        echo "FAIL: u 模式未知字母串 uqqq 应给出原样字母候选"; echo "$out" | head -6; cli_fail=1
    fi
    out="$(u_run "$ON" "$GLYPH" ur)"
    if ! echo "$out" | grep -q '继续输入部件'; then
        echo "FAIL: u 模式 ur 仍应保留部件输入提示"; echo "$out" | head -6; cli_fail=1
    fi
    ms="$(u_run "$ON" "$GLYPH" uriyue | sed -n 's/.*候选 ([0-9]* 个，\([0-9.]*\) ms).*/\1/p')"
    if [ -z "$ms" ] || awk -v m="$ms" 'BEGIN{exit !(m >= 50)}'; then
        echo "FAIL: u 模式首次拆字延迟 ${ms:-未知} ms 超过 50 ms"; cli_fail=1
    fi
    # 3) 关闭开关：恢复原全拼行为（uh 不再命中笔画首候选）
    out="$(u_run "$OFF" "$GLYPH" uh)"
    echo "$out" | grep -q '预编辑: u'\''h' || { echo "FAIL: 关闭 u 模式后预编辑未按原全拼分段"; echo "$out" | head -4; cli_fail=1; }
    if echo "$out" | grep -q '1\. \[C\] 一'; then
        echo "FAIL: 关闭 u 模式后仍命中笔画候选"; echo "$out" | head -4; cli_fail=1
    fi
    # 4) 字库缺失：自动禁用 u 模式并提示，全拼正常
    out="$(u_run "$ON" "$U_TMP/missing.bin" uh)"
    if echo "$out" | grep -q '1\. \[C\] 一'; then
        echo "FAIL: 字库缺失时仍命中笔画候选"; echo "$out" | head -4; cli_fail=1
    fi
    grep -q 'rstype:' "$U_TMP/err.txt" || { echo "FAIL: 字库缺失时缺少回退提示"; cli_fail=1; }
    out="$(u_run "$ON" "$U_TMP/missing.bin" nihao)"
    echo "$out" | grep -q '1\. \[S\] 你好\|你好' || { echo "FAIL: 字库缺失时全拼受影响"; echo "$out" | head -4; cli_fail=1; }
    # 5) 字库损坏：同样回退且不崩溃
    printf 'not-a-glyph-table' > "$U_TMP/corrupt.bin"
    out="$(u_run "$ON" "$U_TMP/corrupt.bin" uh)"
    if echo "$out" | grep -q '1\. \[C\] 一'; then
        echo "FAIL: 字库损坏时仍命中笔画候选"; echo "$out" | head -4; cli_fail=1
    fi
    grep -q 'rstype:' "$U_TMP/err.txt" || { echo "FAIL: 字库损坏时缺少回退提示"; cli_fail=1; }
fi
if [ "$cli_fail" = 0 ]; then
    echo "OK: R-83 u 模式 CLI 隔离验证（笔画/通配/拆字/关闭/缺失损坏回退/首键延迟 ${max_ms:-0} ms）"
    pass=$((pass + 1))
else
    echo "FAIL: R-83 u 模式 CLI 隔离验证"
    fail=$((fail + 1))
fi

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
