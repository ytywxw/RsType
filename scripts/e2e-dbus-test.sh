#!/usr/bin/env bash
# RsType 端到端测试：启动一个私有 fcitx5（用户目录安装），通过 portal D-Bus 前端
# 发送按键，检查上屏文本。需要：fcitx5 已安装到 ~/.local（见 scripts/install-dev.sh）。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CACHE="$ROOT/.cache"
export LD_LIBRARY_PATH="$HOME/.local/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
mkdir -p "$CACHE"

# 编译测试客户端
CLIENT="$CACHE/dbus_client"
gcc -O2 -Wall -I"$CACHE/sysroot/usr/include" "$ROOT/tools/e2e/dbus_client.c" \
    -L/lib/x86_64-linux-gnu -l:libsystemd.so.0 -o "$CLIENT" || exit 1

# 独立的临时 D-Bus 会话总线（不启用 service activation，不碰桌面的会话总线，
# 避免与正在运行的 fcitx4 / 其他 fcitx5 实例互相抢名字导致用例偶发失败）
BUS_SOCK="$CACHE/e2e-bus.sock"
rm -f "$BUS_SOCK"
BUS_CONF="$CACHE/e2e-bus.conf"
cat > "$BUS_CONF" <<'BUSCONF'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=BUS_SOCK_PLACEHOLDER</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
BUSCONF
sed -i "s|BUS_SOCK_PLACEHOLDER|$BUS_SOCK|" "$BUS_CONF"
BUS_INFO="$(dbus-daemon --config-file="$BUS_CONF" --fork --print-address=1 --print-pid=1)" || { echo "dbus-daemon 启动失败"; exit 1; }
export DBUS_SESSION_BUS_ADDRESS="$(echo "$BUS_INFO" | head -1)"
BUS_PID="$(echo "$BUS_INFO" | tail -1)"
unset DBUS_SESSION_BUS_PID 2>/dev/null || true
# 防止 fcitx5 / 子进程去激活桌面 portal
export XDG_CURRENT_DESKTOP=rstype-test

# 隔离用户词库：测试前后备份/恢复，避免选词学习污染真实用户模型
USER_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/rstype"
mkdir -p "$USER_DIR"
USER_TSV="$USER_DIR/user.tsv"
USER_BAK="$CACHE/e2e-user.tsv.bak"
RECENT_TSV="$USER_DIR/recent.tsv"
RECENT_BAK="$CACHE/e2e-recent.tsv.bak"
if [ -f "$USER_TSV" ]; then mv -f "$USER_TSV" "$USER_BAK"; else rm -f "$USER_BAK"; fi
if [ -f "$RECENT_TSV" ]; then mv -f "$RECENT_TSV" "$RECENT_BAK"; else rm -f "$RECENT_BAK"; fi
restore_user() {
    rm -f "$USER_TSV" "$RECENT_TSV"
    if [ -f "$USER_BAK" ]; then mv -f "$USER_BAK" "$USER_TSV"; fi
    if [ -f "$RECENT_BAK" ]; then mv -f "$RECENT_BAK" "$RECENT_TSV"; fi
}

# 启动私有 fcitx5（禁用 xim：X11 上 XIM 名被桌面的 fcitx4 占着，测试走 D-Bus 前端）
"$HOME/.local/bin/fcitx5" -r -D --disable xim > "$CACHE/fcitx5-e2e.log" 2>&1 &
FCITX_PID=$!
cleanup() {
    kill $FCITX_PID 2>/dev/null; wait $FCITX_PID 2>/dev/null
    restore_user
    kill $BUS_PID 2>/dev/null
    rm -f "$BUS_SOCK"
}
trap cleanup EXIT
for _ in $(seq 1 50); do
    if busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && \
       busctl --user status org.freedesktop.portal.Fcitx >/dev/null 2>&1; then break; fi
    sleep 0.2
done
sleep 0.5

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
run_case "中英混打前缀"    "woaigithub "         --expect "我爱GitHub"
run_case "英文前缀补全"    "gith "               --expect "GitHub"
run_case "v 开头英文词"    "vscode "             --expect "vscode"
run_case "隔音符"          "xi'an "              --expect "西安"
run_case "数字选词/分段上屏" "shurufa2 "          --expect "输入" "发"
run_case "中文标点"        "nihao ,"             --expect "你好" "，"
run_case "中文顿号"        "\\"                 --expect "、"
run_case "退格"            $'nihao x\b '           --expect "你好"
run_case "删空重输"        $'ni\b\bzhongguo '     --expect "中国"
run_case "组合中标点上屏"  "nihao,"             --expect "你好" "，"
run_case "中文引号自动配对" '""'                --expect "“" "”"
run_case "括号自动配对"    "()"                 --expect "（" "）"
run_case "数字内半角标点"  "3.14 "              --expect "."
run_case "前缀候选保留剩余" "juzhongdakai3 "    --expect "居中" "打开"
run_case "以词定字首字"    "nihao["              --expect "你"
run_case "以词定字尾字"    "nihao]"              --expect "好"
run_case "v 计算器（v=）"    "v=1+2*3 "            --expect "7"
run_case "v1 进入计算器"    "v155+15 "            --expect "70"
run_case "v1 计算与金额转换" "v122+3 "            --expect "25"
run_case "v1 日期格式"      "v112.19 "           --expect "十二月十九日"
run_case "v 工具栏（符号 v5）" "v5 "              --expect "，"
run_case "v 工具栏数字选分类" "v4 "                --expect "😀"
run_case "v 关键词搜索"    "vdunhao "            --expect "、"
run_case "候选网格展开"    $'shi\x01 '           --expect "是"
run_case "半成品拼音 rug"   "rug "                --expect "如果"
run_case "候选网格按行数字选词" $'shi\x01\x01'"2" --expect "氏"
run_case "网格第一行上箭头收起" $'shi\x01\x02 ' --expect "是"
run_case "全拼加首字母简拼" "haiyousm "         --expect "还有什么"
run_case "中英夹心混打"     "yongvscodexiedaima " --expect "用vscode写代码"
run_case "表情最近使用置顶" $'v43v4 ' --expect "😂"
run_case "中文状态 Shift 直出大写" "~A" --expect "A"
run_case "组合中 Shift 插入大写" "ni~Hhao " --expect "你" "H" "好"
run_case "半成品拼音优先于短英文" "hais " --expect "还是"
run_case "单音节补充多字词" "nei " --expect "内"
run_case "组合中单按 Shift 上屏字母" $'nihao\x03\x04' --expect "nihao"
echo "== 结果: $pass 通过, $fail 失败 =="
exit $((fail > 0))
