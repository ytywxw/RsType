#!/usr/bin/env bash
# v0.4 语音转文字输入法内联端到端测试（隔离 Xvfb + 私有会话总线 + 私有 fcitx5 + GTK 输入框 + 假录音/假识别器/假 curl）。
# 覆盖：按住右 Alt 录音→松开识别→内联预览（不上屏）→回车/空格上屏、Esc 取消、
# 开启 AI 润色后识别完成自动整理并预览整理结果、识别失败提示且不误上屏、
# 密码框不启动语音、关闭语音后右 Alt 不录音；自定义语音键 F9（Alt/Ctrl+F9 不触发）。
# 不联网、不访问真实麦克风。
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
        echo "SKIP: 缺少 $tool，无法运行语音端到端测试"
        exit 0
    fi
done
if ! "$PY" -c "import gi; gi.require_version('Gtk','3.0'); from gi.repository import Gtk" >/dev/null 2>&1; then
    echo "SKIP: 缺少 GTK3 Python 绑定"
    exit 0
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/rstype-v04-voice-ime.XXXXXX")" || exit 1
XVFB_PID=""; FPID=""; GPID=""; BUS_PID=""; CPID=""
cleanup() {
    for p in "$GPID" "$FPID" "$CPID" "$BUS_PID" "$XVFB_PID"; do
        [ -n "$p" ] && kill "$p" 2>/dev/null || true
    done
    if [ -n "${RSTYPE_KEEP_TMP:-}" ]; then echo "KEEP_TMP=$TMP"; else rm -rf "$TMP"; fi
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
mkdir -p "$XDG_DATA_HOME/rstype" "$XDG_CONFIG_HOME/fcitx5" "$XDG_CONFIG_HOME/rstype" "$XDG_CACHE_HOME" "$XDG_STATE_HOME" "$TMP/tmpdir"
export TMPDIR="$TMP/tmpdir"
cp -a "$HOME/.config/fcitx5/." "$XDG_CONFIG_HOME/fcitx5/" 2>/dev/null || true
CONF="$XDG_CONFIG_HOME/rstype/rstype.conf"
printf 'Scheme=full\nShiftToggle=Both\nTraditionalOutput=False\nUmodeEnabled=True\nAssistVoiceEnabled=True\nAssistVoiceConsent=True\nAssistPolishEnabled=False\nAssistPolishConsent=False\n' > "$CONF"
BYOK="$XDG_CONFIG_HOME/rstype/assist-byok.conf"
printf 'BaseUrl=https://api.example.test/v1\nModel=demo-model\nApiKey=sk-voice-e2e-123456\nTimeoutSecs=15\n' > "$BYOK"
chmod 600 "$BYOK"
VOICE_MODEL="$XDG_DATA_HOME/rstype/models/voice/demo"
mkdir -p "$VOICE_MODEL"
printf 'fake-model-bytes' > "$VOICE_MODEL/model.onnx"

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
mkdir -p "$TMP/req"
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
  printf '{"choices":[{"message":{"content":"明天下午开会。"}}]}'
  printf '\n200'
fi
EOF
chmod +x "$TMP/fake-curl.sh"
curl_count() { cat "$TMP/count" 2>/dev/null || echo 0; }

# 剪贴板服务（隔离 XDG，供「上屏同时复制结果」验证）
CLIPD="$HOME/.local/bin/rstype-clipboardd"
if [ -x "$CLIPD" ]; then
    "$CLIPD" >"$TMP/clipboardd.log" 2>&1 &
    CPID=$!
    for _ in $(seq 1 50); do [ -S "$XDG_CACHE_HOME/rstype/clipboardd.sock" ] && break; sleep 0.1; done
fi

# 假识别器 / 假录音 / 语音配置
cat > "$TMP/fake-recognizer.sh" <<'EOF2'
#!/bin/sh
echo "$1|$2" >> "$RSTYPE_TEST_TMP/rec.log"
if [ -e "$RSTYPE_TEST_TMP/rec-fail" ]; then echo "recognizer boom" >&2; exit 2; fi
printf '嗯那个 明天下午开会\n'
EOF2
chmod +x "$TMP/fake-recognizer.sh"
/usr/bin/python3 - "$TMP/sample.wav" <<'PYWAV'
import sys, wave
w = wave.open(sys.argv[1], "wb")
w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000)
w.writeframes(b"\x00" * 3200)
w.close()
PYWAV
export RSTYPE_TEST_SAMPLE_WAV="$TMP/sample.wav"
cat > "$TMP/fake-recorder.sh" <<'EOF2'
#!/bin/sh
echo "$1|$2" >> "$RSTYPE_TEST_TMP/record.log"
cp "$RSTYPE_TEST_SAMPLE_WAV" "$2"
sleep 20
EOF2
chmod +x "$TMP/fake-recorder.sh"
VOICE_CONF="$XDG_CONFIG_HOME/rstype/voice-recognizer.conf"
printf 'Recognizer=%s\nModelDir=%s\nTimeoutSecs=15\nKey=alt\nCopyResult=False\n' "$TMP/fake-recognizer.sh" "$VOICE_MODEL" > "$VOICE_CONF"
chmod 600 "$VOICE_CONF"
export RSTYPE_VOICE_RECORDER="$TMP/fake-recorder.sh"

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
w = Gtk.Window(title="voice-ime-test"); w.move(240, 180); w.set_default_size(560, 140)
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
for _ in $(seq 1 40); do sleep 0.2; WID="$(xdotool search --name "voice-ime-test" 2>/dev/null | tail -1)"; [ -n "$WID" ] && break; done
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
rec_count() { grep -c '|' "$TMP/rec.log" 2>/dev/null || echo 0; }
record_count() { grep -c '|' "$TMP/record.log" 2>/dev/null || echo 0; }
wait_rec() {
    local want="$1" tries="${2:-60}"
    for _ in $(seq 1 "$tries"); do
        [ "$(rec_count)" -ge "$want" ] && return 0
        sleep 0.1
    done
    return 1
}
wait_calls() {
    local want="$1" tries="${2:-60}"
    for _ in $(seq 1 "$tries"); do
        [ "$(curl_count)" -ge "$want" ] && return 0
        sleep 0.1
    done
    return 1
}
hold_alt() { xdotool keydown Alt_R; sleep "${1:-0.4}"; xdotool keyup Alt_R; }
wav_left() { /usr/bin/python3 -c "import glob; print(len(glob.glob('$TMP/tmpdir/rstype-voice-*.wav')))"; }

# 1) 按住右 Alt 录音 → 松开识别 → 内联预览（不上屏）→ 回车提交
hold_alt 0.4
if wait_rec 1 60; then ok "按住右 Alt 说话松开后调用本地识别器"; else bad "识别器未被调用（rec=$(rec_count) record=$(record_count)）"; fi
if grep -q '^30|' "$TMP/record.log" 2>/dev/null; then ok "录音参数为最长 30 秒"; else bad "录音参数异常: $(cat "$TMP/record.log" 2>/dev/null)"; fi
if grep -q "$VOICE_MODEL|" "$TMP/rec.log" 2>/dev/null; then ok "识别器参数为 <ModelDir> <wav>"; else bad "识别器参数异常: $(cat "$TMP/rec.log" 2>/dev/null)"; fi
sleep 0.35
if [ "$(out_text)" = "" ]; then ok "识别结果先在编辑区/候选条内联预览，不自动上屏"; else bad "识别结果不应自动上屏，实际=$(out_text)"; fi
xdotool key Return
if wait_out "嗯那个 明天下午开会" 30; then ok "回车确认后上屏识别原文"; else bad "回车未上屏识别原文，实际=$(out_text)"; fi
sleep 0.2
if [ "$(wav_left)" = "0" ]; then ok "识别后临时录音文件已清理"; else bad "残留临时录音文件: $(wav_left)"; fi

# 1b) 左右 Alt 均可（默认不区分左右）
before="$(out_text)"; r_before="$(rec_count)"
xdotool keydown Alt_L; sleep 0.35; xdotool keyup Alt_L
if wait_rec "$((r_before + 1))" 60; then ok "左 Alt 也可触发语音（默认不区分左右）"; else bad "左 Alt 未触发识别（rec=$(rec_count)/$r_before）"; fi
sleep 0.35
xdotool key Return
if wait_out "${before}嗯那个 明天下午开会" 30; then ok "左 Alt 识别结果回车可上屏"; else bad "左 Alt 识别上屏失败: $(out_text)"; fi

# 1c) 短按 Alt（<200ms）不触发识别
r_before="$(rec_count)"; before="$(out_text)"
xdotool key Alt_L; sleep 0.45
if [ "$(rec_count)" = "$r_before" ] && [ "$(out_text)" = "$before" ]; then ok "短按 Alt 静默取消、不调用识别"; else bad "短按 Alt 误触发识别: rec=$(rec_count)/$r_before out=$(out_text)"; fi

# 2) Esc 取消预览：不上屏
before="$(out_text)"; r_before="$(rec_count)"
hold_alt 0.35
wait_rec "$((r_before + 1))" 60
sleep 0.35
xdotool key Escape; sleep 0.3
if [ "$(out_text)" = "$before" ]; then ok "Esc 取消识别预览（不上屏）"; else bad "Esc 取消后仍上屏: $(out_text)"; fi

# 3) 空格确认上屏
before="$(out_text)"; r_before="$(rec_count)"
hold_alt 0.35
wait_rec "$((r_before + 1))" 60
sleep 0.35
xdotool key space
if wait_out "${before}嗯那个 明天下午开会" 30; then ok "空格确认后上屏识别原文"; else bad "空格未上屏: $(out_text)"; fi

# 3a) 可选：上屏同时复制结果到剪贴板（由剪贴板服务持有所有权，不写历史）
if [ -n "$CPID" ] && command -v xclip >/dev/null 2>&1; then
    sed -i 's/^CopyResult=False$/CopyResult=True/' "$VOICE_CONF"
    printf 'OLDCLIP' | xclip -selection clipboard >/dev/null 2>&1; sleep 0.25
    before="$(out_text)"; r_before="$(rec_count)"
    hold_alt 0.35; wait_rec "$((r_before + 1))" 60; sleep 0.35
    xdotool key Return
    wait_out "${before}嗯那个 明天下午开会" 30
    clip=""
    for _ in $(seq 1 25); do
        clip="$(xclip -o -selection clipboard 2>/dev/null || true)"
        [ "$clip" = "嗯那个 明天下午开会" ] && break
        sleep 0.1
    done
    if [ "$clip" = "嗯那个 明天下午开会" ]; then ok "开启后上屏同时把结果复制到剪贴板"; else bad "剪贴板内容异常: $clip"; fi
    if ! grep -q "嗯那个" "$XDG_CACHE_HOME/rstype/clipboard.tsv" 2>/dev/null; then ok "复制结果不写入剪贴板历史"; else bad "复制结果被写入剪贴板历史"; fi
    sed -i 's/^CopyResult=True$/CopyResult=False/' "$VOICE_CONF"
    printf 'KEEPCLIP' | xclip -selection clipboard >/dev/null 2>&1; sleep 0.25
    before="$(out_text)"; r_before="$(rec_count)"
    hold_alt 0.35; wait_rec "$((r_before + 1))" 60; sleep 0.35
    xdotool key Return
    wait_out "${before}嗯那个 明天下午开会" 30
    sleep 0.8
    clip2="$(xclip -o -selection clipboard 2>/dev/null || true)"
    if [ "$clip2" = "KEEPCLIP" ]; then ok "关闭复制结果时不改动剪贴板"; else bad "关闭复制结果仍改了剪贴板: $clip2"; fi
else
    echo "SKIP: 缺少 clipboardd 或 xclip，跳过复制结果测试"
fi

# 3b) 语音键可配：设为右 Alt 后左 Alt 不触发
sed -i 's/^Key=alt$/Key=right/' "$VOICE_CONF"
rec_b="$(record_count)"; r_b="$(rec_count)"; before="$(out_text)"
xdotool keydown Alt_L; sleep 0.35; xdotool keyup Alt_L; sleep 0.5
if [ "$(record_count)" = "$rec_b" ] && [ "$(rec_count)" = "$r_b" ] && [ "$(out_text)" = "$before" ]; then ok "语音键设为右 Alt 后左 Alt 不触发"; else bad "Key=right 时左 Alt 仍触发: record=$(record_count)/$rec_b rec=$(rec_count)/$r_b"; fi
sed -i 's/^Key=right$/Key=alt/' "$VOICE_CONF"

# 3c) 任意键作语音键：F9 触发录音/识别，Alt 与 Ctrl+F9 不触发
sed -i 's/^Key=alt$/Key=F9/' "$VOICE_CONF"
before="$(out_text)"; r_before="$(rec_count)"
xdotool keydown F9; sleep 0.35; xdotool keyup F9
if wait_rec "$((r_before + 1))" 60; then ok "自定义语音键 F9 可触发录音与识别"; else bad "自定义语音键 F9 未触发（rec=$(rec_count)/$r_before）"; fi
sleep 0.35
xdotool key Escape; sleep 0.25
if [ "$(out_text)" = "$before" ]; then ok "F9 识别预览 Esc 取消不上屏"; else bad "F9 预览取消后仍上屏: $(out_text)"; fi
rec_b="$(record_count)"; r_b="$(rec_count)"
xdotool keydown Alt_L; sleep 0.35; xdotool keyup Alt_L; sleep 0.45
if [ "$(record_count)" = "$rec_b" ] && [ "$(rec_count)" = "$r_b" ] && [ "$(out_text)" = "$before" ]; then ok "语音键设为 F9 后 Alt 不触发"; else bad "Key=F9 时 Alt 仍触发: record=$(record_count)/$rec_b rec=$(rec_count)/$r_b"; fi
xdotool keydown ctrl; sleep 0.05; xdotool keydown F9; sleep 0.25; xdotool keyup F9; xdotool keyup ctrl; sleep 0.35
if [ "$(record_count)" = "$rec_b" ] && [ "$(rec_count)" = "$r_b" ] && [ "$(out_text)" = "$before" ]; then ok "Ctrl+F9 组合不触发语音"; else bad "Ctrl+F9 误触发语音: record=$(record_count)/$rec_b rec=$(rec_count)/$r_b"; fi

# 3d) 修饰键作语音键：右 Ctrl 触发，左 Ctrl 不触发
sed -i 's/^Key=F9$/Key=Control_R/' "$VOICE_CONF"
before="$(out_text)"; r_before="$(rec_count)"
xdotool keydown Control_R; sleep 0.35; xdotool keyup Control_R
if wait_rec "$((r_before + 1))" 60; then ok "自定义修饰键 Control_R 可触发录音与识别"; else bad "Control_R 未触发语音（rec=$(rec_count)/$r_before）"; fi
sleep 0.35
xdotool key Escape; sleep 0.25
if [ "$(out_text)" = "$before" ]; then ok "Control_R 识别预览 Esc 取消不上屏"; else bad "Control_R 预览取消后仍上屏: $(out_text)"; fi
rec_b="$(record_count)"; r_b="$(rec_count)"
xdotool keydown Control_L; sleep 0.35; xdotool keyup Control_L; sleep 0.4
if [ "$(record_count)" = "$rec_b" ] && [ "$(rec_count)" = "$r_b" ] && [ "$(out_text)" = "$before" ]; then ok "语音键设为 Control_R 后左 Ctrl 不触发"; else bad "Key=Control_R 时左 Ctrl 仍触发: record=$(record_count)/$rec_b rec=$(rec_count)/$r_b"; fi
sed -i 's/^Key=Control_R$/Key=alt/' "$VOICE_CONF"

# 4) 开启 AI 润色：识别完成自动整理，预览整理结果，回车提交整理结果
sed -i 's/^AssistPolishEnabled=False$/AssistPolishEnabled=True/; s/^AssistPolishConsent=False$/AssistPolishConsent=True/' "$CONF"
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
sleep 0.4
xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.2
[ "$(out_text)" = "" ] || bad "清空输入框失败: $(out_text)"
c_before="$(curl_count)"; r_before="$(rec_count)"
hold_alt 0.35
wait_rec "$((r_before + 1))" 60
if wait_calls "$((c_before + 1))" 60; then ok "开启 AI 润色后识别完成自动触发整理"; else bad "未自动触发整理（curl=$(curl_count)）"; fi
sleep 0.35
REQ="$TMP/req/req-$((c_before + 1)).conf"
if [ -f "$REQ" ] && grep -q "语音转文字" "$REQ" && grep -q "口水话" "$REQ" && grep -q "嗯那个 明天下午开会" "$REQ" && grep -q "Authorization: Bearer sk-voice-e2e-123456" "$REQ"; then
    ok "自动整理请求含语音整理提示词/转写原文/BYOK 授权"
else
    bad "自动整理请求内容异常: $(head -c 300 "$REQ" 2>/dev/null)"
fi
if [ "$(out_text)" = "" ]; then ok "整理结果同样先预览不上屏"; else bad "整理结果不应自动上屏: $(out_text)"; fi
xdotool key Return
if wait_out "明天下午开会。" 30; then ok "回车提交整理后的文本"; else bad "整理结果未上屏: $(out_text)"; fi

# 5) 识别失败：显示错误提示、不误上屏、可关闭
printf 'fail\n' > "$TMP/rec-fail"
before="$(out_text)"; r_before="$(rec_count)"
hold_alt 0.35
wait_rec "$((r_before + 1))" 60
sleep 0.4
xdotool key Return; sleep 0.25
xdotool key Escape; sleep 0.25
if [ "$(out_text)" = "$before" ]; then ok "识别失败不误上屏（提示后关闭）"; else bad "识别失败仍上屏: $(out_text)"; fi
rm -f "$TMP/rec-fail"

# 6) 密码框不启动语音（不录音、不调识别器）
xdotool mousemove --window "$WID" 100 55 click 1; sleep 0.3
rec_b="$(record_count)"; r_b="$(rec_count)"
hold_alt 0.4
sleep 0.5
if [ "$(record_count)" = "$rec_b" ] && [ "$(rec_count)" = "$r_b" ]; then ok "密码框内不启动语音、不录音"; else bad "密码框内启动了语音: record=$(record_count)/$rec_b rec=$(rec_count)/$r_b"; fi
xdotool mousemove --window "$WID" 100 18 click 1; sleep 0.25

# 7) 关闭语音后：右 Alt 不录音、不识别
sed -i 's/^AssistVoiceEnabled=True$/AssistVoiceEnabled=False/' "$CONF"
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
sleep 0.4
xdotool mousemove --window "$WID" 100 18 click 1; sleep 0.15
rec_b="$(record_count)"; r_b="$(rec_count)"; before="$(out_text)"
hold_alt 0.4
sleep 0.5
if [ "$(record_count)" = "$rec_b" ] && [ "$(rec_count)" = "$r_b" ] && [ "$(out_text)" = "$before" ]; then
    ok "语音关闭后 Alt 不录音、不识别、不改变输入"
else
    bad "语音关闭后行为异常: record=$(record_count)/$rec_b rec=$(rec_count)/$r_b out=$(out_text)"
fi

echo "== v0.4 语音转文字输入法内联：$pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
