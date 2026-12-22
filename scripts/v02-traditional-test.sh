#!/usr/bin/env bash
# WP-04 扩展测试：R-12 繁体输出（内置核心）。
# 覆盖：映射表构建/解析/损坏校验、词组优先与逐字回退、常用字转换、
#       候选展示与上屏一致、开关切换、不影响用户学习/常用语、数据缺失/损坏回退简体、
#       CLI 隔离配置验证（开启/关闭/缺失/损坏）。
# 用法: scripts/v02-traditional-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
pass=0
fail=0

run_group() {
    # $1=说明 $2=包名 $3=测试过滤词
    local label="$1" pkg="$2" filter="$3"
    if cargo test --release -p "$pkg" "$filter" -- --nocapture > /tmp/rstype-v02-$$-$pass.log 2>&1; then
        local n
        n=$(grep -o 'test result: ok\. [0-9]* passed' /tmp/rstype-v02-$$-$pass.log | grep -o '[0-9]*' | head -1)
        if [ "${n:-0}" -gt 0 ]; then
            echo "OK: $label（${n} 个用例）"
            pass=$((pass + 1))
        else
            echo "FAIL: $label（过滤后 0 个用例）"
            tail -10 /tmp/rstype-v02-$$-$pass.log
            fail=$((fail + 1))
        fi
    else
        echo "FAIL: $label"
        tail -20 /tmp/rstype-v02-$$-$pass.log
        fail=$((fail + 1))
    fi
    rm -f /tmp/rstype-v02-$$-$pass.log
}

run_group "R-12 简繁映射表构建/转换/损坏校验（core）" rstype-core "traditional"
run_group "R-12 繁体输出配置键默认值与映射" rstype-config "traditional"
run_group "R-12 繁体输出 FFI 候选/上屏/降级" rstype-ffi "traditional_output_ffi"

# 数据管线与 CLI 隔离验证（使用仓库内已构建的 trad.bin；缺失时按本地缓存重建）
CLI="$ROOT/target/release/rstype-cli"
DICT="$ROOT/target/release/rstype-dict"
TMP="$(mktemp -d /tmp/rstype-trad-cli-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT
TRAD="$ROOT/data/trad.bin"
if [ ! -f "$TRAD" ]; then
    if [ ! -s "$ROOT/.cache/opencc/dictionary/STPhrases.txt" ]; then
        "$ROOT/scripts/fetch-opencc.sh" >/dev/null 2>&1 || true
    fi
    if [ -s "$ROOT/.cache/opencc/dictionary/STPhrases.txt" ]; then
        "$DICT" build-trad --dict-dir "$ROOT/.cache/opencc/dictionary" --out "$TRAD" >/dev/null
    fi
fi
LEX="$ROOT/data/lexicon.bin"
[ -f "$LEX" ] || LEX="$HOME/.local/share/rstype/lexicon.bin"
cli_check_fail=0
if [ ! -f "$TRAD" ] || [ ! -f "$LEX" ] || [ ! -x "$CLI" ]; then
    echo "FAIL: 繁体输出 CLI 验证缺少依赖（trad=$([ -f "$TRAD" ] && echo ok || echo missing)，lexicon=$([ -f "$LEX" ] && echo ok || echo missing)）"
    cli_check_fail=1
else
    # 1) 映射表体检（覆盖 3898 字 / 48933 词组，常用词转换）
    if ! "$DICT" check-trad "$TRAD" >"$TMP/check.txt" 2>&1; then
        echo "FAIL: check-trad 失败"; tail -5 "$TMP/check.txt"; cli_check_fail=1
    fi
    mkdir -p "$TMP/cfg/rstype"
    CONF="$TMP/cfg/rstype/rstype.conf"
    run_type() { # $1=config内容 $2=RSTYPE_TRAD $3=输入
        # 同时隔离数据目录（用户词库/常用语），避免本机学习记录改变候选排名导致断言漂移
        printf '%s' "$1" > "$CONF"
        XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data" RSTYPE_TRAD="$2" \
            "$CLI" --lexicon "$LEX" --config "$CONF" type "$3" 2>"$TMP/err.txt"
    }
    # 2) 开启：候选与上屏一致转繁体（逐字 + 词组）
    out="$(run_type 'TraditionalOutput=True
' "$TRAD" zhongguo)"
    echo "$out" | grep -q '1\. \[S\] 中國' || { echo "FAIL: 开启繁体候选未转為「中國」"; echo "$out" | head -4; cli_check_fail=1; }
    out="$(run_type 'TraditionalOutput=True
' "$TRAD" xuexi)"
    echo "$out" | grep -q '1\. \[S\] 學習' || { echo "FAIL: 开启繁体词组未转為「學習」"; echo "$out" | head -4; cli_check_fail=1; }
    # 3) 关闭：恢复简体
    out="$(run_type 'TraditionalOutput=False
' "$TRAD" zhongguo)"
    echo "$out" | grep -q '1\. \[S\] 中国' || { echo "FAIL: 关闭繁体未恢复简体「中国」"; echo "$out" | head -4; cli_check_fail=1; }
    # 4) 数据缺失：开关开启但表不存在 → 回退简体并给出提示
    out="$(run_type 'TraditionalOutput=True
' "$TMP/missing.bin" zhongguo)"
    echo "$out" | grep -q '1\. \[S\] 中国' || { echo "FAIL: 映射表缺失时未回退简体"; echo "$out" | head -4; cli_check_fail=1; }
    grep -q '回退简体' "$TMP/err.txt" || { echo "FAIL: 映射表缺失时缺少提示"; cli_check_fail=1; }
    # 5) 数据损坏：校验失败 → 回退简体且不崩溃
    printf 'not-a-trad-table' > "$TMP/corrupt.bin"
    out="$(run_type 'TraditionalOutput=True
' "$TMP/corrupt.bin" zhongguo)"
    echo "$out" | grep -q '1\. \[S\] 中国' || { echo "FAIL: 映射表损坏时未回退简体"; echo "$out" | head -4; cli_check_fail=1; }
    grep -q '回退简体' "$TMP/err.txt" || { echo "FAIL: 映射表损坏时缺少提示"; cli_check_fail=1; }
fi
if [ "$cli_check_fail" = 0 ]; then
    echo "OK: R-12 数据管线与 CLI 隔离验证（开启/关闭/缺失/损坏）"
    pass=$((pass + 1))
else
    echo "FAIL: R-12 数据管线与 CLI 隔离验证"
    fail=$((fail + 1))
fi

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
