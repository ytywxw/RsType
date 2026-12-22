#!/usr/bin/env bash
# WP-02 扩展测试：R-18 中英文/数字自动空格 + R-20 分号/引号选词。
# 覆盖：两开关独立且默认关、汉字↔字母/数字边界、标点重置、默认关闭不改变正常输入、
#       `;` 选第 2 候选 / `'` 选第 3 候选、候选不足回退、配置重载即时生效、失焦重置。
# 用法: scripts/v02-space-select-test.sh（退出码 0 表示通过）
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
            cat /tmp/rstype-v02-$$-$pass.log | tail -10
            fail=$((fail + 1))
        fi
    else
        echo "FAIL: $label"
        tail -20 /tmp/rstype-v02-$$-$pass.log
        fail=$((fail + 1))
    fi
    rm -f /tmp/rstype-v02-$$-$pass.log
}

run_group "R-18 自动空格边界（core）" rstype-core "auto_space"
run_group "R-20 分号/引号选词（core）" rstype-core "select_keys"
run_group "R-18/R-20 配置键默认关与映射" rstype-config "auto_space_and_select"
run_group "R-18/R-20 FFI 与重载即时生效" rstype-ffi "space_and_select_ffi"

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
