#!/usr/bin/env bash
# 常驻内存基线测量（v0.2 WP-11 对比 Phase R 用）。
# 隔离 Xvfb + 私有 D-Bus 会话总线 + 临时缓存目录启动内置 fcitx5、rstype-clipboardd、
# rstype-inputd，启动后 2.5 秒读取 /proc/<pid>/status 的 VmRSS。
# 用法: scripts/measure-memory.sh  （需要已通过 scripts/install-dev.sh 安装到 ~/.local）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CACHE="$ROOT/.cache"
mkdir -p "$CACHE"
export LD_LIBRARY_PATH="$HOME/.local/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

FCITX5_BIN="$HOME/.local/bin/fcitx5"
CLIP_BIN="$HOME/.local/bin/rstype-clipboardd"
INPUTD_BIN="$HOME/.local/bin/rstype-inputd"
for b in "$FCITX5_BIN" "$CLIP_BIN" "$INPUTD_BIN"; do
    [ -x "$b" ] || { echo "缺少 $b（请先运行 scripts/install-dev.sh）" >&2; exit 1; }
done
command -v Xvfb >/dev/null 2>&1 || { echo "缺少 Xvfb（用于隔离显示测量）" >&2; exit 1; }
command -v dbus-daemon >/dev/null 2>&1 || { echo "缺少 dbus-daemon" >&2; exit 1; }

TMP="$(mktemp -d /tmp/rstype-memory-XXXXXX)"
BUS_SOCK="$CACHE/measure-bus-$$.sock"
XVFB_PID=""
BUS_PID=""
FCITX_PID=""
CLIP_PID=""
INPUT_PID=""
DISP_NUM=""
cleanup() {
    for p in "$FCITX_PID" "$CLIP_PID" "$INPUT_PID" "$BUS_PID" "$XVFB_PID"; do
        [ -n "$p" ] && kill "$p" 2>/dev/null || true
    done
    wait 2>/dev/null || true
    rm -f "$BUS_SOCK"
    python3 - "$TMP" <<'PYCLEAN'
import shutil, sys
shutil.rmtree(sys.argv[1], ignore_errors=True)
PYCLEAN
}
trap cleanup EXIT

# 选一个可用显示号启动 Xvfb
for n in $(seq 80 96); do
    if [ ! -e "/tmp/.X11-unix/X$n" ] && [ ! -e "/tmp/.X$n-lock" ]; then
        Xvfb ":$n" -screen 0 1280x800x24 -nolisten tcp -ac >"$TMP/xvfb.log" 2>&1 &
        XVFB_PID=$!
        sleep 0.5
        if kill -0 "$XVFB_PID" 2>/dev/null; then
            DISP_NUM="$n"
            break
        fi
        XVFB_PID=""
    fi
done
[ -n "$DISP_NUM" ] || { echo "无法启动 Xvfb" >&2; cat "$TMP/xvfb.log" >&2; exit 1; }
export DISPLAY=":$DISP_NUM"

# 私有会话总线（不碰桌面会话总线）
rm -f "$BUS_SOCK"
cat > "$TMP/bus.conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=$BUS_SOCK</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
BUS_INFO="$(dbus-daemon --config-file="$TMP/bus.conf" --fork --print-address=1 --print-pid=1)" || {
    echo "dbus-daemon 启动失败" >&2; exit 1; }
export DBUS_SESSION_BUS_ADDRESS="$(echo "$BUS_INFO" | head -1)"
BUS_PID="$(echo "$BUS_INFO" | tail -1)"
unset DBUS_SESSION_BUS_PID 2>/dev/null || true
export XDG_CURRENT_DESKTOP=rstype-memory-test
# 隔离缓存/历史文件，不影响正在运行的桌面会话与用户数据
mkdir -p "$TMP/cache"
export XDG_CACHE_HOME="$TMP/cache"
export RSTYPE_CLIPBOARDD_SOCK="$TMP/clipboardd.sock"
export RSTYPE_CLIPBOARD_HISTORY="$TMP/clipboard.tsv"

"$CLIP_BIN" serve >"$TMP/clipboardd.log" 2>&1 &
CLIP_PID=$!
"$INPUTD_BIN" serve >"$TMP/inputd.log" 2>&1 &
INPUT_PID=$!
"$FCITX5_BIN" -r -D --disable xim >"$TMP/fcitx5.log" 2>&1 &
FCITX_PID=$!
for _ in $(seq 1 50); do
    if busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1; then
        break
    fi
    sleep 0.2
done
sleep 2.5

rss_kb() {
    awk '/^VmRSS:/{print $2}' "/proc/$1/status" 2>/dev/null
}
f_rss="$(rss_kb "$FCITX_PID")"
c_rss="$(rss_kb "$CLIP_PID")"
i_rss="$(rss_kb "$INPUT_PID")"
if [ -z "$f_rss" ] || [ -z "$c_rss" ] || [ -z "$i_rss" ]; then
    echo "内存测量失败（进程未存活）:" >&2
    echo "  fcitx5 pid=$FCITX_PID rss=${f_rss:-?} log=$(tail -2 "$TMP/fcitx5.log" 2>/dev/null)" >&2
    echo "  clipboardd pid=$CLIP_PID rss=${c_rss:-?} log=$(tail -2 "$TMP/clipboardd.log" 2>/dev/null)" >&2
    echo "  inputd pid=$INPUT_PID rss=${i_rss:-?} log=$(tail -2 "$TMP/inputd.log" 2>/dev/null)" >&2
    exit 1
fi
echo "常驻内存测量（隔离 Xvfb :$DISP_NUM + 私有会话总线，启动后 2.5s VmRSS）"
printf 'fcitx5_rss_kb=%s  (%.1f MB)\n' "$f_rss" "$(awk -v k="$f_rss" 'BEGIN{printf "%.1f", k/1024}')"
printf 'clipboardd_rss_kb=%s  (%.1f MB)\n' "$c_rss" "$(awk -v k="$c_rss" 'BEGIN{printf "%.1f", k/1024}')"
printf 'inputd_rss_kb=%s  (%.1f MB)\n' "$i_rss" "$(awk -v k="$i_rss" 'BEGIN{printf "%.1f", k/1024}')"
