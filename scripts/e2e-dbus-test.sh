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
USER_BAK_DIR="$CACHE/e2e-user-bak"
rm -rf "$USER_BAK_DIR"; mkdir -p "$USER_BAK_DIR"
# 备份全部词库文件（user.tsv、user-<scheme>.tsv、recent.tsv 等），测试结束后原样恢复
shopt -s nullglob
for f in "$USER_DIR"/user*.tsv "$USER_DIR"/recent.tsv; do
    mv -f "$f" "$USER_BAK_DIR/$(basename "$f")"
done
shopt -u nullglob
# 配置隔离：测试期间使用固定全拼基线配置，避免用户当前配置（如双拼方案、分音节开关）
# 影响基线用例；每个用例可追加临时配置，结束后恢复到基线；测试结束后还原用户原配置。
CONF="$HOME/.config/rstype/rstype.conf"
if [ -n "${XDG_CONFIG_HOME:-}" ]; then CONF="$XDG_CONFIG_HOME/rstype/rstype.conf"; fi
CONF_BAK="$CACHE/e2e-rstype.conf.bak"
HAD_CONF=0
if [ -f "$CONF" ]; then cp "$CONF" "$CONF_BAK"; HAD_CONF=1; else rm -f "$CONF_BAK"; fi
mkdir -p "$(dirname "$CONF")"
printf 'Scheme=full\n' > "$CONF"
restore_conf() {
    printf 'Scheme=full\n' > "$CONF"
}
restore_user() {
    if [ "$HAD_CONF" = 1 ]; then cp "$CONF_BAK" "$CONF"; else rm -f "$CONF"; fi
    shopt -s nullglob
    for f in "$USER_DIR"/user*.tsv "$USER_DIR"/recent.tsv; do rm -f "$f"; done
    shopt -u nullglob
    for f in "$USER_BAK_DIR"/*.tsv; do
        [ -e "$f" ] || continue
        mv -f "$f" "$USER_DIR/$(basename "$f")"
    done
    rm -rf "$USER_BAK_DIR"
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
    # 首次连接/输入上下文刚注册时可能尚未就绪（输出为空）：短暂等待后重试一次，避免冷启动误报
    if [ -z "$out" ]; then
        sleep 0.4
        out="$("$CLIENT" "$keys" "$@" 2>/dev/null)"
    fi
    if echo "$out" | grep -q "^PASS:"; then
        echo "  ✓ $name: $(echo "$out" | grep '^PASS:' | sed 's/^PASS: //')"
        pass=$((pass+1))
    else
        echo "  ✗ $name"
        echo "$out" | sed 's/^/      /'
        fail=$((fail+1))
    fi
}

run_case_conf() {
    # $1=说明 $2=追加配置（每行 Key=Value） $3=按键串，其余参数传给客户端
    local name="$1"; local extra="$2"; shift 2
    local keys="$1"; shift
    restore_conf
    mkdir -p "$(dirname "$CONF")"
    printf '%s\n' "$extra" >> "$CONF"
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
    restore_conf
}

echo "== RsType fcitx5 端到端测试 =="
run_case "全拼整句"        "nihao "              --expect "你好"
run_case "长句"            "xiangquzijieshangban " --expect "想去字节上班"
run_case "简拼"            "bjdx "               --expect "北京大学"
run_case "半成品"          "zhongg "             --expect "中国"
run_case "半成品音节前缀 con" "con "              --expect "从"
run_case "中英混打"        "github "             --expect "GitHub"
run_case "中英混打前缀"    "woaigithub "         --expect "我爱GitHub"
run_case "英文前缀补全"    "gith "               --expect "GitHub"
run_case "回车英文自造词学习" $'gerrit\ngerrit\ngerrit ' --expect "gerrit" "gerrit" "gerrit"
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
run_case "候选网格按行数字选词" $'shi\x01\x01'"2" --expect "师"
# 用独立音节 zhong，避免前一用例选词学习（shi→师）改变首选词导致偶发失败
run_case "网格第一行上箭头收起" $'zhong\x01\x02 ' --expect "中"
run_case "全拼加首字母简拼" "haiyousm "         --expect "还有什么"
run_case "中英夹心混打"     "yongvscodexiedaima " --expect "用vscode写代码"
run_case "表情最近使用置顶" $'v43v4 ' --expect "😂"
run_case "中文状态 Shift 大写进入候选" "~A " --expect "A"
run_case "全拼 Shift+U 大写进入候选" "~U " --expect "U"
run_case "Shift 混写英文词候选" $'~Rs~Type ' --expect "RsType"
run_case "Shift 混写英文词回车原样" $'~Rs~Type\n' --expect "RsType"
run_case "半成品拼音优先于短英文" "hais " --expect "还是"
run_case "单音节补充多字词" "nei " --expect "内"
# WP-03：R-22 分音节显示与 R-21 光标移动模式（临时配置开关，结束时恢复）
run_case_conf "预编辑分音节" $'PreSegment=True\nSyllableSeparator=Apostrophe' "nihao " --expect "你好" --expect-preedit "ni'h"
run_case_conf "预编辑空格分隔" $'PreSegment=True\nSyllableSeparator=Space' "nihao " --expect "你好" --expect-preedit "ni hao"
run_case_conf "关闭分音节显示" $'PreSegment=False' "nihao " --expect "你好" --expect-preedit "nihao" --reject-preedit "ni'hao"
run_case_conf "光标模式中间插入" $'CursorMoveMode=True\nPreSegment=True' $'nhao\x05\x05\x05i ' --expect "你好" --expect-preedit "ni'hao"
run_case_conf "光标模式中间退格" $'CursorMoveMode=True\nPreSegment=True' $'nihxao\x05\x05\b ' --expect "你好"
run_case_conf "光标模式左右不选候选" $'CursorMoveMode=True' $'shi\x05\x06 ' --expect "是"
run_case_conf "光标模式 PgDn 翻页" $'CursorMoveMode=True' $'lan\x0b ' --expect "澜"
run_case_conf "光标模式 PgUp 回到上页" $'CursorMoveMode=True' $'qiu\x0b\x07 ' --expect "求"
run_case_conf "繁体输出整句上屏" $'TraditionalOutput=True' "zhongguo " --expect "中國"
run_case_conf "繁体输出词组上屏" $'TraditionalOutput=True' "xuexi " --expect "學習"
run_case_conf "繁体关闭恢复简体" $'TraditionalOutput=False' "zhongguo " --expect "中国"
# WP-06：R-83 u 模式（笔画/通配/部件拆字）
run_case "u 模式笔画"        "uh "            --expect "一"
run_case "u 模式笔画通配"    "uh* "           --expect "二"
run_case "u 模式拆字"        "uriyue "        --expect "明"
run_case "u 模式拆字隔音符"  "uri'yue "       --expect "明"
run_case "u 模式三部件拆字"  "ushuishuishui " --expect "淼"
run_case "u 模式输入中不消失拆字" "uririri " --expect "晶"
run_case "u 模式空格输出字母u"  "u "          --expect "u"
run_case "u 模式英文整词"    "user "          --expect "user"
run_case "u 模式英文缩写"    "usb "           --expect "USB"
run_case "u 模式未知字母串"  "uqqq "          --expect "uqqq"
# WP-07：R-32 输入方案（双拼映射、分号韵母、大写 V 计算器、切回全拼）
run_case_conf "自然码整句" $'Scheme=natural' "vsgo " --expect "中国"
run_case_conf "自然码单字" $'Scheme=natural' "xt " --expect "学"
run_case_conf "自然码元音起始" $'Scheme=natural' "ui " --expect "是"
run_case_conf "小鹤双拼" $'Scheme=flypy' "mk " --expect "名"
run_case_conf "微软双拼分号韵母" $'Scheme=mspy' "j; " --expect "经"
run_case_conf "微软双拼明" $'Scheme=mspy' "m; " --expect "名"
run_case_conf "智能ABC双拼" $'Scheme=abc' "asgo " --expect "中国"
run_case_conf "拼音加加双拼" $'Scheme=jiajia' "vygo " --expect "中国"
run_case_conf "紫光双拼" $'Scheme=ziguang' "uhgo " --expect "中国"
run_case_conf "双拼大写 V 计算器" $'Scheme=natural' "~V=1+2 " --expect "3"
run_case_conf "双拼 Shift+U 笔画进 u 模式" $'Scheme=natural' $'~Uh ' --expect "一"
run_case_conf "双拼切回全拼" $'Scheme=full' "nihao " --expect "你好"
# WP-08：R-31 五笔 86（四码唯一自动上屏、第五码顶字、标点顶字、空码、z 临时拼音、大写 V、切回全拼）
run_case_conf "五笔单字" $'Scheme=wubi86' "g " --expect "一"
run_case_conf "五笔四码唯一自动上屏" $'Scheme=wubi86' "ggll" --expect "一"
run_case_conf "五笔词组自动上屏" $'Scheme=wubi86' "mquh" --expect "网站"
run_case_conf "五笔四码多候选空格" $'Scheme=wubi86' "gggg " --expect "王"
run_case_conf "五笔第五码顶字" $'Scheme=wubi86' "ggggg " --expect "王" "一"
run_case_conf "五笔标点顶字" $'Scheme=wubi86' "gggg," --expect "王" "，"
run_case_conf "五笔空码不误上屏" $'Scheme=wubi86' $'xxb\eg ' --expect "一"
run_case_conf "五笔 z 临时拼音" $'Scheme=wubi86' "znihao " --expect "你好"
run_case_conf "五笔大写 V 计算器" $'Scheme=wubi86' "~V=1+2 " --expect "3"
run_case_conf "五笔 Shift+U 笔画进 u 模式" $'Scheme=wubi86' $'~Uh ' --expect "一"
run_case_conf "五笔切回全拼" $'Scheme=full' "nihao " --expect "你好"
# WP-11：v0.2 综合组合用例（双拼/五笔 × 繁体/分音节显示）
run_case_conf "双拼编辑区显示全拼" $'Scheme=natural\nPreSegment=True' "vsgo " --expect "中国" --expect-preedit "zhong'guo"
run_case_conf "双拼分音节空格" $'Scheme=natural\nPreSegment=True\nSyllableSeparator=Space' "vsgo " --expect "中国" --expect-preedit "zhong guo"
run_case_conf "双拼关闭分音节" $'Scheme=natural\nPreSegment=False' "vsgo " --expect "中国" --expect-preedit "zhongguo" --reject-preedit "zhong'guo"
run_case_conf "双拼繁体组合" $'Scheme=natural\nTraditionalOutput=True' "vsgo " --expect "中國"
run_case_conf "五笔繁体自动上屏" $'Scheme=wubi86\nTraditionalOutput=True' "mquh" --expect "網站"
# WP-09 五笔 98：独立码表方案（单字 / 词组自动上屏 / 候选 / z 临时拼音）
run_case_conf "五笔98单字" $'Scheme=wubi98' "g " --expect "一"
run_case_conf "五笔98词组自动上屏" $'Scheme=wubi98' "mruh" --expect "网站"
run_case_conf "五笔98词组候选" $'Scheme=wubi98' "wqvb " --expect "你好"
run_case_conf "五笔98 z 临时拼音" $'Scheme=wubi98' "znihao " --expect "你好"
# 注意：本用例会因单按 Shift 切到英文模式（全局状态），必须放在最后
run_case "组合中单按 Shift 上屏字母" $'nihao\x03\x04' --expect "nihao"
echo "== 结果: $pass 通过, $fail 失败 =="
exit $((fail > 0))
