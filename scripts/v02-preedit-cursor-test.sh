#!/usr/bin/env bash
# WP-03 扩展测试：R-22 分音节显示 + R-21 光标移动模式。
# 覆盖：完整/半成品/简拼分音节、空格分隔、关闭显示原始输入、上屏不带分隔符、
#       光标模式中间插字/退格、左右键不再移动候选光标、PgUp/PgDn 翻页、
#       配置键默认值与重载即时生效。
# 用法: scripts/v02-preedit-cursor-test.sh（退出码 0 表示通过）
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

run_group "R-22 分音节显示与分隔符（core）" rstype-core "preedit_segments"
run_group "R-21 光标移动模式编辑/翻页（core）" rstype-core "cursor_move_mode"
run_group "R-21/R-22 配置键默认值与映射" rstype-config "preedit_cursor_options"
run_group "R-21/R-22 FFI 与重载即时生效" rstype-ffi "preedit_cursor_and_arrow"

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
