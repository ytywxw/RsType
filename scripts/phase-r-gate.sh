#!/usr/bin/env bash
# RsType 通用门禁（Phase R RF-01 固化，v0.2 WP-01 扩展）：
# 1) cargo test 全工作区 --release；
# 2) 评测集 tools/eval/cases.tsv 首选命中不退（2026-12-22 扩充至 520 条，2026-12-23 词频修正后基线 519/520）；
# 3) e2e D-Bus 端到端（当前基线 40/40）；
# 4) rstype-config doctor 正常；
# 5) addon 瘦身审计（scripts/addon-audit.sh）；
# 6) 版本扩展测试（自动发现 scripts/v02-*-test.sh、v03-*-test.sh、v04-*-test.sh，只增不减）。
# 可选 --bench 打印并判定性能基线（--strict-bench 超阈值直接失败），结果汇总写入 .cache/gate/summary.txt。
# 历史基线说明见 docs/PhaseR-回归基线与门禁.md（v0.2 起性能阈值与下限同步维护在本脚本）。
# 用法: scripts/phase-r-gate.sh [--bench] [--strict-bench] [--no-e2e]
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT="$ROOT/.cache/gate"
mkdir -p "$OUT"
FAIL="$OUT/failures.txt"
: > "$FAIL"
RUN_BENCH=0
RUN_E2E=1
STRICT_BENCH="${RSTYPE_STRICT_BENCH:-0}"
for arg in "$@"; do
    case "$arg" in
        --bench) RUN_BENCH=1 ;;
        --strict-bench) STRICT_BENCH=1 ;;
        --no-e2e) RUN_E2E=0 ;;
        -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
        *) echo "未知参数: $arg" >&2; exit 2 ;;
    esac
done

# ---- 基线常量（只允许上调；每包增补后同步调整）----
EVAL_MIN="${RSTYPE_EVAL_MIN:-519}"               # 评测首选命中下限（2026-12-23 R-EVAL 词频修正后基线 519/520；此前 520 条基线 517）
E2E_MIN="${RSTYPE_E2E_MIN:-97}"                  # e2e 通过数下限（约 40 起点，增补用例必须同步上调）
LONG_P50_MAX_MS="${RSTYPE_LONG_P50_MAX:-150}"    # 整串长句 P50 上限
KEY_P50_MAX_MS="${RSTYPE_KEY_P50_MAX:-7.2}"      # 单键 P50 上限
KEY_P99_MAX_MS="${RSTYPE_KEY_P99_MAX:-20}"       # 单键 P99 上限

fail=0
SUMMARY="$OUT/summary.txt"
: > "$SUMMARY"
summary() { echo "$*" >> "$SUMMARY"; }
summary "date=$(date '+%F %T')"

# VM-FIX-04：把评测基线绑定到词库快照（tools/eval/baseline.json），快照不同时显式告警，
# 避免把现场重新拉取语料造成的排序漂移误判为引擎回归。
BASELINE="$ROOT/tools/eval/baseline.json"
if [ -s "$ROOT/data/lexicon.bin" ] && [ -f "$BASELINE" ]; then
    lex_sha="$(sha256sum "$ROOT/data/lexicon.bin" | awk '{print $1}')"
    base_sha="$(python3 - "$BASELINE" <<'PY'
import json, sys
try:
    print(json.load(open(sys.argv[1], encoding="utf-8")).get("lexicon_sha256", ""))
except Exception:
    print("")
PY
)"
    summary "lexicon_sha256=$lex_sha"
    if [ -n "$base_sha" ] && [ "$base_sha" != "$lex_sha" ]; then
        echo "WARN: 词库快照与评测基线不同（当前 ${lex_sha:0:12}… ≠ 基线 ${base_sha:0:12}…）"
        echo "      可能因现场重新拉取语料/重建词库（scripts/fetch-corpus.sh）；请先核对差异再判断是否是引擎回归。"
        summary "lexicon_snapshot=mismatch"
    else
        summary "lexicon_snapshot=match"
    fi
fi

echo "== [1/6] cargo test --workspace --release =="
PATH="$HOME/.cargo/bin:$PATH" cargo test --workspace --release > "$OUT/cargo-test.txt" 2>&1
if [ $? -ne 0 ]; then
    echo "FAIL: cargo test"
    grep -E "FAILED|error\[|panicked" "$OUT/cargo-test.txt" | head -20
    summary "unit=FAIL"
    fail=1
else
    passed=$(grep -E "^test result: ok\." "$OUT/cargo-test.txt" | awk '{s+=$4} END {print s+0}')
    echo "OK: cargo test (${passed} passed)"
    summary "unit_passed=${passed}"
fi

echo "== [2/6] 评测集 tools/eval/cases.tsv =="
./scripts/eval-cases.sh > "$OUT/eval.txt" 2>&1
eval_line=$(tail -1 "$OUT/eval.txt")
eval_ok=$(echo "$eval_line" | sed -n 's/^== \([0-9]*\)\/\([0-9]*\).*/\1/p')
eval_total=$(echo "$eval_line" | sed -n 's/^== \([0-9]*\)\/\([0-9]*\).*/\2/p')
if [ -z "$eval_ok" ]; then
    echo "FAIL: 评测集未产出结果"
    tail -5 "$OUT/eval.txt"
    summary "eval=FAIL"
    fail=1
elif [ "$eval_ok" -lt "$EVAL_MIN" ]; then
    echo "FAIL: 评测 $eval_ok/$eval_total < 基线 $EVAL_MIN"
    grep "^X " "$OUT/eval.txt" >> "$FAIL" || true
    grep "^X " "$OUT/eval.txt" | head -20
    summary "eval=${eval_ok}/${eval_total}(below_min_${EVAL_MIN})"
    fail=1
else
    echo "OK: 评测 $eval_ok/${eval_total}（基线 ${EVAL_MIN}，不退）"
    summary "eval=${eval_ok}/${eval_total}"
fi

echo "== [3/6] e2e D-Bus 端到端 =="
if [ "$RUN_E2E" = 1 ]; then
    timeout 360 bash scripts/e2e-dbus-test.sh > "$OUT/e2e.txt" 2>&1
    e2e_rc=$?
    e2e_line=$(grep -E "结果: [0-9]+ 通过, [0-9]+ 失败" "$OUT/e2e.txt" | tail -1)
    e2e_pass=$(echo "$e2e_line" | sed -n 's/.*结果: \([0-9]*\) 通过.*/\1/p')
    e2e_fail=$(echo "$e2e_line" | sed -n 's/.*通过, \([0-9]*\) 失败.*/\1/p')
    if [ $e2e_rc -ne 0 ] || [ -z "$e2e_pass" ] || [ "$e2e_fail" != 0 ] || [ "$e2e_pass" -lt "$E2E_MIN" ]; then
        echo "FAIL: e2e rc=$e2e_rc pass=${e2e_pass:-?} fail=${e2e_fail:-?}（下限 ${E2E_MIN}）"
        { echo "== e2e 失败用例"; grep -E '^  ✗' "$OUT/e2e.txt" || true; } >> "$FAIL"
        grep -E '^  ✗' "$OUT/e2e.txt" | head -20
        tail -15 "$OUT/e2e.txt"
        summary "e2e=FAIL(pass=${e2e_pass:-?},fail=${e2e_fail:-?},min=${E2E_MIN})"
        fail=1
    else
        echo "OK: e2e $e2e_pass 通过 / $e2e_fail 失败（下限 ${E2E_MIN}）"
        summary "e2e=${e2e_pass}/${e2e_fail}"
    fi
else
    echo "SKIP: --no-e2e"
    summary "e2e=skipped"
fi

echo "== [4/6] rstype-config doctor =="
DOCTOR_BIN="$ROOT/target/release/rstype-config"
[ -x "$DOCTOR_BIN" ] || DOCTOR_BIN="$HOME/.local/bin/rstype-config"
if "$DOCTOR_BIN" doctor > "$OUT/doctor.txt" 2>&1; then
    echo "OK: doctor 正常（$(grep -E '自检完成' "$OUT/doctor.txt" | tail -1)）"
    summary "doctor=ok"
else
    echo "FAIL: doctor 报告问题"
    grep -E "^\[x\]|自检完成" "$OUT/doctor.txt" | head -10
    summary "doctor=fail"
    fail=1
fi

echo "== [5/6] addon 瘦身审计 =="
bash "$ROOT/scripts/addon-audit.sh" > "$OUT/addon-audit.txt" 2>&1
audit_rc=$?
audit_lines=$(head -n 1 "$OUT/addon-audit.txt")
if [ $audit_rc -ne 0 ]; then
    echo "FAIL: addon 审计未通过"
    grep -E "✗|失败" "$OUT/addon-audit.txt" | head -10
    summary "addon_audit=fail"
    fail=1
else
    echo "OK: $audit_lines"
    summary "addon_audit=ok"
fi

echo "== [6/6] 版本扩展测试（scripts/v02-*-test.sh、scripts/v03-*-test.sh、scripts/v04-*-test.sh）=="
shopt -s nullglob
EXTRA_TESTS=("$ROOT"/scripts/v02-*-test.sh "$ROOT"/scripts/v03-*-test.sh "$ROOT"/scripts/v04-*-test.sh)
shopt -u nullglob
v02_count=0
v03_count=0
v04_count=0
v02_failed=0
if [ ${#EXTRA_TESTS[@]} -eq 0 ]; then
    echo "SKIP: 暂无版本扩展测试脚本（新增 scripts/v02-*-test.sh / v03-*-test.sh / v04-*-test.sh 后自动纳入）"
else
    v02_skipped=""
    for t in "${EXTRA_TESTS[@]}"; do
        name="$(basename "$t" .sh)"
        case "$name" in
            v02-*) v02_count=$((v02_count + 1)) ;;
            v03-*) v03_count=$((v03_count + 1)) ;;
            v04-*) v04_count=$((v04_count + 1)) ;;
        esac
        log="$OUT/${name}.txt"
        if timeout 300 bash "$t" > "$log" 2>&1; then
            echo "OK: ${name}（$(tail -1 "$log" | cut -c1-80)）"
            # VR-06：脚本缺依赖时会打印 SKIP 并以 0 退出，必须显式暴露，避免误以为真实验证通过
            if grep -qE '^SKIP:|（跳过）' "$log"; then
                reason="$(grep -E '^SKIP:|（跳过）' "$log" | head -1 | cut -c1-100)"
                echo "WARN: $name SKIP（${reason}）"
                v02_skipped="${v02_skipped:+$v02_skipped,}$name"
            fi
        else
            echo "FAIL: $name"
            tail -8 "$log" | sed 's/^/    /'
            { echo "== 脚本 $name 失败（完整日志 ${log}）"; tail -40 "$log" || true; } >> "$FAIL"
            v02_failed=$((v02_failed + 1))
            fail=1
        fi
    done
fi
summary "v02_extra_scripts=${v02_count}"
summary "v03_extra_scripts=${v03_count}"
summary "v04_extra_scripts=${v04_count}"
[ "$v02_failed" != 0 ] && summary "extra_failed=${v02_failed}"
[ -n "${v02_skipped:-}" ] && summary "skipped=${v02_skipped}"

if [ "$RUN_BENCH" = 1 ]; then
    echo "== [bench] rstype-cli bench 10 =="
    # 基准必须与用户当前配置/词库无关：用空的 --config 走默认全拼，隔离用户词库；
    # VR-05：显式指向仓库 glyph.bin，使基线包含默认字库加载与 u 模式引擎路径。
    bench_glyph="$ROOT/data/glyph.bin"
    [ -s "$bench_glyph" ] || bench_glyph="$ROOT/.cache/glyph.bin"
    env XDG_CONFIG_HOME="$OUT/bench-cfg" XDG_DATA_HOME="$OUT/bench-data" \
        RSTYPE_GLYPH="$bench_glyph" \
        "$ROOT/target/release/rstype-cli" --lexicon "$ROOT/data/lexicon.bin" --config /dev/null bench 10 \
        > "$OUT/bench.txt" 2>&1
    cat "$OUT/bench.txt"
    long_p50=$(grep '整串按键' "$OUT/bench.txt" | sed -n 's/.*P50=\([0-9.]*\)ms.*/\1/p' | head -1)
    key_p50=$(grep '单键' "$OUT/bench.txt" | sed -n 's/.*P50=\([0-9.]*\)ms.*/\1/p' | head -1)
    key_p99=$(grep '单键' "$OUT/bench.txt" | sed -n 's/.*P99=\([0-9.]*\)ms.*/\1/p' | head -1)
    summary "bench_long_p50_ms=${long_p50:-?}"
    summary "bench_key_p50_ms=${key_p50:-?}"
    summary "bench_key_p99_ms=${key_p99:-?}"
    if [ -z "$long_p50" ] || [ -z "$key_p50" ] || [ -z "$key_p99" ]; then
        echo "FAIL: bench 输出解析失败"
        summary "bench=parse_fail"
        fail=1
    else
        over=""
        awk -v v="$long_p50" -v m="$LONG_P50_MAX_MS" 'BEGIN{exit !(v>m)}' && over="$over 整串P50(${long_p50}>${LONG_P50_MAX_MS})" || true
        awk -v v="$key_p50" -v m="$KEY_P50_MAX_MS" 'BEGIN{exit !(v>m)}' && over="$over 单键P50(${key_p50}>${KEY_P50_MAX_MS})" || true
        awk -v v="$key_p99" -v m="$KEY_P99_MAX_MS" 'BEGIN{exit !(v>m)}' && over="$over 单键P99(${key_p99}>${KEY_P99_MAX_MS})" || true
        if [ -z "$over" ]; then
            echo "OK: 性能基线达标（整串 P50=${long_p50}ms≤${LONG_P50_MAX_MS}，单键 P50=${key_p50}ms≤${KEY_P50_MAX_MS}，P99=${key_p99}ms≤${KEY_P99_MAX_MS}）"
            summary "bench=ok"
        elif [ "$STRICT_BENCH" = 1 ]; then
            echo "FAIL: 性能超基线:$over"
            summary "bench=fail"
            fail=1
        else
            echo "WARN: 性能超基线:${over}（默认仅告警；加 --strict-bench 或 RSTYPE_STRICT_BENCH=1 直接判定失败）"
            summary "bench=warn"
        fi
    fi
fi

summary "result=$([ "$fail" = 0 ] && echo pass || echo fail)"
echo "== 汇总: $SUMMARY =="
cat "$SUMMARY"

if [ "$fail" = 0 ]; then
    echo "== 门禁通过 =="
else
    echo "== 门禁失败 =="
    echo "== 失败明细（${FAIL}）=="
    cat "$FAIL"
fi
exit "$fail"
