#!/usr/bin/env bash
# N-06 开发者模式（devlog）集成测试。
# 覆盖：配置键默认关、核心/FFI 记录与密码框跳过、0600 权限、JSONL 封闭字段、
#       轮转、关闭后零记录、诊断日志不含 devlog、设置页开关（二次确认）/状态/导出/清空。
# 用法: scripts/v03-devlog-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
SETTINGS_PY="/usr/bin/python3"
[ -x "$SETTINGS_PY" ] || SETTINGS_PY="python3"

fail=0
ok() { echo "OK: $1"; }
bad() { echo "FAIL: $1"; fail=1; }

for tool in Xvfb dbus-daemon xdotool import busctl; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "SKIP: 缺少 $tool，无法运行开发者模式隔离测试"
        exit 0
    fi
done
if [ ! -x "$HOME/.local/bin/fcitx5" ] || [ ! -x "$HOME/.local/bin/rstype-config" ]; then
    echo "SKIP: 尚未 install-dev 安装 fcitx5/rstype-config"
    exit 0
fi

# 1) Rust 单测：配置键 + devlog 内核（0600/转义/轮转/字段封闭/上下文截断）
if cargo test --release -p rstype-core devlog > "$ROOT/.cache/v03-devlog-core.log" 2>&1 \
    && cargo test --release -p rstype-config developer_mode >> "$ROOT/.cache/v03-devlog-core.log" 2>&1; then
    ok "Rust 单测：devlog 内核/引擎记录/配置键默认关"
else
    bad "Rust 单测失败（见 .cache/v03-devlog-core.log）"
    tail -20 "$ROOT/.cache/v03-devlog-core.log"
fi

TMP="$ROOT/.cache/v03-devlog"
python3 -c "import shutil; shutil.rmtree('$TMP', ignore_errors=True)"
mkdir -p "$TMP"
# 选一个可用显示号启动 Xvfb（跳过残留锁文件，避免 gtk 窗口起不来）
DISP=""
for n in $(seq 150 220); do
    if [ ! -e "/tmp/.X${n}-lock" ] && [ ! -e "/tmp/.X11-unix/X${n}" ]; then
        Xvfb ":$n" -screen 0 1280x800x24 -nolisten tcp -ac >"$TMP/xvfb.log" 2>&1 &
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
BUS_SOCK="$TMP/bus.sock"; BUS_CONF="$TMP/bus.conf"
cat > "$BUS_CONF" <<BUSCONF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path=$BUS_SOCK</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
BUSCONF
BUS_INFO="$(dbus-daemon --config-file="$BUS_CONF" --fork --print-address=1 --print-pid=1)"
export DBUS_SESSION_BUS_ADDRESS="$(echo "$BUS_INFO" | head -1)"
BUS_PID="$(echo "$BUS_INFO" | tail -1)"
export DISPLAY=$DISP
export LD_LIBRARY_PATH="$HOME/.local/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export XDG_DATA_HOME="$TMP/xdgdata"; export XDG_CONFIG_HOME="$TMP/xdgconfig"
export XDG_CACHE_HOME="$TMP/xdgcache"; export XDG_STATE_HOME="$TMP/xdgstate"
mkdir -p "$XDG_DATA_HOME/rstype" "$XDG_CONFIG_HOME/fcitx5" "$XDG_CONFIG_HOME/rstype" "$XDG_CACHE_HOME" "$XDG_STATE_HOME"
cp -a "$HOME/.config/fcitx5/." "$XDG_CONFIG_HOME/fcitx5/" 2>/dev/null || true
CONF="$XDG_CONFIG_HOME/rstype/rstype.conf"
printf 'Scheme=full\nShiftToggle=Both\nTraditionalOutput=False\nUmodeEnabled=True\n' > "$CONF"
export RSTYPE_LEXICON="$HOME/.local/share/rstype/lexicon.bin"
export RSTYPE_SCHEMES="$ROOT/data/schemes"
export XDG_DATA_DIRS="$HOME/.local/share:/usr/local/share:/usr/share"
export XDG_CURRENT_DESKTOP=rstype-test
export GTK_IM_MODULE=fcitx QT_IM_MODULE=fcitx XMODIFIERS=@im=fcitx
DEVLOG="$XDG_DATA_HOME/rstype/devlog.jsonl"

cleanup() {
    [ -n "${GPID:-}" ] && kill "$GPID" 2>/dev/null || true
    [ -n "${FPID:-}" ] && kill "$FPID" 2>/dev/null || true
    [ -n "${BUS_PID:-}" ] && kill "$BUS_PID" 2>/dev/null || true
    if [ -n "${XVFB_PID:-}" ]; then
        kill "$XVFB_PID" 2>/dev/null || true
        wait "$XVFB_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

"$HOME/.local/bin/fcitx5" --disable xim > "$TMP/fcitx5.log" 2>&1 & FPID=$!
for i in $(seq 1 60); do busctl --user status org.fcitx.Fcitx5 >/dev/null 2>&1 && break; sleep 0.2; done
sleep 0.6
busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 SetCurrentIM s rstype >/dev/null 2>&1

cat > "$TMP/gtk_test.py" <<'PY'
import gi
gi.require_version('Gtk','3.0')
from gi.repository import Gtk
w = Gtk.Window(title="devlog-test"); w.move(260,200); w.set_default_size(520,160)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8); w.add(box)
e1 = Gtk.Entry(); box.pack_start(e1, False, False, 0)
e2 = Gtk.Entry(); e2.set_visibility(False)
e2.set_input_purpose(Gtk.InputPurpose.PASSWORD); box.pack_start(e2, False, False, 0)
w.connect("destroy", Gtk.main_quit)
w.show_all(); e1.grab_focus(); Gtk.main()
PY
"$SETTINGS_PY" "$TMP/gtk_test.py" > "$TMP/gtk.log" 2>&1 & GPID=$!
WID=""
for i in $(seq 1 40); do sleep 0.2; WID=$(xdotool search --name "devlog-test" 2>/dev/null | tail -1); [ -n "$WID" ] && break; done
if [ -z "$WID" ]; then
    bad "GTK 测试窗口未启动（见 $TMP/gtk.log）"
else
    xdotool windowfocus --sync "$WID" 2>/dev/null
    sleep 0.3
    xdotool mousemove --window "$WID" 100 20 click 1; sleep 0.3

    # 2) 默认关闭：不建文件、不记录
    xdotool type --delay 70 "nihao"; sleep 0.25; xdotool key space; sleep 0.35
    xdotool type --delay 70 "abc"; sleep 0.2; xdotool key Return; sleep 0.35
    if [ -e "$DEVLOG" ]; then
        bad "默认关闭时不应创建 devlog.jsonl"
    else
        ok "默认关闭：不创建 devlog 文件"
    fi

    # 3) 开启开发者模式（配置写 True + 重载插件）
    printf 'DeveloperMode=True\n' >> "$CONF"
    busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
    sleep 0.4
    xdotool windowfocus --sync "$WID" 2>/dev/null
    xdotool mousemove --window "$WID" 100 20 click 1; sleep 0.3
    xdotool type --delay 80 "nihao"; sleep 0.3; xdotool key space; sleep 0.5
    xdotool type --delay 80 "nihao"; sleep 0.3; xdotool key space; sleep 0.5
    xdotool type --delay 80 "abc"; sleep 0.25; xdotool key Return; sleep 0.5
    # 密码框：不记录
    xdotool mousemove --window "$WID" 100 60 click 1; sleep 0.3
    xdotool type --delay 70 "nihao"; sleep 0.25; xdotool key space; sleep 0.45

    $SETTINGS_PY - "$DEVLOG" <<'PY'
import datetime, json, pathlib, re, stat, sys
p = pathlib.Path(sys.argv[1])
assert p.exists(), "开启后未生成 devlog.jsonl"
mode = stat.S_IMODE(p.stat().st_mode)
assert mode == 0o600, f"权限应为 0600，实际 {oct(mode)}"
lines = [l for l in p.read_text(encoding="utf-8").splitlines() if l.strip()]
assert len(lines) == 3, f"应记录 3 条（密码框不记），实际 {len(lines)}: {lines}"
keys = {"version", "time", "app", "scheme", "raw_keys", "pinyin",
        "commit_text", "context", "candidates", "selected"}
recs = [json.loads(l) for l in lines]
for r in recs:
    assert set(r.keys()) == keys, f"字段不封闭: {set(r.keys()) ^ keys}"
    assert re.match(r"^\d+\.\d+\.\d+", r["version"]), r["version"]
    assert re.match(r"^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$", r["time"]), r["time"]
    assert r["app"], "app 不应为空"
    assert r["scheme"] == "full", r["scheme"]
    assert r["raw_keys"] in ("nihao", "abc"), r["raw_keys"]
    assert r["pinyin"] == r["raw_keys"], r["pinyin"]
    assert len(r["candidates"]) == 10, len(r["candidates"])
    assert all("text" in c and "score" in c for c in r["candidates"])
r0, r1, r2 = recs
assert r0["commit_text"] == "你好" and r0["selected"] == 0, r0["commit_text"]
assert r0["context"] == "", r0["context"]
assert r1["commit_text"] == "你好" and r1["selected"] == 0
assert r1["context"] == "你好", r1["context"]
assert r2["commit_text"] == "abc" and r2["selected"] is None, r2["selected"]
# 密码框输入不应出现在任何记录中（共 3 条已覆盖）
print("devlog-field-check ok")
PY
    if [ $? -eq 0 ]; then
        ok "开启后记录 3 条封闭字段（0600、上下文、密码框跳过）"
    else
        bad "devlog 字段/密码框校验失败"
    fi

    # 4) 达到 2 MB 自动轮转到 .1
    $SETTINGS_PY - "$DEVLOG" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
p.write_bytes(b"x" * (2 * 1024 * 1024 - 4) + b"\n")
PY
    xdotool windowfocus --sync "$WID" 2>/dev/null
    for _try in 1 2 3; do
        xdotool mousemove --window "$WID" 100 20 click 1; sleep 0.35
        xdotool type --delay 80 "nihao"; sleep 0.3; xdotool key space; sleep 0.5
        [ -s "$DEVLOG.1" ] && break
    done
    if [ -s "$DEVLOG.1" ] && [ "$(wc -l < "$DEVLOG")" -eq 1 ]; then
        ok "超过 2 MB 自动轮转 .1 并开启新文件"
    else
        bad "devlog 轮转失败（.1 存在=$([ -s "$DEVLOG.1" ] && echo yes || echo no)，当前行数=$(wc -l < "$DEVLOG" 2>/dev/null)）"
    fi

    # 5) 关闭开发者模式后不再记录
    $SETTINGS_PY - "$CONF" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
s = p.read_text(encoding="utf-8").replace("DeveloperMode=True", "DeveloperMode=False")
p.write_text(s, encoding="utf-8")
PY
    busctl --user call org.fcitx.Fcitx5 /controller org.fcitx.Fcitx.Controller1 ReloadAddonConfig s rstype >/dev/null 2>&1
    sleep 0.4
    before=$(wc -l < "$DEVLOG")
    xdotool type --delay 70 "nihao"; sleep 0.25; xdotool key space; sleep 0.4
    after=$(wc -l < "$DEVLOG")
    if [ "$before" = "$after" ]; then
        ok "关闭后不再写入（行数保持 $after）"
    else
        bad "关闭后仍写入（$before -> $after）"
    fi

    # 6) 诊断日志导出不含 devlog 内容/路径
    "$HOME/.local/bin/rstype-config" logs > "$TMP/logs.out" 2>&1
    diag=$(ls -t "$XDG_STATE_HOME"/rstype/diagnostics-*.txt 2>/dev/null | head -1)
    if [ -n "$diag" ] && ! grep -qE "devlog\.jsonl|commit_text|你好|nihao" "$diag"; then
        ok "诊断日志不含 devlog 路径与输入内容"
    else
        bad "诊断日志包含 devlog 或输入内容（${diag:-未生成}）"
    fi
fi

# 7) 设置页：默认关、开启确认、状态、导出（0600）、清空（Qt offscreen，隔离目录）
UI="$TMP/ui"
mkdir -p "$UI/cfg/rstype" "$UI/data/rstype" "$UI/glyph" "$UI/trad"
$SETTINGS_PY - "$UI" <<'PY'
import pathlib, sys
ui = pathlib.Path(sys.argv[1])
(ui / "glyph" / "glyph.bin").write_bytes(b"RSGL" + (1).to_bytes(4, "little") + b"\x00" * 16)
(ui / "trad" / "trad.bin").write_bytes(b"RSTRAD01" + (1).to_bytes(4, "little") + b"\x00" * 16)
(ui / "cfg" / "rstype" / "rstype.conf").write_text(
    "Scheme=full\nDeveloperMode=False\nStatsEnabled=False\n", encoding="utf-8")
d = ui / "data" / "rstype"
(d / "devlog.jsonl").write_text('{"marker":"main"}\n', encoding="utf-8")
(d / "devlog.jsonl.1").write_text('{"marker":"old"}\n', encoding="utf-8")
PY
QT_QPA_PLATFORM=offscreen XDG_CONFIG_HOME="$UI/cfg" XDG_DATA_HOME="$UI/data" \
    RSTYPE_SCHEMES="$ROOT/data/schemes" RSTYPE_GLYPH="$UI/glyph/glyph.bin" \
    RSTYPE_TRAD="$UI/trad/trad.bin" RSTYPE_SKIP_AUTO_UPDATE=1 \
    "$SETTINGS_PY" - "$ROOT/settings/rstype-settings.py" "$UI" >"$TMP/ui-test.log" 2>&1 <<'PY'
import importlib.util, os, pathlib, stat, sys
path, ui = sys.argv[1], pathlib.Path(sys.argv[2])
try:
    from PyQt5 import QtCore, QtWidgets
except Exception:
    sys.exit(3)
spec = importlib.util.spec_from_file_location("rstype_settings", path)
mod = importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)
assert mod.DEFAULT_RSTYPE["DeveloperMode"] == "False"
app = QtWidgets.QApplication([])
calls = []
mod.reload_addon = lambda *a, **k: (calls.append(a[0] if a else "rstype"), True)[1]
mod.ConfirmDialog.ask = staticmethod(lambda *a, **k: False)
w = mod.SettingsWindow()
assert hasattr(w, "chk_developer_mode") and not w.chk_developer_mode.isChecked()
assert "已关闭" in w.lbl_devlog_status.text(), w.lbl_devlog_status.text()
assert w.btn_export_devlog.isEnabled() and w.btn_clear_devlog.isEnabled()  # 有历史记录可导出/清空
# 开启需确认：取消则不写配置、复选框回弹
w._on_toggle_developer_mode(QtCore.Qt.Checked)
assert mod.read_ini_value(mod.rstype_conf_path(), "DeveloperMode", "False") == "False"
assert not w.chk_developer_mode.isChecked()
# 确认后开启：写配置 + 重载 + 状态文字
mod.ConfirmDialog.ask = staticmethod(lambda *a, **k: True)
w._on_toggle_developer_mode(QtCore.Qt.Checked)
assert mod.read_ini_value(mod.rstype_conf_path(), "DeveloperMode", "False") == "True"
assert "rstype" in calls, calls
assert "已记录 2 条" in w.lbl_devlog_status.text(), w.lbl_devlog_status.text()
# 导出：合并 .1 与当前文件，权限 0600
out = ui / "export.jsonl"
mod.FilePickerDialog.get_save_file_name = staticmethod(lambda *a, **k: (str(out), ""))
w._on_export_devlog()
assert out.exists() and stat.S_IMODE(out.stat().st_mode) == 0o600
txt = out.read_text(encoding="utf-8")
assert '{"marker":"old"}' in txt and '{"marker":"main"}' in txt and txt.index("old") < txt.index("main"), txt
# 清空：删除当前与 .1，状态刷新、按钮置灰
w._on_clear_devlog()
assert not mod.devlog_path().exists() and not mod.devlog_rotated_path().exists()
assert "尚无记录" in w.lbl_devlog_status.text(), w.lbl_devlog_status.text()
assert not w.btn_export_devlog.isEnabled() and not w.btn_clear_devlog.isEnabled()
# 关闭不要求确认
w._on_toggle_developer_mode(QtCore.Qt.Unchecked)
assert mod.read_ini_value(mod.rstype_conf_path(), "DeveloperMode", "True") == "False"
print("ui-check ok")
PY
ui_rc=$?
if [ $ui_rc -eq 0 ]; then
    ok "设置页开发者模式：默认关/开启确认/状态/导出 0600/清空"
else
    bad "设置页开发者模式校验失败（见 $TMP/ui-test.log）"
    tail -12 "$TMP/ui-test.log"
fi

echo "== v03 devlog 测试结果: $([ $fail -eq 0 ] && echo PASS || echo FAIL) =="
[ $fail -eq 0 ] || exit 1
