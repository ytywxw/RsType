#!/usr/bin/env bash
# v0.4 互译「译」模式端到端测试（隔离 Xvfb + 私有会话总线 + 私有 fcitx5 + GTK 输入框 + 假 curl）。
# 覆盖：Shift 循环 中→英→译→中、拼音选词攒原文不上屏、停顿 0.5s 触发 BYOK、译文回车/空格上屏、
# Shift+Enter/离开上屏原文、待译完成自动上屏、错误回车重试、Esc 清空/退出、密码框不翻译、
# 目标语言/正式语气配置改变翻译指令、Tab 外文直录直接输入外文→中文并切回拼音、
# 自定义互译快捷键（F9/off）替代单按 Shift 进入/离开「译」、本地翻译后端离线翻译（不启动 curl）、
# 互译关闭时 Shift 只切中英且不请求。不联网。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
PY="/usr/bin/python3"
[ -x "$PY" ] || PY="python3"

FCITX="$HOME/.local/bin/fcitx5"
if [ ! -x "$FCITX" ] || [ ! -s "$HOME/.local/lib/x86_64-linux-gnu/fcitx5/librstype.so" ]; then
    echo "SKIP: 未找到用户级 fcitx5/rstype 安装（先运行 scripts/install-dev.sh）"
    exit 0
fi
for tool in Xvfb xdotool xwininfo dbus-daemon busctl; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "SKIP: 缺少 $tool，无法运行互译端到端测试"
        exit 0
    fi
done
if ! "$PY" -c "import gi; gi.require_version('Gtk','3.0'); from gi.repository import Gtk" >/dev/null 2>&1; then
    echo "SKIP: 缺少 GTK3 Python 绑定"
    exit 0
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/rstype-v04-translate.XXXXXX")" || exit 1
XVFB_PID=""; FPID=""; GPID=""; BUS_PID=""
cleanup() {
    for p in "$GPID" "$FPID" "$BUS_PID" "$XVFB_PID"; do
        [ -n "$p" ] && kill "$p" 2>/dev/null || true
    done
    rm -rf "$TMP"
}
trap cleanup EXIT

pass=0; fail=0
ok()  { echo "OK: $1"; pass=$((pass+1)); }
bad() { echo "FAIL: $1"; fail=$((fail+1)); }

DISP=""
for n in $(seq 240 320); do
    if [ ! -e "/tmp/.X${n}-lock" ] && [ ! -e "/tmp/.X11-unix/X${n}" ]; then
        Xvfb ":$n" -screen 0 1400x900x24 -nolisten tcp -ac >"$TMP/xvfb.log" 2>&1 &
        XVFB_PID=$!
        sleep 0.4
        if kill -0 "$XVFB_PID" 2>/dev/null; then DISP=":$n"; break; fi
        XVFB_PID=""
    fi
done
if [ -z "$DISP" ]; then echo "SKIP: 无法启动 Xvfb"; exit 0; fi
export DISPLAY="$DISP"

cat > "$TMP/bus.conf" <<BUSCONF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path=$TMP/bus.sock</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
BUSCONF
BUS_INFO="$(dbus-daemon --config-file="$TMP/bus.conf" --fork --print-address=1 --print-pid=1)" || { echo "SKIP: dbus-daemon 启动失败"; exit 0; }
export DBUS_SESSION_BUS_ADDRESS="$(echo "$BUS_INFO" | head -1)"
BUS_PID="$(echo "$BUS_INFO" | tail -1)"

export HOME="${HOME:-/tmp}"
export XDG_DATA_HOME="$TMP/xdgdata"
export XDG_CONFIG_HOME="$TMP/xdgconfig"
export XDG_CACHE_HOME="$TMP/xdgcache"
export XDG_STATE_HOME="$TMP/xdgstate"
mkdir -p "$XDG_DATA_HOME/rstype" "$XDG_CONFIG_HOME/fcitx5" "$XDG_CONFIG_HOME/rstype" "$XDG_CACHE_HOME" "$XDG_STATE_HOME"
cp -a "$HOME/.config/fcitx5/." "$XDG_CONFIG_HOME/fcitx5/" 2>/dev/null || true
CONF="$XDG_CONFIG_HOME/rstype/rstype.conf"
printf 'Scheme=full\nShiftToggle=Both\nTraditionalOutput=False\nUmodeEnabled=True\nAssistTranslateEnabled=True\nAssistTranslateConsent=True\n' > "$CONF"
BYOK="$XDG_CONFIG_HOME/rstype/assist-byok.conf"
printf 'BaseUrl=https://api.example.test/v1\nModel=demo-model\nApiKey=sk-translate-e2e-123456\nTimeoutSecs=15\n' > "$BYOK"
chmod 600 "$BYOK"

export RSTYPE_LEXICON="$HOME/.local/share/rstype/lexicon.bin"
export RSTYPE_SCHEMES="$ROOT/data/schemes"
export XDG_DATA_DIRS="$HOME/.local/share:/usr/local/share:/usr/share"
export XDG_CURRENT_DESKTOP=rstype-test
export GTK_IM_MODULE=fcitx QT_IM_MODULE=fcitx XMODIFIERS=@im=fcitx
export LANG=zh_CN.UTF-8 LC_CTYPE=zh_CN.UTF-8
export LD_LIBRARY_PATH="$HOME/.local/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

# 假 curl：记录次数与请求配置；fail 标记存在时返回 HTTP 500（测错误重试）
export RSTYPE_TEST_TMP="$TMP"
export RSTYPE_ASSIST_CURL="$TMP/fake-curl.sh"
export RSTYPE_TRANSLATE_LOCAL_CONFIG="$XDG_CONFIG_HOME/rstype/translate-local.conf"
mkdir -p "$TMP/req" "$TMP/local"
cat > "$TMP/fake-curl.sh" <<'EOF'
#!/bin/sh
cfg=""; prev=""
for a in "$@"; do
  if [ "$prev" = "--config" ]; then cfg="$a"; fi
  prev="$a"
done
n=0
[ -f "$RSTYPE_TEST_TMP/count" ] && n=$(cat "$RSTYPE_TEST_TMP/count")
n=$((n + 1))
# 先复制请求配置再递增计数，避免测试看到计数后配置尚未落盘
cp "$cfg" "$RSTYPE_TEST_TMP/req/req-$n.conf" 2>/dev/null || true
echo "$n" > "$RSTYPE_TEST_TMP/count"
if [ -e "$RSTYPE_TEST_TMP/fail" ]; then
  printf '{"error":{"message":"fake upstream failure"}}'
  printf '\n500'
else
  printf '{"choices":[{"message":{"content":"FAKE_TRANSLATION"}}]}'
  printf '\n200'
fi
EOF
chmod +x "$TMP/fake-curl.sh"
curl_count() { cat "$TMP/count" 2>/dev/null || echo 0; }

"$FCITX" --disable xim >"$TMP/fcitx5.log" 2>&1 &
FPID=$!
for _ in $(seq 1 60); do busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && break; sleep 0.2; done
sleep 0.7
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 SetCurrentIM s rstype >/dev/null 2>&1
sleep 0.3

OUT="$TMP/entry.txt"
cat > "$TMP/gtk_test.py" <<'PY'
import sys, gi
gi.require_version('Gtk', '3.0')
from gi.repository import Gtk
out = sys.argv[1]
open(out, "w", encoding="utf-8").write("")
w = Gtk.Window(title="translate-test"); w.move(240, 180); w.set_default_size(560, 140)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10); w.add(box)
e1 = Gtk.Entry(); box.pack_start(e1, False, False, 0)
e2 = Gtk.Entry(); e2.set_visibility(False); e2.set_input_purpose(Gtk.InputPurpose.PASSWORD)
box.pack_start(e2, False, False, 0)
def changed(ed):
    open(out, "w", encoding="utf-8").write(ed.get_text())
e1.connect("changed", changed)
e2.connect("changed", lambda ed: open(out + ".pw", "w", encoding="utf-8").write(ed.get_text()))
w.connect("destroy", Gtk.main_quit)
w.show_all(); e1.grab_focus(); Gtk.main()
PY
"$PY" "$TMP/gtk_test.py" "$OUT" >"$TMP/gtk.log" 2>&1 &
GPID=$!
WID=""
for _ in $(seq 1 40); do sleep 0.2; WID="$(xdotool search --name "translate-test" 2>/dev/null | tail -1)"; [ -n "$WID" ] && break; done
if [ -z "$WID" ]; then
    echo "SKIP: GTK 测试窗口未启动（见 $TMP/gtk.log）"
    exit 0
fi
xdotool windowfocus --sync "$WID" 2>/dev/null
xdotool mousemove --window "$WID" 100 18 click 1; sleep 0.3

out_text() { cat "$OUT" 2>/dev/null || true; }
wait_out() {
    local want="$1" tries="${2:-50}"
    for _ in $(seq 1 "$tries"); do
        [ "$(out_text)" = "$want" ] && return 0
        sleep 0.1
    done
    return 1
}
wait_calls() {
    local want="$1" tries="${2:-50}"
    for _ in $(seq 1 "$tries"); do
        [ "$(curl_count)" -ge "$want" ] && return 0
        sleep 0.1
    done
    return 1
}
shift_tap() { xdotool key --delay 80 Shift_L; sleep 0.3; }
type_pinyin() { xdotool type --delay 70 "$1"; sleep 0.25; }

# 1) 进入「译」：中 → 英 → 译（两次短按 Shift），选词只攒原文、停顿 0.5s 后翻译、回车/空格上屏译文
shift_tap; shift_tap
type_pinyin "nihao"
xdotool key space; sleep 0.2
if [ "$(out_text)" = "" ]; then ok "「译」模式选词不上屏（原文攒在候选区）"; else bad "选词不应直接上屏，实际=$(out_text)"; fi
c0="$(curl_count)"
if [ "$c0" = "0" ]; then ok "停顿 0.5 秒前不发送翻译请求"; else bad "过早发送请求（次数 $c0）"; fi
if wait_calls 1 40 && [ "$(out_text)" = "" ]; then ok "停顿后触发翻译（请求已发出，原文仍未上屏）"; else bad "未按停顿触发翻译（count=$(curl_count)）"; fi
REQ1="$TMP/req/req-1.conf"
if [ -f "$REQ1" ] && grep -q "翻译成英文" "$REQ1" && grep -q "你好" "$REQ1" && grep -q "demo-model" "$REQ1" && grep -q "Authorization: Bearer sk-translate-e2e-123456" "$REQ1"; then
    ok "请求含系统提示/原文/模型/BYOK 授权"
else
    bad "翻译请求内容异常: $(head -c 300 "$REQ1" 2>/dev/null)"
fi
sleep 0.25
xdotool key Return
if wait_out "FAKE_TRANSLATION" 30; then ok "回车/空格上屏译文"; else bad "译文未上屏，实际=$(out_text)"; fi

# 2) 继续下一句，Shift+回车上屏原文并退出「译」；随后中文正常输入
type_pinyin "zhongguo"; xdotool key space; sleep 0.15
if [ "$(out_text)" = "FAKE_TRANSLATION" ]; then ok "译文上屏后仍留在「译」模式继续攒原文"; else bad "上屏后状态异常: $(out_text)"; fi
xdotool key shift+Return; sleep 0.3
if wait_out "FAKE_TRANSLATION中国" 30; then ok "Shift+回车原样上屏原文并退出「译」"; else bad "Shift+回车原文上屏失败: $(out_text)"; fi
type_pinyin "nihao"; xdotool key space; sleep 0.3
if wait_out "FAKE_TRANSLATION中国你好" 30; then ok "退出后回到中文正常输入"; else bad "退出后中文输入异常: $(out_text)"; fi

# 3) 再次进入「译」：译文未就绪时按回车，译好后自动上屏
before="$(out_text)"
shift_tap; shift_tap
type_pinyin "nihao"; xdotool key space; sleep 0.08; xdotool key Return
if wait_out "${before}FAKE_TRANSLATION" 60; then ok "未译完按回车：译好后自动上屏译文"; else bad "自动上屏失败: $(out_text)"; fi

# 4) Esc 先清原文、再退出「译」；退出后中文正常
before="$(out_text)"
type_pinyin "nihao"; xdotool key space; sleep 0.15
xdotool key Escape; sleep 0.2
xdotool key Escape; sleep 0.25
if [ "$(out_text)" = "$before" ]; then ok "Esc 清空原文（不上屏）并退出「译」"; else bad "Esc 后输出变化: $(out_text)"; fi
type_pinyin "nihao"; xdotool key space; sleep 0.3
if wait_out "${before}你好" 30; then ok "Esc 退出后恢复中文输入"; else bad "Esc 后中文输入异常: $(out_text)"; fi

# 5) 错误提示与回车重试
before="$(out_text)"; calls_before="$(curl_count)"
shift_tap; shift_tap
printf 'fail\n' > "$TMP/fail"
type_pinyin "nihao"; xdotool key space
if wait_calls "$((calls_before + 1))" 40; then ok "失败场景已发出请求"; else bad "失败场景未发请求"; fi
sleep 0.3
if [ "$(out_text)" = "$before" ]; then ok "接口失败不误上屏"; else bad "接口失败仍上屏: $(out_text)"; fi
rm -f "$TMP/fail"
xdotool key Return
if wait_out "${before}FAKE_TRANSLATION" 60; then ok "出错后回车重试成功并自动上屏"; else bad "错误重试失败: $(out_text)"; fi
# 单按 Shift 离开「译」原文原样上屏
before="$(out_text)"
type_pinyin "nihao"; xdotool key space; sleep 0.15
xdotool key Shift_L; sleep 0.3
if wait_out "${before}你好" 30; then ok "单按 Shift 离开「译」：原文原样上屏"; else bad "Shift 离开未上屏原文: $(out_text)"; fi

# 5b) 目标语言/正式语气配置：强制简体中文 + 正式语气改变发送给 BYOK 的翻译指令
printf 'AssistTranslateTarget=Chinese\nAssistTranslateFormal=True\n' >> "$CONF"
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
sleep 0.4
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
calls_before="$(curl_count)"
shift_tap; shift_tap
type_pinyin "nihao"; xdotool key space
if wait_calls "$((calls_before + 1))" 40; then ok "目标语言/正式语气配置已加载"; else bad "目标语言/正式语气配置未触发请求"; fi
REQ_CFG="$TMP/req/req-$((calls_before + 1)).conf"
if [ -f "$REQ_CFG" ] && grep -q "翻译成简体中文" "$REQ_CFG" && grep -q "正式、得体" "$REQ_CFG" && ! grep -q "翻译成英文" "$REQ_CFG"; then
    ok "强制简体中文 + 正式语气改变翻译指令"
else
    bad "翻译目标/语气配置未生效: $(head -c 320 "$REQ_CFG" 2>/dev/null)"
fi
sleep 0.25
xdotool key Return
if wait_out "FAKE_TRANSLATION" 30; then ok "配置后译文仍可上屏"; else bad "配置后译文未上屏: $(out_text)"; fi
sed -i '/^AssistTranslateTarget=/d; /^AssistTranslateFormal=/d' "$CONF"
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
sleep 0.35

# 5c) 纯外文键入入口：译模式按 Tab 切换外文直录，直接输入外文→中文；Tab 再切回拼音
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
shift_tap; shift_tap
xdotool key Tab; sleep 0.25
calls_before="$(curl_count)"
xdotool type --delay 70 "hello"; sleep 0.15
if wait_calls "$((calls_before + 1))" 40; then ok "外文直录：直接键入外文触发翻译"; else bad "外文直录未触发翻译（count=$(curl_count)/$calls_before）"; fi
REQ_EN="$TMP/req/req-$((calls_before + 1)).conf"
if [ -f "$REQ_EN" ] && grep -q "hello" "$REQ_EN" && grep -q "翻译成简体中文" "$REQ_EN"; then
    ok "外文直录原文直接发送并按非中文→简体中文翻译"
else
    bad "外文直录请求异常: $(head -c 320 "$REQ_EN" 2>/dev/null)"
fi
xdotool key space; xdotool type --delay 70 "world"; sleep 0.15
if wait_calls "$((calls_before + 2))" 40; then ok "外文直录空格加入原文并继续翻译"; else bad "外文直录空格未触发更新请求"; fi
REQ_EN2="$TMP/req/req-$((calls_before + 2)).conf"
if [ -f "$REQ_EN2" ] && grep -q "hello world" "$REQ_EN2"; then
    ok "外文直录原文保留空格与完整句子"
else
    bad "外文直录句子异常: $(head -c 320 "$REQ_EN2" 2>/dev/null)"
fi
xdotool key Return
if wait_out "FAKE_TRANSLATION" 30; then ok "外文直录译文可上屏"; else bad "外文直录译文未上屏: $(out_text)"; fi
# Tab 切回拼音：照常拼音选词→译成英文
xdotool key Tab; sleep 0.25
type_pinyin "nihao"; xdotool key space; sleep 0.15
if wait_calls "$((calls_before + 3))" 40; then ok "Tab 切回拼音后恢复中文→英文"; else bad "切回拼音后未触发请求"; fi
REQ_BACK="$TMP/req/req-$((calls_before + 3)).conf"
if [ -f "$REQ_BACK" ] && grep -q "你好" "$REQ_BACK" && grep -q "翻译成英文" "$REQ_BACK"; then
    ok "切回拼音后请求为中文原文→英文"
else
    bad "切回拼音后请求异常: $(head -c 320 "$REQ_BACK" 2>/dev/null)"
fi
xdotool key Return
if wait_out "FAKE_TRANSLATIONFAKE_TRANSLATION" 30; then ok "切回拼音后译文可上屏"; else bad "切回拼音后译文未上屏: $(out_text)"; fi
xdotool key Shift_L; sleep 0.2

# 6) 密码框不进入「译」：Shift 不循环到译、不发送翻译请求
c_before="$(curl_count)"
xdotool mousemove --window "$WID" 100 55 click 1; sleep 0.3
shift_tap; shift_tap
type_pinyin "nihao"; xdotool key space; sleep 0.75
if [ "$(curl_count)" = "$c_before" ]; then ok "密码框内不进入「译」、不发送翻译请求"; else bad "密码框内发出了翻译请求（$c_before -> $(curl_count)）"; fi

# 6b) 自定义互译快捷键：AssistTranslateKey=F9；单按 Shift 只切中英不进入译，F9 进入/离开译
printf 'AssistTranslateKey=F9\n' >> "$CONF"
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
sleep 0.4
xdotool mousemove --window "$WID" 100 18 click 1; sleep 0.25
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
c_before="$(curl_count)"
shift_tap
xdotool type --delay 70 "hello"; sleep 0.3
if wait_out "hello" 30 && [ "$(curl_count)" = "$c_before" ]; then
    ok "自定义互译键配置后单按 Shift 只切中英、不进入「译」"
else
    bad "自定义互译键下单按 Shift 行为异常: out=$(out_text) calls=$(curl_count)/$c_before"
fi
shift_tap
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
xdotool key F9; sleep 0.3
c_before="$(curl_count)"
type_pinyin "nihao"; xdotool key space; sleep 0.15
if wait_calls "$((c_before + 1))" 40; then ok "F9 进入「译」模式并触发翻译"; else bad "F9 未进入译模式/未触发翻译（count=$(curl_count)/$c_before）"; fi
REQ_F9="$TMP/req/req-$((c_before + 1)).conf"
if [ -f "$REQ_F9" ] && grep -q "你好" "$REQ_F9" && grep -q "翻译成英文" "$REQ_F9"; then
    ok "F9 进入「译」后中文原文→英文请求正常"
else
    bad "F9 互译请求异常: $(head -c 320 "$REQ_F9" 2>/dev/null)"
fi
if [ "$(out_text)" = "" ]; then ok "F9「译」模式选词不上屏"; else bad "F9 译模式选词误上屏: $(out_text)"; fi
xdotool key Return
if wait_out "FAKE_TRANSLATION" 30; then ok "F9「译」模式译文可上屏"; else bad "F9 译文未上屏: $(out_text)"; fi
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
xdotool key F9; sleep 0.3
c_before="$(curl_count)"
type_pinyin "nihao"; xdotool key space
if wait_out "你好" 30 && [ "$(curl_count)" = "$c_before" ]; then
    ok "F9 再按离开「译」回到中文输入且不请求"
else
    bad "F9 离开译模式异常: out=$(out_text) calls=$(curl_count)/$c_before"
fi
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
# 6c) 关闭单按 Shift 进入互译（off）：Shift 只切中英，不进入译
sed -i 's/^AssistTranslateKey=.*$/AssistTranslateKey=off/' "$CONF"
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
sleep 0.4
xdotool mousemove --window "$WID" 100 18 click 1; sleep 0.25
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
c_before="$(curl_count)"
shift_tap; shift_tap
type_pinyin "nihao"; xdotool key space; sleep 0.75
if wait_out "你好" 30 && [ "$(curl_count)" = "$c_before" ]; then
    ok "AssistTranslateKey=off：单按 Shift 只切中英、不进入译、不请求"
else
    bad "off 配置行为异常: out=$(out_text) calls=$(curl_count)/$c_before"
fi

# 6d) 本地翻译后端：配置本地翻译器后互译走本机离线翻译（不启动 curl、不读 BYOK）
LOCALDIR="$TMP/local"
cat > "$LOCALDIR/fake-translator.sh" <<'EOF'
#!/bin/sh
n=0
[ -f "$RSTYPE_TEST_TMP/local/count" ] && n=$(cat "$RSTYPE_TEST_TMP/local/count")
n=$((n + 1))
printf '%s\n' "$@" > "$RSTYPE_TEST_TMP/local/args-$n.log"
cat > "$RSTYPE_TEST_TMP/local/stdin-$n.log"
echo "$n" > "$RSTYPE_TEST_TMP/local/count"
printf 'LOCAL_TRANSLATION'
EOF
chmod +x "$LOCALDIR/fake-translator.sh"
mkdir -p "$LOCALDIR/model"; printf 'weights' > "$LOCALDIR/model/w.bin"
local_count() { cat "$LOCALDIR/count" 2>/dev/null || echo 0; }
wait_local() {
    local want="$1" tries="${2:-50}"
    for _ in $(seq 1 "$tries"); do
        [ "$(local_count)" -ge "$want" ] && return 0
        sleep 0.1
    done
    return 1
}
HOME="$HOME" XDG_CONFIG_HOME="$XDG_CONFIG_HOME" XDG_DATA_HOME="$XDG_DATA_HOME" \
    "$HOME/.local/bin/rstype-assist" translate-local configure \
    --translator "$LOCALDIR/fake-translator.sh" --model-dir "$LOCALDIR/model" --timeout 25 >/dev/null 2>&1 \
    && ok "本地翻译配置保存成功" || bad "本地翻译配置保存失败"
sed -i 's/^AssistTranslateKey=off$/AssistTranslateKey=Shift/' "$CONF"
sed -i '/^AssistTranslateBackend=/d' "$CONF"; printf 'AssistTranslateBackend=Local\n' >> "$CONF"
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
sleep 0.4
xdotool mousemove --window "$WID" 100 18 click 1; sleep 0.25
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
c_before="$(curl_count)"; l_before="$(local_count)"
shift_tap; shift_tap
type_pinyin "nihao"; xdotool key space; sleep 0.2
if wait_local "$((l_before + 1))" 40; then ok "本地翻译后端：译模式触发本地翻译器"; else bad "本地翻译器未被调用（local=$(local_count)/$l_before）"; fi
if [ "$(curl_count)" = "$c_before" ]; then ok "本地翻译后端不启动 curl"; else bad "本地翻译后端误启动 curl（$c_before -> $(curl_count)）"; fi
LT_ARGS="$LOCALDIR/args-$((l_before + 1)).log"; LT_STDIN="$LOCALDIR/stdin-$((l_before + 1)).log"
if [ -f "$LT_ARGS" ] && grep -q "$LOCALDIR/model" "$LT_ARGS" && grep -q -- "--target" "$LT_ARGS" && grep -q "^en$" "$LT_ARGS" \
    && grep -q "^natural$" "$LT_ARGS" && ! grep -q "你好" "$LT_ARGS"; then
    ok "本地翻译参数（模型目录/--target en/--tone natural）且原文不进入参数"
else
    bad "本地翻译参数异常: $(tr '\n' ' ' < "$LT_ARGS" 2>/dev/null)"
fi
if [ -f "$LT_STDIN" ] && [ "$(cat "$LT_STDIN")" = "你好" ]; then ok "本地翻译原文经 stdin 传入"; else bad "本地翻译 stdin 异常: $(cat "$LT_STDIN" 2>/dev/null)"; fi
if [ "$(out_text)" = "" ]; then ok "本地翻译选词不上屏"; else bad "本地翻译选词误上屏: $(out_text)"; fi
xdotool key Return
if wait_out "LOCAL_TRANSLATION" 30; then ok "本地翻译译文可上屏"; else bad "本地翻译译文未上屏: $(out_text)"; fi
xdotool key Shift_L; sleep 0.25
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25

# 7) 关闭互译后：Shift 只切中英，不出现「译」，不请求
sed -i 's/^AssistTranslateEnabled=True$/AssistTranslateEnabled=False/; /^AssistTranslateKey=/d; /^AssistTranslateBackend=/d' "$CONF"
rm -f "$XDG_CONFIG_HOME/rstype/translate-local.conf"
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
sleep 0.5
xdotool mousemove --window "$WID" 100 18 click 1; sleep 0.2
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.25
before=""; c_before="$(curl_count)"
shift_tap; shift_tap
type_pinyin "nihao"; xdotool key space; sleep 0.8
if wait_out "${before}你好" 30 && [ "$(curl_count)" = "$c_before" ]; then
    ok "互译关闭：Shift 只切中英、拼音直接上屏、不请求"
else
    bad "互译关闭行为异常: out=$(out_text) calls=$(curl_count)/$c_before"
fi

echo "== v0.4 互译端到端：$pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
