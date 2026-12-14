#!/usr/bin/env bash
# RsType 端到端测试：启动一个私有 fcitx5（用户目录安装），通过 portal D-Bus 前端
# 发送按键，检查上屏文本。需要：fcitx5 已安装到 ~/.local（见 scripts/install-dev.sh）。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CACHE="$ROOT/.cache"
export LD_LIBRARY_PATH="$HOME/.local/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

# 编译测试客户端
mkdir -p "$CACHE"
CLIENT="$CACHE/dbus_client"
gcc -O2 -Wall -I"$CACHE/sysroot/usr/include" "$ROOT/tools/e2e/dbus_client.c" \
    -L/lib/x86_64-linux-gnu -l:libsystemd.so.0 -o "$CLIENT" || exit 1

# 启动私有 fcitx5
"$HOME/.local/bin/fcitx5" -r -D > "$CACHE/fcitx5-e2e.log" 2>&1 &
FCITX_PID=$!
trap 'kill $FCITX_PID 2>/dev/null; wait $FCITX_PID 2>/dev/null' EXIT
for _ in $(seq 1 50); do
    if busctl --user status org.freedesktop.portal.Fcitx >/dev/null 2>&1 && \
       busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1; then break; fi
    sleep 0.2
done
# 等 fcitx5 把 addon 全部加载完、输入法列表切换到位（避免首例偶发竞态）
sleep 1.2

pass=0; fail=0
run_case() {
    local name="$1"; shift
    local keys="$1"; shift
    local out
    out="$("$CLIENT" "$keys" "$@" 2>/dev/null)"
    if echo "$out" | grep -q "^PASS:"; then
        echo "  ✓ $name: $(echo "$out" | grep '^PASS:' | sed 's/^PASS: //')"
        pass=$((pass+1))
    else
        echo "  ✗ $name"
        echo "$out" | sed 's/^/      /'
        fail=$((fail+1))
    fi
}

echo "== RsType fcitx5 端到端测试 =="
run_case "全拼整句"        "nihao "              --expect "你好"
run_case "长句"            "xiangquzijieshangban " --expect "想去字节上班"
run_case "简拼"            "bjdx "               --expect "北京大学"
run_case "半成品"          "zhongg "             --expect "中国"
run_case "中英混打"        "github "             --expect "GitHub"
run_case "隔音符"          "xi'an "              --expect "西安"
run_case "数字选词"        "shurufa2 "           --expect "输入发"
run_case "中文标点"        "nihao ,"             --expect "你好" "，"
run_case "退格"            $'nihao x\b '           --expect "你好"
run_case "组合中标点上屏"  "nihao,"             --expect "你好" "，"
echo "== 结果: $pass 通过, $fail 失败 =="
exit $((fail > 0))
