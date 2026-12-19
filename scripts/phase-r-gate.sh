#!/usr/bin/env bash
# Phase R 通用门禁（RF-01 固化）：
# 1) cargo test 全工作区；2) 196 条评测首选命中不退（基线见 docs/PhaseR-回归基线与门禁.md）；
# 3) e2e D-Bus 端到端 40/40；4) rstype-config doctor 正常；
# 5) addon 瘦身审计（scripts/addon-audit.sh）；可选 --bench 打印性能基线。
# 用法: scripts/phase-r-gate.sh [--bench] [--no-e2e]
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT="$ROOT/.cache/gate"
mkdir -p "$OUT"
RUN_BENCH=0
RUN_E2E=1
for arg in "$@"; do
    case "$arg" in
        --bench) RUN_BENCH=1 ;;
        --no-e2e) RUN_E2E=0 ;;
        *) echo "未知参数: $arg" >&2; exit 2 ;;
    esac
done

EVAL_MIN=166   # 2026-12-18 实测基线；只允许不退
E2E_MIN=40
fail=0

echo "== [1/5] cargo test --workspace --release =="
PATH="$HOME/.cargo/bin:$PATH" cargo test --workspace --release > "$OUT/cargo-test.txt" 2>&1
if [ $? -ne 0 ]; then
    echo "FAIL: cargo test"
    grep -E "FAILED|error\[|panicked" "$OUT/cargo-test.txt" | head -20
    fail=1
else
    passed=$(grep -E "^test result: ok\." "$OUT/cargo-test.txt" | awk '{s+=$4} END {print s+0}')
    echo "OK: cargo test (${passed} passed)"
fi

echo "== [2/5] 评测集 tools/eval/cases.tsv =="
./scripts/eval-cases.sh > "$OUT/eval.txt" 2>&1
eval_line=$(tail -1 "$OUT/eval.txt")
eval_ok=$(echo "$eval_line" | sed -n 's/^== \([0-9]*\)\/\([0-9]*\).*/\1/p')
eval_total=$(echo "$eval_line" | sed -n 's/^== \([0-9]*\)\/\([0-9]*\).*/\2/p')
if [ -z "$eval_ok" ]; then
    echo "FAIL: 评测集未产出结果"
    tail -5 "$OUT/eval.txt"
    fail=1
elif [ "$eval_ok" -lt "$EVAL_MIN" ]; then
    echo "FAIL: 评测 $eval_ok/$eval_total < 基线 $EVAL_MIN"
    grep "^X " "$OUT/eval.txt" | head -10
    fail=1
else
    echo "OK: 评测 $eval_ok/$eval_total（基线 $EVAL_MIN，不退）"
fi

echo "== [3/5] e2e D-Bus 端到端 =="
if [ "$RUN_E2E" = 1 ]; then
    timeout 180 bash scripts/e2e-dbus-test.sh > "$OUT/e2e.txt" 2>&1
    e2e_rc=$?
    e2e_line=$(grep -E "结果: [0-9]+ 通过, [0-9]+ 失败" "$OUT/e2e.txt" | tail -1)
    e2e_pass=$(echo "$e2e_line" | sed -n 's/.*结果: \([0-9]*\) 通过.*/\1/p')
    e2e_fail=$(echo "$e2e_line" | sed -n 's/.*通过, \([0-9]*\) 失败.*/\1/p')
    if [ $e2e_rc -ne 0 ] || [ -z "$e2e_pass" ] || [ "$e2e_fail" != 0 ] || [ "$e2e_pass" -lt "$E2E_MIN" ]; then
        echo "FAIL: e2e rc=$e2e_rc pass=${e2e_pass:-?} fail=${e2e_fail:-?}"
        tail -15 "$OUT/e2e.txt"
        fail=1
    else
        echo "OK: e2e $e2e_pass 通过 / $e2e_fail 失败"
    fi
else
    echo "SKIP: --no-e2e"
fi

echo "== [4/5] rstype-config doctor =="
DOCTOR_BIN="$ROOT/target/release/rstype-config"
[ -x "$DOCTOR_BIN" ] || DOCTOR_BIN="$HOME/.local/bin/rstype-config"
if "$DOCTOR_BIN" doctor > "$OUT/doctor.txt" 2>&1; then
    echo "OK: doctor 正常（$(grep -E '自检完成' "$OUT/doctor.txt" | tail -1)）"
else
    echo "FAIL: doctor 报告问题"
    grep -E "^\[x\]|自检完成" "$OUT/doctor.txt" | head -10
    fail=1
fi

echo "== [5/5] addon 瘦身审计 =="
bash "$ROOT/scripts/addon-audit.sh" > "$OUT/addon-audit.txt" 2>&1
audit_rc=$?
audit_lines=$(head -n 1 "$OUT/addon-audit.txt")
if [ $audit_rc -ne 0 ]; then
    echo "FAIL: addon 审计未通过"
    grep -E "✗|失败" "$OUT/addon-audit.txt" | head -10
    fail=1
else
    echo "OK: $audit_lines"
fi

if [ "$RUN_BENCH" = 1 ]; then
    echo "== [bench] rstype-cli bench 10 =="
    "$ROOT/target/release/rstype-cli" --lexicon "$ROOT/data/lexicon.bin" bench 10 | tee "$OUT/bench.txt"
fi

if [ "$fail" = 0 ]; then
    echo "== 门禁通过 =="
else
    echo "== 门禁失败 =="
fi
exit "$fail"
