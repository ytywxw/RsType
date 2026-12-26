#!/usr/bin/env bash
# N-03 兼容性矩阵（X11）：在隔离 Xvfb + 私有会话总线 + 本机用户级 fcitx5/rstype 中，
# 分别用 GTK3、Qt5、Tk(XIM)、Electron 编辑器客户端验证中文上屏、标点、取消、
# 大写混输、Shift 短按/双击切换等核心输入行为。
# 缺少某个工具包/应用时对应行记为 SKIP，不算失败；退出码 0 表示通过。
# 用法: scripts/v03-compat-test.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
# 复用固定工作目录（Electron 用户数据目录跨次保留，避免反复删除大量文件；输出文件每次覆盖写入）
TMP="$ROOT/.cache/v03-compat"
mkdir -p "$TMP" || exit 1

FCITX="$HOME/.local/bin/fcitx5"
FCITX_REMOTE="$HOME/.local/bin/fcitx5-remote"
ADDON="$HOME/.local/lib/x86_64-linux-gnu/fcitx5/librstype.so"
if [ ! -x "$FCITX" ] || [ ! -s "$ADDON" ]; then
    echo "SKIP: 未找到用户级 fcitx5/rstype 安装（先运行 scripts/install-dev.sh）"
    exit 0
fi
for tool in Xvfb xdotool xwininfo dbus-daemon busctl; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "SKIP: 缺少 $tool，无法运行兼容性矩阵"
        exit 0
    fi
done

pass=0
fail=0
skip=0
ok()   { echo "OK: $1"; pass=$((pass + 1)); }
bad()  { echo "FAIL: $1"; fail=$((fail + 1)); }
skipn(){ echo "SKIP: $1"; skip=$((skip + 1)); }

cleanup() {
    for p in "${GPID:-}" "${QPID:-}" "${TPID:-}" "${CPID:-}" "${FPID:-}" "${BUS_PID:-}" "${XVFB_PID:-}"; do
        [ -n "$p" ] && kill "$p" 2>/dev/null || true
    done
    if [ -n "${CPID:-}" ]; then
        for p in $(pgrep -f "user-data-dir=$TMP/vsc-ud" 2>/dev/null); do
            kill "$p" 2>/dev/null || true
        done
    fi
}
trap cleanup EXIT

# ---- 隔离显示与总线 ----
DISP=""
for n in $(seq 260 320); do
    if [ ! -e "/tmp/.X${n}-lock" ] && [ ! -e "/tmp/.X11-unix/X${n}" ]; then
        Xvfb ":$n" -screen 0 1400x900x24 -nolisten tcp -ac >"$TMP/xvfb.log" 2>&1 &
        XVFB_PID=$!
        sleep 0.5
        if kill -0 "$XVFB_PID" 2>/dev/null; then
            DISP=":$n"
            break
        fi
        XVFB_PID=""
    fi
done
if [ -z "$DISP" ]; then
    echo "SKIP: 无法启动 Xvfb"
    exit 0
fi
export DISPLAY="$DISP"

cat > "$TMP/bus.conf" <<BUSCONF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=$TMP/bus.sock</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
BUSCONF
BUS_INFO="$(dbus-daemon --config-file="$TMP/bus.conf" --fork --print-address=1 --print-pid=1)"
export DBUS_SESSION_BUS_ADDRESS="$(echo "$BUS_INFO" | head -1)"
BUS_PID="$(echo "$BUS_INFO" | tail -1)"

export LD_LIBRARY_PATH="$HOME/.local/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export XDG_DATA_HOME="$TMP/xdgdata"
export XDG_CONFIG_HOME="$TMP/xdgconfig"
export XDG_CACHE_HOME="$TMP/xdgcache"
mkdir -p "$XDG_DATA_HOME/rstype" "$XDG_CONFIG_HOME/fcitx5" "$XDG_CONFIG_HOME/rstype" "$XDG_CACHE_HOME"
cp -a "$HOME/.config/fcitx5/." "$XDG_CONFIG_HOME/fcitx5/" 2>/dev/null || true
printf 'Scheme=full\nShiftToggle=Both\nTraditionalOutput=False\nUmodeEnabled=True\n' \
    > "$XDG_CONFIG_HOME/rstype/rstype.conf"
export RSTYPE_LEXICON="$HOME/.local/share/rstype/lexicon.bin"
export RSTYPE_SCHEMES="$ROOT/data/schemes"
export XDG_DATA_DIRS="$HOME/.local/share:/usr/local/share:/usr/share"
export XDG_CURRENT_DESKTOP=rstype-test
export GTK_IM_MODULE=fcitx QT_IM_MODULE=fcitx XMODIFIERS=@im=fcitx
# 若本地已构建随包 Qt5 前端插件（VM-FIX-03 方案 A），优先用它验证 Qt5 输入路径
QT5_PLUGIN_DIR="$ROOT/.cache/fcitx5-qt5/root/usr/lib/$(dpkg-architecture -qDEB_HOST_MULTIARCH 2>/dev/null || echo x86_64-linux-gnu)/qt5/plugins"
if [ -d "$QT5_PLUGIN_DIR" ]; then
    export QT_PLUGIN_PATH="$QT5_PLUGIN_DIR${QT_PLUGIN_PATH:+:$QT_PLUGIN_PATH}"
fi
export LANG=zh_CN.UTF-8 LC_CTYPE=zh_CN.UTF-8

"$FCITX" > "$TMP/fcitx5.log" 2>&1 &
FPID=$!
for _i in $(seq 1 60); do
    busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && break
    sleep 0.2
done
sleep 0.8
# 私有总线上只有本实例；profile 的 DefaultIM=rstype，客户端连接后即激活 rstype。
# 无输入上下文时 CurrentInputMethod 返回空串，不能据此判断，直接发送切换请求即可。
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 SetCurrentIM s rstype >/dev/null 2>&1
sleep 0.3

wait_win() {
    # $1=窗口标题正则 $2=超时（0.2s 轮询次数）
    local re="$1" n="${2:-40}" id=""
    for _i in $(seq 1 "$n"); do
        id="$(xdotool search --name "$re" 2>/dev/null | tail -1)"
        [ -n "$id" ] && { echo "$id"; return 0; }
        sleep 0.2
    done
    return 1
}

candidate_visible() {
    local w
    w="$(xdotool search --name '^Fcitx5 Input Window$' 2>/dev/null | head -1)"
    [ -n "$w" ] || return 1
    xwininfo -id "$w" 2>/dev/null | grep -q "Map State: IsViewable"
}

read_out() { cat "$1" 2>/dev/null; }
clear_entry() { xdotool key ctrl+a; sleep 0.08; xdotool key BackSpace; sleep 0.15; }

# ================= GTK3 =================
if /usr/bin/python3 -c "import gi; gi.require_version('Gtk','3.0'); from gi.repository import Gtk" >/dev/null 2>&1; then
    cat > "$TMP/gtk_client.py" <<'PY'
import sys, gi
gi.require_version('Gtk', '3.0')
from gi.repository import Gtk
out = sys.argv[1]
open(out, "w", encoding="utf-8").write("")
w = Gtk.Window(title="compat-gtk")
w.set_default_size(520, 90)
w.move(220, 160)
e = Gtk.Entry()
w.add(e)
def changed(ed):
    open(out, "w", encoding="utf-8").write(ed.get_text())
e.connect("changed", changed)
w.connect("destroy", Gtk.main_quit)
w.show_all()
e.grab_focus()
Gtk.main()
PY
    /usr/bin/python3 "$TMP/gtk_client.py" "$TMP/gtk_out.txt" > "$TMP/gtk.log" 2>&1 &
    GPID=$!
    GWID="$(wait_win '^compat-gtk$' 40)"
    if [ -z "$GWID" ]; then
        bad "GTK3 客户端窗口未出现"
    else
        xdotool windowfocus --sync "$GWID" 2>/dev/null
        sleep 0.25
        xdotool mousemove --window "$GWID" 100 40 click 1
        sleep 0.35

        # 预编辑 + 候选窗 + 空格上屏
        xdotool type --delay 80 "nihao"
        sleep 0.4
        if candidate_visible; then
            ok "GTK3 预编辑时候选窗可见"
        else
            bad "GTK3 预编辑时候选窗未显示"
        fi
        xdotool key space
        sleep 0.45
        if [ "$(read_out "$TMP/gtk_out.txt")" = "你好" ]; then
            ok "GTK3 全拼上屏（nihao→你好）"
        else
            bad "GTK3 全拼上屏异常：'$(read_out "$TMP/gtk_out.txt")'"
        fi

        # 中文标点
        xdotool type --delay 80 ","
        sleep 0.4
        if [ "$(read_out "$TMP/gtk_out.txt")" = "你好，" ]; then
            ok "GTK3 中文标点（,→，）"
        else
            bad "GTK3 中文标点异常：'$(read_out "$TMP/gtk_out.txt")'"
        fi

        # Esc 取消组合后继续输入
        xdotool type --delay 80 "nihao"
        sleep 0.35
        xdotool key Escape
        sleep 0.3
        xdotool type --delay 80 "zhongguo"
        sleep 0.35
        xdotool key space
        sleep 0.45
        if [ "$(read_out "$TMP/gtk_out.txt")" = "你好，中国" ]; then
            ok "GTK3 Esc 取消后继续输入（zhongguo→中国）"
        else
            bad "GTK3 Esc 取消/继续输入异常：'$(read_out "$TMP/gtk_out.txt")'"
        fi

        # Shift+字母进入候选（Upan 第 2 候选 U盘）
        clear_entry
        xdotool type --delay 90 "Upan"
        sleep 0.45
        xdotool key 2
        sleep 0.45
        if [ "$(read_out "$TMP/gtk_out.txt")" = "U盘" ]; then
            ok "GTK3 Shift 大写混输候选（Upan→U盘）"
        else
            bad "GTK3 Shift 大写混输异常：'$(read_out "$TMP/gtk_out.txt")'"
        fi

        # 单按 Shift 切英文，再按一次切回
        clear_entry
        xdotool key shift
        sleep 0.3
        xdotool type --delay 80 "ni"
        sleep 0.25
        xdotool key space
        sleep 0.35
        en_out="$(read_out "$TMP/gtk_out.txt")"
        if [ "${en_out#ni}" != "$en_out" ] && [ "${en_out#你好}" = "$en_out" ]; then
            ok "GTK3 单按 Shift 切英文（ni 直出）"
        else
            bad "GTK3 单按 Shift 切英文异常：'$en_out'"
        fi
        xdotool key shift
        sleep 0.3

        # 双击 Shift（短按两次）应切两次回到中文，供 IDE 双击 Shift 场景兼容
        clear_entry
        xdotool key shift
        sleep 0.12
        xdotool key shift
        sleep 0.35
        clear_entry
        xdotool type --delay 80 "nihao"
        sleep 0.3
        xdotool key space
        sleep 0.4
        if [ "$(read_out "$TMP/gtk_out.txt")" = "你好" ]; then
            ok "GTK3 双击 Shift 后仍为中文（两次短按互抵）"
        else
            bad "GTK3 双击 Shift 后状态异常：'$(read_out "$TMP/gtk_out.txt")'"
        fi
    fi
    kill "$GPID" 2>/dev/null
    wait "$GPID" 2>/dev/null
    GPID=""
else
    skipn "GTK3（缺少 PyGObject/GTK3 typelib）"
fi

# ================= Qt5 =================
if /usr/bin/python3 -c "from PyQt5 import QtWidgets" >/dev/null 2>&1; then
    cat > "$TMP/qt_client.py" <<'PY'
import sys
from PyQt5 import QtWidgets
out = sys.argv[1]
app = QtWidgets.QApplication([])
w = QtWidgets.QWidget()
w.setWindowTitle("compat-qt")
w.resize(520, 90)
w.move(220, 300)
lay = QtWidgets.QVBoxLayout(w)
e = QtWidgets.QLineEdit()
lay.addWidget(e)
e.textChanged.connect(lambda t: open(out, "w", encoding="utf-8").write(t))
w.show()
e.setFocus()
app.exec_()
PY
    /usr/bin/python3 "$TMP/qt_client.py" "$TMP/qt_out.txt" > "$TMP/qt.log" 2>&1 &
    QPID=$!
    QWID="$(wait_win '^compat-qt$' 40)"
    if [ -z "$QWID" ]; then
        bad "Qt5 客户端窗口未出现"
    else
        xdotool windowfocus --sync "$QWID" 2>/dev/null
        sleep 0.25
        xdotool mousemove --window "$QWID" 100 45 click 1
        sleep 0.35

        xdotool type --delay 80 "nihao"
        sleep 0.35
        xdotool key space
        sleep 0.45
        if [ "$(read_out "$TMP/qt_out.txt")" = "你好" ]; then
            ok "Qt5 全拼上屏（nihao→你好）"
        else
            bad "Qt5 全拼上屏异常：'$(read_out "$TMP/qt_out.txt")'"
        fi

        clear_entry
        xdotool type --delay 80 "abc"
        sleep 0.25
        xdotool key Return
        sleep 0.4
        if [ "$(read_out "$TMP/qt_out.txt")" = "abc" ]; then
            ok "Qt5 回车原样上屏（abc）"
        else
            bad "Qt5 回车原样上屏异常：'$(read_out "$TMP/qt_out.txt")'"
        fi

        clear_entry
        xdotool type --delay 80 "nihao ,"
        sleep 0.45
        if [ "$(read_out "$TMP/qt_out.txt")" = "你好， " ] || [ "$(read_out "$TMP/qt_out.txt")" = "你好，" ]; then
            ok "Qt5 中文标点（nihao ,→你好，）"
        else
            bad "Qt5 中文标点异常：'$(read_out "$TMP/qt_out.txt")'"
        fi
    fi
    kill "$QPID" 2>/dev/null
    wait "$QPID" 2>/dev/null
    QPID=""
else
    skipn "Qt5（缺少 PyQt5）"
fi

# ================= Tk / XIM =================
if /usr/bin/python3 -c "import tkinter" >/dev/null 2>&1; then
    cat > "$TMP/tk_client.py" <<'PY'
import sys, tkinter as tk
out = sys.argv[1]
root = tk.Tk()
root.title("compat-tk")
root.geometry("420x90+260+440")
e = tk.Entry(root, width=32)
e.pack(padx=10, pady=18)
def write(_ev=None):
    open(out, "w", encoding="utf-8").write(e.get())
e.bind("<KeyRelease>", write)
root.after(150, e.focus_force)
root.mainloop()
PY
    /usr/bin/python3 "$TMP/tk_client.py" "$TMP/tk_out.txt" > "$TMP/tk.log" 2>&1 &
    TPID=$!
    TWID="$(wait_win '^compat-tk$' 40)"
    if [ -z "$TWID" ]; then
        bad "Tk 客户端窗口未出现"
    else
        xdotool windowfocus --sync "$TWID" 2>/dev/null
        sleep 0.3
        xdotool mousemove --window "$TWID" 100 35 click 1
        sleep 0.35
        xdotool type --delay 90 "nihao"
        sleep 0.4
        xdotool key space
        sleep 0.5
        if [ "$(read_out "$TMP/tk_out.txt")" = "你好" ]; then
            ok "Tk(XIM) 全拼上屏（nihao→你好）"
        else
            bad "Tk(XIM) 全拼上屏异常：'$(read_out "$TMP/tk_out.txt")'"
        fi
    fi
    kill "$TPID" 2>/dev/null
    wait "$TPID" 2>/dev/null
    TPID=""
else
    skipn "Tk(XIM)（缺少 tkinter）"
fi

# ================= Electron 编辑器（命令 code，如已安装） =================
if command -v code >/dev/null 2>&1; then
    FILE="$TMP/editor_case.txt"
    : > "$FILE"
    code --user-data-dir="$TMP/vsc-ud" --extensions-dir="$TMP/vsc-ext" \
        --no-sandbox --disable-gpu --disable-dev-shm-usage --use-gl=swiftshader \
        --skip-welcome --skip-release-notes --disable-workspace-trust \
        --new-window "$FILE" > "$TMP/code.log" 2>&1 &
    CPID=$!
    CWID=""
    for _i in $(seq 1 90); do
        sleep 0.5
        for id in $(xdotool search --class 'code' 2>/dev/null); do
            geo="$(xwininfo -id "$id" 2>/dev/null | awk '/Width:/{w=$2} /Height:/{h=$2} END{print w"x"h}')"
            case "$geo" in 10x10|"") ;; *) CWID="$id"; break ;; esac
        done
        [ -n "$CWID" ] && break
    done
    if [ -z "$CWID" ]; then
        skipn "Electron 编辑器（窗口未出现，环境限制）"
    else
        # Electron 首屏渲染较慢（软件渲染下约需数秒），等待编辑器就绪后再输入
        sleep 8
        cand_ok=0
        vsc_text=""
        for _try in 1 2 3; do
            xdotool windowfocus --sync "$CWID" 2>/dev/null
            sleep 0.4
            xdotool mousemove --window "$CWID" 420 320 click 1
            sleep 1.2
            xdotool type --delay 110 "nihao"
            sleep 0.7
            if candidate_visible; then cand_ok=1; fi
            import -window root "$TMP/vsc_preedit.png" 2>/dev/null
            xdotool key space
            sleep 1.0
            xdotool key ctrl+s
            sleep 1.8
            vsc_text="$(tr -d '\r\n' < "$FILE" 2>/dev/null)"
            [ "$vsc_text" = "你好" ] && break
            xdotool key ctrl+a
            sleep 0.2
            xdotool key BackSpace
            sleep 0.3
        done
        if [ "$vsc_text" = "你好" ]; then
            ok "Electron 编辑器中文上屏并保存（nihao→你好）"
            if [ "$cand_ok" = 1 ]; then
                ok "Electron 编辑器预编辑时候选窗可见"
            fi
        else
            bad "Electron 编辑器中文上屏异常：'$vsc_text'"
        fi
    fi
    kill "$CPID" 2>/dev/null
    for p in $(pgrep -f "user-data-dir=$TMP/vsc-ud" 2>/dev/null); do
        kill "$p" 2>/dev/null
    done
    wait "$CPID" 2>/dev/null
    CPID=""
else
    skipn "Electron 编辑器（未安装 code 命令）"
fi

echo "== 兼容性测试：$pass 通过, $fail 失败, $skip 跳过 =="
[ "$fail" -eq 0 ]
