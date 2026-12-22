#!/usr/bin/env bash
# v0.2 扩展测试：切回 RsType / 安装接管时的「预热 + D-Bus 名称队列原子交接」。
# 覆盖：真实 fcitx4 仍运行时由会话启动器预热内置 fcitx5，旧进程退出后名称原子交接；
#       交接前已打开的 GTK 应用（fcitx4 客户端协议）无需重启即可继续输入中文；
#       交接后新开应用正常；补丁版 fcitx5 自动重写地址文件触发客户端重连。
# 使用隔离 Xvfb + 私有 D-Bus 会话 + 临时 XDG 目录，不触碰当前桌面会话。
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1

if [ "${RSTYPE_HANDOVER_INNER:-0}" != "1" ]; then
    if command -v dbus-run-session >/dev/null 2>&1; then
        export RSTYPE_HANDOVER_INNER=1
        timeout 120 dbus-run-session -- bash "$0" "$@" 2>/dev/null
        exit $?
    fi
    echo "SKIP: 缺少 dbus-run-session（无法建立隔离会话总线）"
    echo "== 0 通过, 0 失败（跳过） =="
    exit 0
fi

FCITX5_BIN="${RSTYPE_TEST_FCITX5_BIN:-$HOME/.local/bin/fcitx5}"
REMOTE_BIN="${RSTYPE_TEST_FCITX5_REMOTE:-$HOME/.local/bin/fcitx5-remote}"
FCITX4_BIN="/usr/bin/fcitx"
PYTHON="/usr/bin/python3"
DISPLAY_NUM="${RSTYPE_HANDOVER_DISPLAY:-96}"

missing=""
[ -x "$FCITX4_BIN" ] || missing="$missing fcitx4"
[ -x "$FCITX5_BIN" ] || missing="$missing fcitx5($FCITX5_BIN)"
[ -x "$REMOTE_BIN" ] || missing="$missing fcitx5-remote"
command -v Xvfb >/dev/null 2>&1 || missing="$missing Xvfb"
command -v xdotool >/dev/null 2>&1 || missing="$missing xdotool"
command -v busctl >/dev/null 2>&1 || missing="$missing busctl"
[ -z "$missing" ] || { echo "SKIP: 缺少实机交接测试依赖:$missing"; echo "== 0 通过, 0 失败（跳过） =="; exit 0; }
"$PYTHON" -c "import gi; gi.require_version('Gtk','3.0'); from gi.repository import Gtk" 2>/dev/null || {
    echo "SKIP: 缺少 python3-gi/GTK3（无法启动测试应用）"
    echo "== 0 通过, 0 失败（跳过） =="
    exit 0
}

TMP="$(mktemp -d /tmp/rstype-handover-XXXXXX)"
APPS=()
XVFB_PID=""

cleanup() {
    for p in "${APPS[@]}"; do kill "$p" 2>/dev/null || true; done
    if [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] && [ -x "$REMOTE_BIN" ]; then
        env XDG_RUNTIME_DIR="$TMP/runtime" DBUS_SESSION_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS" \
            "$REMOTE_BIN" -e >/dev/null 2>&1 || true
    fi
    pkill -x fcitx >/dev/null 2>&1 || true
    pkill -x fcitx5 >/dev/null 2>&1 || true
    [ -n "$XVFB_PID" ] && kill "$XVFB_PID" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$TMP"
}
trap cleanup EXIT INT TERM

mkdir -p "$TMP/cfg" "$TMP/cache" "$TMP/runtime" "$TMP/bin" "$TMP/logs"
chmod 700 "$TMP/runtime"

# 测试用配置桩：只响应会话启动器调用的只读/准备子命令，不触碰真实用户配置
cat > "$TMP/bin/rstype-config" <<'EOF'
#!/bin/sh
case "$1 $2" in
    "env mode") echo rstype ;;
    *) exit 0 ;;
esac
EOF
chmod +x "$TMP/bin/rstype-config"

# 旧 fcitx4 隔离配置：最小 profile + 禁用可能不稳定的附加引擎
mkdir -p "$TMP/cfg/fcitx/addon"
for a in fcitx-sogouimebs fcitx-sogouimebshdm fcitx-sogouimebshxm; do
    printf '[Addon]\nEnabled=False\n' > "$TMP/cfg/fcitx/addon/$a.conf"
done
cat > "$TMP/cfg/fcitx/profile" <<'EOF'
[Profile]
IMName=fcitx-keyboard-us
EnabledIMList=fcitx-keyboard-us:True,gb18030:False
EOF

# fcitx5 测试配置（默认输入法 rstype）
mkdir -p "$TMP/cfg/fcitx5/conf"
cat > "$TMP/cfg/fcitx5/profile" <<'EOF'
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=rstype

[Groups/0/Items/0]
Name=rstype
Layout=

[GroupOrder]
0=Default
EOF
[ -f "$HOME/.config/fcitx5/conf/classicui.conf" ] && \
    cp "$HOME/.config/fcitx5/conf/classicui.conf" "$TMP/cfg/fcitx5/conf/classicui.conf"
[ -f "$HOME/.config/fcitx5/conf/rstype.conf" ] && \
    cp "$HOME/.config/fcitx5/conf/rstype.conf" "$TMP/cfg/fcitx5/conf/rstype.conf"

cat > "$TMP/gtk_app.py" <<'PY'
#!/usr/bin/python3
import sys
import gi
gi.require_version('Gtk', '3.0')
from gi.repository import Gtk, GLib

log, title = sys.argv[1], sys.argv[2]
x, y = int(sys.argv[3]), int(sys.argv[4])
win = Gtk.Window(title=title)
win.set_default_size(420, 70)
win.move(x, y)
entry = Gtk.Entry()
win.add(entry)
def flush(*_):
    try:
        with open(log, 'w') as f:
            f.write(entry.get_text())
    except OSError:
        pass
entry.connect('changed', flush)
flush()
win.show_all()
def first_focus():
    entry.grab_focus()
    return False
GLib.timeout_add(250, first_focus)
Gtk.main()
PY

owner_pid() {
    local u pid
    u=$(busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
        GetNameOwner s "$1" 2>/dev/null | awk '{print $2}' | tr -d '"')
    [ -z "$u" ] && { echo "-"; return; }
    pid=$(busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus \
        GetConnectionUnixProcessID s "$u" 2>/dev/null | awk '{print $2}')
    echo "${u}/${pid}"
}

clear_entry() {
    xdotool key --clearmodifiers ctrl+a || true
    xdotool key BackSpace || true
    sleep 0.4
}

type_text() {
    local wid="$1" text="$2"
    xdotool windowfocus --sync "$wid" 2>/dev/null || true
    xdotool mousemove --window "$wid" 80 20 click 1 || true
    sleep 0.5
    xdotool type --delay 130 "$text" || true
    sleep 0.6
    xdotool key space || true
    sleep 0.8
}

export DISPLAY=":$DISPLAY_NUM"
export XDG_CONFIG_HOME="$TMP/cfg"
export XDG_CACHE_HOME="$TMP/cache"
export XDG_RUNTIME_DIR="$TMP/runtime"
export LANG=zh_CN.UTF-8 LC_ALL=zh_CN.UTF-8
export LD_LIBRARY_PATH="$HOME/.local/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
unset WAYLAND_DISPLAY

Xvfb ":$DISPLAY_NUM" -screen 0 1024x768x24 -nolisten tcp > "$TMP/logs/xvfb.log" 2>&1 &
XVFB_PID=$!
sleep 1

# 1) 提前运行的旧 fcitx4 + 交接前已打开的 GTK 应用 A
"$FCITX4_BIN" -D > "$TMP/logs/fcitx4.log" 2>&1 &
F4_PID=$!
i=0
while [ "$i" -lt 30 ]; do
    [ "$(owner_pid "org.fcitx.Fcitx-$DISPLAY_NUM")" != "-" ] && break
    sleep 0.2; i=$((i + 1))
done
OLD_OWNER=$(owner_pid "org.fcitx.Fcitx-$DISPLAY_NUM")
if [ "$OLD_OWNER" = "-" ]; then
    echo "  fcitx4 未注册 D-Bus 名称，日志尾部："
    tail -5 "$TMP/logs/fcitx4.log" | sed 's/^/    /'
    echo "== 0 通过, 1 失败 =="
    exit 1
fi
echo "  旧 fcitx4 已服务: $OLD_OWNER (pid=$F4_PID)"

"$PYTHON" "$TMP/gtk_app.py" "$TMP/app_A.log" spike_A 30 30 > "$TMP/logs/appA.stdout" 2>&1 &
APPS+=("$!")
WIDA=""
for _ in $(seq 1 30); do
    WIDA=$(xdotool search --onlyvisible --name '^spike_A$' 2>/dev/null | head -1)
    [ -n "$WIDA" ] && break
    sleep 0.2
done
if [ -z "$WIDA" ]; then
    echo "  测试应用 A 窗口未创建"
    echo "== 0 通过, 1 失败 =="
    exit 1
fi
type_text "$WIDA" "aaa"
echo "  交接前 appA 经旧输入法输出: [$(cat "$TMP/app_A.log" 2>/dev/null)]"

# 2) 调用真实会话启动器（旧 fcitx4 仍在服务）：预热新实例后原子交接
PATH="$TMP/bin:$PATH" \
RSTYPE_CONFIG_BIN="$TMP/bin/rstype-config" \
RSTYPE_FCITX5_BIN="$FCITX5_BIN" \
RSTYPE_FCITX5_REMOTE_BIN="$REMOTE_BIN" \
RSTYPE_KEEP_FCITX4=0 \
    sh "$ROOT/packaging/deb/rstype-fcitx5-autostart" > "$TMP/logs/start.log" 2>&1
START_RC=$?
echo "  session-start rc=$START_RC"
if [ "$START_RC" != 0 ]; then
    sed 's/^/    /' "$TMP/logs/start.log"
    echo "== 0 通过, 1 失败 =="
    exit 1
fi

# 3) 校验进程退出与名称交接
sleep 0.5
if kill -0 "$F4_PID" 2>/dev/null; then
    echo "  旧 fcitx4 进程仍存活"
    echo "== 0 通过, 1 失败 =="
    exit 1
fi
NEW_OWNER=$(owner_pid "org.fcitx.Fcitx-$DISPLAY_NUM")
echo "  交接后名称 owner: $NEW_OWNER"
if [ "$NEW_OWNER" = "-" ] || [ "$NEW_OWNER" = "$OLD_OWNER" ]; then
    echo "  名称未交接给新实例"
    echo "== 0 通过, 1 失败 =="
    exit 1
fi
NEW_PID="${NEW_OWNER##*/}"
if ! tr '\0' ' ' < "/proc/$NEW_PID/cmdline" 2>/dev/null | grep -q fcitx5; then
    echo "  名称所有者不是 fcitx5: $(tr '\0' ' ' < "/proc/$NEW_PID/cmdline" 2>/dev/null)"
    echo "== 0 通过, 1 失败 =="
    exit 1
fi
MACHINE_ID=$(cat /var/lib/dbus/machine-id /etc/machine-id 2>/dev/null | head -1)
if [ ! -s "$TMP/cfg/fcitx/dbus/$MACHINE_ID-$DISPLAY_NUM" ]; then
    echo "  交接后未写入客户端地址文件"
    echo "== 0 通过, 1 失败 =="
    exit 1
fi
echo "  已预热接管: fcitx5 pid=$NEW_PID，地址文件已重写"

# 4) 切到活动态后在应用 A 中输入：应用不应重启即可得到中文
"$REMOTE_BIN" -o >/dev/null 2>&1 || true
sleep 0.3
xdotool windowfocus --sync "$WIDA" 2>/dev/null || true
xdotool mousemove --window "$WIDA" 80 20 click 1 || true
sleep 0.4
clear_entry
type_text "$WIDA" "nihao"
TEXT_A=$(cat "$TMP/app_A.log" 2>/dev/null)
echo "  交接后 appA 输出: [$TEXT_A]"

# 5) 交接后新开应用 B 正常输入
"$PYTHON" "$TMP/gtk_app.py" "$TMP/app_B.log" spike_B 520 30 > "$TMP/logs/appB.stdout" 2>&1 &
APPS+=("$!")
WIDB=""
for _ in $(seq 1 30); do
    WIDB=$(xdotool search --onlyvisible --name '^spike_B$' 2>/dev/null | head -1)
    [ -n "$WIDB" ] && break
    sleep 0.2
done
if [ -z "$WIDB" ]; then
    echo "  新应用 B 窗口未创建"
    echo "== 0 通过, 1 失败 =="
    exit 1
fi
type_text "$WIDB" "nihao"
TEXT_B=$(cat "$TMP/app_B.log" 2>/dev/null)
echo "  新开 appB 输出: [$TEXT_B]"

# 6) postinst 活动 X11 会话触发校验（打桩 loginctl/runuser，不触碰真实桌面会话）
SIM="$TMP/postinst-sim"
mkdir -p "$SIM"
cat > "$SIM/session-start" <<EOF
#!/bin/sh
echo "DISPLAY=\$DISPLAY DBUS=\$DBUS_SESSION_BUS_ADDRESS XDG=\$XDG_RUNTIME_DIR DESKTOP=\$XDG_CURRENT_DESKTOP TYPE=\$XDG_SESSION_TYPE" >> "$SIM/launch.log"
EOF
chmod +x "$SIM/session-start"
awk '/^trigger_active_session\(\) \{/{f=1} f{print} f&&/^\}$/{exit}' \
    "$ROOT/packaging/deb/postinst" | \
    sed "s|/usr/libexec/rstype/rstype-session-start|$SIM/session-start|g" > "$SIM/func.sh"
if [ -s "$SIM/func.sh" ]; then
    cat > "$SIM/body.sh" <<EOF
loginctl() {
    case "\$1" in
        list-sessions) echo "42 1000 kylin :0 -" ;;
        show-session) printf 'Name=kylin\nUser=1000\nType=x11\nDisplay=:0\nRemote=no\nActive=yes\nState=active\nDesktop=ukui\n' ;;
    esac
}
runuser() { shift 3; "\$@"; }
. "$SIM/func.sh"
trigger_active_session; echo "rc=\$?"
EOF
    SIM_RC=$(bash "$SIM/body.sh" 2>/dev/null | sed -n 's/^rc=//p')
    SIM_LOG=$(cat "$SIM/launch.log" 2>/dev/null || true)
    if [ "$SIM_RC" = "0" ] && echo "$SIM_LOG" | grep -q "DISPLAY=:0" && \
       echo "$SIM_LOG" | grep -q "DBUS=unix:path=/run/user/1000/bus" && \
       echo "$SIM_LOG" | grep -q "DESKTOP=ukui TYPE=x11"; then
        echo "  postinst 活动 X11 会话触发: DISPLAY=:0，DBUS/XDG/桌面环境标识已注入"
    else
        echo "  postinst 活动会话触发校验失败（rc=$SIM_RC，log=$SIM_LOG）"
        echo "== 0 通过, 1 失败 =="
        exit 1
    fi
else
    echo "  未从 postinst 提取到 trigger_active_session"
    echo "== 0 通过, 1 失败 =="
    exit 1
fi

if [ "$TEXT_A" = "你好" ] && [ "$TEXT_B" = "你好" ]; then
    echo "OK: 预热+名称队列原子交接：已打开 GTK 应用无需重启即可继续中文输入（含 postinst 活动会话触发）"
    echo "== 1 通过, 0 失败 =="
    exit 0
fi
echo "FAIL: 原子交接后输入未恢复（appA=[$TEXT_A] appB=[$TEXT_B]）"
echo "== 0 通过, 1 失败 =="
exit 1
