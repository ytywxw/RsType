#!/usr/bin/env bash
# WP-09 扩展测试：设置窗口入口 + R-45a 统计 UI + R-79 D-Bus 别名收尾。
# 覆盖：统计内核汇总/连续天数/保留期/清空与封闭字段（core/stats）、配置键默认值与夹取、
#       rstype-config stats summary/clear CLI 隔离验证（无内容字段可审计）、
#       doctor 增查 schemes/glyph/统计目录（损坏统计文件告警）、
#       org.rstype.Input SetMode zh/en/toggle 别名与适配层联动（busctl 实测）、
#       设置窗口统计页/开关/保留期/清空/数据许可（Qt offscreen + 隔离目录）。
# 用法: scripts/v02-stats-ui-inputd-test.sh（退出码 0 表示通过）
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
pass=0
fail=0

run_group() {
    # $1=说明 $2=包名 $3=测试过滤词（空则跑全部）
    local label="$1" pkg="$2" filter="$3"
    local args=(test --release -p "$pkg")
    [ -n "$filter" ] && args+=("$filter")
    if cargo "${args[@]}" -- --nocapture > /tmp/rstype-v02s-$$-$pass.log 2>&1; then
        local n
        n=$(grep -o 'test result: ok\. [0-9]* passed' /tmp/rstype-v02s-$$-$pass.log | grep -o '[0-9]*' | awk '{s+=$1} END{print s+0}')
        if [ "${n:-0}" -gt 0 ]; then
            echo "OK: $label（${n} 个用例）"
            pass=$((pass + 1))
        else
            echo "FAIL: $label（过滤后 0 个用例）"
            tail -10 /tmp/rstype-v02s-$$-$pass.log
            fail=$((fail + 1))
        fi
    else
        echo "FAIL: $label"
        tail -20 /tmp/rstype-v02s-$$-$pass.log
        fail=$((fail + 1))
    fi
    rm -f /tmp/rstype-v02s-$$-$pass.log
}

run_group "R-45a 统计内核存储/汇总/连续天数/清空（rstype-stats）" rstype-stats ""
run_group "R-45a 统计核心计数/封闭字段（core）" rstype-core "stats"
run_group "R-79 SetMode 别名/toggle 与适配层联动（rstype-inputd）" rstype-inputd ""
run_group "R-45a 统计配置键默认值与夹取（config）" rstype-config "stats_options"

CONFIG_BIN="$ROOT/target/release/rstype-config"
INPUTD_BIN="$ROOT/target/release/rstype-inputd"
if [ ! -x "$CONFIG_BIN" ] || [ ! -x "$INPUTD_BIN" ]; then
    cargo build --release -p rstype-config -p rstype-inputd >/dev/null 2>&1 || true
fi
TMP="$(mktemp -d /tmp/rstype-wp09-XXXXXX)"
BUS_DIR="$ROOT/.cache/v02-inputd-$$"
rm -rf "$BUS_DIR"
mkdir -p "$BUS_DIR"
DBUS_PID=""
INPUTD_PID=""
cleanup() {
    [ -n "$INPUTD_PID" ] && kill "$INPUTD_PID" 2>/dev/null || true
    [ -n "$DBUS_PID" ] && kill "$DBUS_PID" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$TMP" "$BUS_DIR"
}
trap cleanup EXIT

cli_fail=0
if [ ! -x "$CONFIG_BIN" ] || [ ! -x "$INPUTD_BIN" ]; then
    echo "FAIL: 缺少 rstype-config / rstype-inputd 构建产物"
    cli_fail=1
else
    # 1) CLI 统计摘要/JSON/清空 + 字段审计（隔离 XDG 目录）
    mkdir -p "$TMP/cfg/rstype" "$TMP/data/rstype/stats"
    printf 'StatsEnabled=True\nStatsRetentionDays=30\n' > "$TMP/cfg/rstype/rstype.conf"
    /usr/bin/python3 - "$TMP/data/rstype/stats" <<'PY'
import datetime, json, pathlib, sys
d = pathlib.Path(sys.argv[1])
today = datetime.date.today()
yesterday = today - datetime.timedelta(days=1)
def dump(date, keys, chars, secs):
    obj = {"version": 1, "date": date, "total_keys": keys, "committed_chars": chars,
           "active_seconds": secs, "keys": {"a": keys}}
    (d / f"{date}.json").write_text(json.dumps(obj, ensure_ascii=False) + "\n", encoding="utf-8")
    assert set(obj.keys()) == {"version", "date", "total_keys", "committed_chars", "active_seconds", "keys"}
dump(today.isoformat(), 12, 5, 60)
dump(yesterday.isoformat(), 20, 10, 120)
(d / "notes.txt").write_text("keep\n", encoding="utf-8")
PY
    ENV_STATS=(env XDG_CONFIG_HOME="$TMP/cfg" XDG_DATA_HOME="$TMP/data")
    if ! "${ENV_STATS[@]}" "$CONFIG_BIN" stats summary --json > "$TMP/summary.json" 2>"$TMP/err.txt"; then
        echo "FAIL: stats summary --json 失败"; cat "$TMP/err.txt"; cli_fail=1
    fi
    if ! /usr/bin/python3 - "$TMP/summary.json" <<'PY'
import json, sys
s = json.load(open(sys.argv[1], encoding="utf-8"))
assert s["today"]["total_keys"] == 12, s
assert s["today"]["committed_chars"] == 5, s
assert s["today"]["active_seconds"] == 60, s
assert s["today_cpm"] == 5, s
assert s["tracked_days"] == 2, s
assert s["total_keys"] == 32 and s["committed_chars"] == 15 and s["active_seconds"] == 180, s
assert s["streak_days"] == 2, s
assert len(s["recent"]) == 2, s
allowed = {"version", "date", "total_keys", "committed_chars", "active_seconds", "keys"}
assert set(s["today"].keys()) == allowed, s["today"]
assert set(s.keys()) == {"today", "today_cpm", "tracked_days", "total_keys", "committed_chars",
                         "active_seconds", "streak_days", "recent"}, s
for bad in ("text", "content", "candidate", "app", "sequence"):
    assert bad not in json.dumps(s), bad
PY
    then
        echo "FAIL: stats summary --json 内容/字段审计失败"; cat "$TMP/summary.json"; cli_fail=1
    fi
    out="$("${ENV_STATS[@]}" "$CONFIG_BIN" stats summary 2>&1)"
    echo "$out" | grep -q "打字统计: 已开启（保留 30 天" && echo "$out" | grep -q "今日 (" \
        && echo "$out" | grep -q "按键 12，上屏 5 字，活跃 60 秒，速度 5 字/分" \
        && echo "$out" | grep -q "连续使用: 2 天；记录天数: 2 天" \
        || { echo "FAIL: stats summary 文本输出异常"; echo "$out"; cli_fail=1; }
    out="$("${ENV_STATS[@]}" "$CONFIG_BIN" stats clear 2>&1)"
    echo "$out" | grep -q "已清空 2 天统计记录" || { echo "FAIL: stats clear 输出异常"; echo "$out"; cli_fail=1; }
    if ls "$TMP/data/rstype/stats"/*.json >/dev/null 2>&1; then
        echo "FAIL: stats clear 后仍有统计文件"; cli_fail=1
    fi
    [ -f "$TMP/data/rstype/stats/notes.txt" ] || { echo "FAIL: stats clear 误删无关文件"; cli_fail=1; }

    # 2) doctor 增查：输入方案数据 / u 模式字库 / 简繁映射 / 打字统计目录；损坏统计文件告警
    out="$("$CONFIG_BIN" doctor 2>&1)"
    rc=$?
    if [ $rc -ne 0 ]; then
        echo "FAIL: doctor 应通过（0 问题），实际 rc=$rc"; echo "$out" | grep -E "^\[x\]|^\[!\]" | head -5; cli_fail=1
    fi
    for pat in "输入方案数据:" "u 模式字库:" "简繁映射表:" "打字统计:" "自检完成：0 个问题"; do
        echo "$out" | grep -qF "$pat" || { echo "FAIL: doctor 缺少检查项: $pat"; cli_fail=1; }
    done
    echo "$out" | grep -q "输入方案数据: 9 套均可用" || { echo "FAIL: doctor 未检出 9 套方案均可用"; cli_fail=1; }
    mkdir -p "$TMP/badstats"
    printf '{not-json' > "$TMP/badstats/2026-12-20.json"
    out="$(RSTYPE_STATS_DIR="$TMP/badstats" "$CONFIG_BIN" doctor 2>&1)"
    rc=$?
    if [ $rc -eq 0 ] || ! echo "$out" | grep -q "打字统计:.*无法解析" ; then
        echo "FAIL: doctor 未对损坏统计文件告警（rc=$rc）"; echo "$out" | grep "打字统计" | head -3; cli_fail=1
    fi
    rm -rf "$TMP/badstats"
fi
if [ "$cli_fail" = 0 ]; then
    echo "OK: R-45a 统计 CLI/审计与 doctor 新增检查"
    pass=$((pass + 1))
else
    echo "FAIL: R-45a 统计 CLI/审计与 doctor 新增检查"
    fail=$((fail + 1))
fi

# 3) org.rstype.Input SetMode zh/en/toggle 别名与适配层联动（私有会话总线 + busctl）
dbus_fail=0
if [ ! -x "$INPUTD_BIN" ]; then
    echo "FAIL: 缺少 rstype-inputd 构建产物"
    dbus_fail=1
else
    cat > "$BUS_DIR/bus.conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=$BUS_DIR/bus.sock</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
    INFO="$(dbus-daemon --config-file="$BUS_DIR/bus.conf" --fork --print-address=1 --print-pid=1)" || {
        echo "FAIL: dbus-daemon 启动失败"; dbus_fail=1
    }
    if [ "$dbus_fail" = 0 ]; then
        ADDR="$(echo "$INFO" | head -1)"
        DBUS_PID="$(echo "$INFO" | tail -1)"
        DBUS_SESSION_BUS_ADDRESS="$ADDR" RSTYPE_INPUTD_SOCK="$BUS_DIR/inputd.sock" \
            XDG_CACHE_HOME="$BUS_DIR/cache" "$INPUTD_BIN" serve >"$BUS_DIR/inputd.log" 2>&1 &
        INPUTD_PID=$!
        ready=0
        for _ in $(seq 1 50); do
            if busctl --address="$ADDR" call org.rstype.Input /org/rstype/Input org.rstype.Input Version >/dev/null 2>&1; then
                ready=1
                break
            fi
            sleep 0.1
        done
        if [ "$ready" != 1 ]; then
            echo "FAIL: org.rstype.Input 未在私有总线就绪"; tail -5 "$BUS_DIR/inputd.log"; dbus_fail=1
        else
            if ! /usr/bin/python3 - "$ADDR" "$BUS_DIR/inputd.sock" <<'PY'
import os, socket, subprocess, sys, time
addr, sock_path = sys.argv[1], sys.argv[2]

def call(member, *args):
    cmd = ["busctl", f"--address={addr}", "call", "org.rstype.Input",
           "/org/rstype/Input", "org.rstype.Input", member, *args]
    return subprocess.run(cmd, capture_output=True, text=True, timeout=5)

def mode():
    p = call("Mode")
    assert p.returncode == 0, p.stderr
    return p.stdout.strip()

def read_line(sock, timeout=2.0):
    sock.settimeout(timeout)
    data = b""
    while not data.endswith(b"\n"):
        chunk = sock.recv(64)
        if not chunk:
            break
        data += chunk
    return data.decode("utf-8", "replace").strip()

# 连接适配层 socket 并 HELLO 上报当前中文
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(sock_path)
s.sendall(b"HELLO\t9001\tcn\n")
assert read_line(s) == "OK\tcn"
# 等主线程登记 client（Status 中 clients=1）
for _ in range(40):
    if "clients=1" in call("Status").stdout:
        break
    time.sleep(0.05)
assert mode() == 's "chinese"', mode()

def set_mode(arg, expect_wire, expect_display):
    p = call("SetMode", "s", arg)
    assert p.returncode == 0, p.stderr
    assert p.stdout.strip() == "b true", (arg, p.stdout, p.stderr)
    line = read_line(s)
    assert line == f"SET_MODE\t{expect_wire}", (arg, line)
    assert mode() == f's "{expect_display}"', (arg, mode())

# zh 别名 → cn；en 别名 → en；toggle 在中英文间切换
set_mode("zh", "cn", "chinese")
set_mode("en", "en", "english")
set_mode("toggle", "cn", "chinese")
set_mode("toggle", "en", "english")
set_mode("中文", "cn", "chinese")
# 非法模式：报错且模式不变
p = call("SetMode", "s", "klingon")
assert p.returncode != 0 and mode() == 's "chinese"', (p.returncode, mode())
p = call("SetMode")
assert p.returncode != 0
# 不提供读取输入内容的方法
for bogus in ("ReadText", "GetInput", "Content"):
    assert call(bogus).returncode != 0
# 适配层上报切到英文后，toggle 依据最新模式切回中文
s.sendall(b"MODE\ten\n")
for _ in range(40):
    if mode() == 's "english"':
        break
    time.sleep(0.05)
assert mode() == 's "english"', mode()
set_mode("toggle", "cn", "chinese")
st = call("Status")
assert st.returncode == 0 and "clients=1" in st.stdout and "mode=chinese" in st.stdout, st.stdout
s.close()
PY
            then
                echo "FAIL: busctl SetMode 别名/toggle 联动验证失败"; dbus_fail=1
            fi
        fi
    fi
fi
if [ "$dbus_fail" = 0 ]; then
    echo "OK: R-79 org.rstype.Input SetMode zh/en/toggle 别名与模式联动（busctl）"
    pass=$((pass + 1))
else
    echo "FAIL: R-79 org.rstype.Input SetMode zh/en/toggle 别名与模式联动（busctl）"
    fail=$((fail + 1))
fi

# 4) 设置窗口：统计页/开关/保留期/清空/数据许可（Qt offscreen，隔离配置与统计目录）
SETTINGS_PY="/usr/bin/python3"
[ -x "$SETTINGS_PY" ] || SETTINGS_PY="python3"
if "$SETTINGS_PY" -m py_compile "$ROOT/settings/rstype-settings.py" >/dev/null 2>&1; then
    mkdir -p "$TMP/ui/cfg" "$TMP/ui/data/rstype/stats" "$TMP/ui/glyph" "$TMP/ui/trad"
    "$SETTINGS_PY" - "$ROOT/settings/rstype-settings.py" "$TMP/ui" <<'PY'
import datetime, json, pathlib, sys
ui = pathlib.Path(sys.argv[2])
stats = ui / "data" / "rstype" / "stats"
today = datetime.date.today()
yesterday = today - datetime.timedelta(days=1)
stats.mkdir(parents=True, exist_ok=True)
for date, keys, chars, secs, kmap in [
    (today.isoformat(), 30, 12, 120, {"a": 28, "space": 2}),
    (yesterday.isoformat(), 10, 4, 60, {"a": 8, "enter": 2}),
]:
    (stats / f"{date}.json").write_text(json.dumps({
        "version": 1, "date": date, "total_keys": keys, "committed_chars": chars,
        "active_seconds": secs, "keys": kmap,
    }) + "\n", encoding="utf-8")
(stats / "bad.json").write_text("not json", encoding="utf-8")
# 有效数据头（仅用于置灰判断）：RSGL v1 / RSTRAD01 v1
(ui / "glyph" / "glyph.bin").write_bytes(b"RSGL" + (1).to_bytes(4, "little") + b"\x00" * 16)
(ui / "trad" / "trad.bin").write_bytes(b"RSTRAD01" + (1).to_bytes(4, "little") + b"\x00" * 16)
(ui / "cfg" / "rstype").mkdir(parents=True, exist_ok=True)
(ui / "cfg" / "rstype" / "rstype.conf").write_text(
    "StatsEnabled=False\nStatsRetentionDays=90\nTraditionalOutput=False\nUmodeEnabled=True\n",
    encoding="utf-8")
clip_img_dir = ui / "data" / "rstype" / "clipboard-images"
clip_img_dir.mkdir(parents=True, exist_ok=True)
clip_img = clip_img_dir / "demo.png"
clip_img.write_bytes(b"\x89PNG")
(ui / "data" / "rstype" / "clipboard.tsv").write_text(
    "# RsType clipboard history\n"
    "u\t1700000000\t第一行\\n第二行\n"
    "p\t1700000001\t置顶内容\n"
    f"i\t1700000002\t{clip_img}\n", encoding="utf-8")
PY
    if QT_QPA_PLATFORM=offscreen XDG_CONFIG_HOME="$TMP/ui/cfg" XDG_DATA_HOME="$TMP/ui/data" \
        RSTYPE_STATS_DIR="$TMP/ui/data/rstype/stats" RSTYPE_SCHEMES="$ROOT/data/schemes" \
        RSTYPE_CLIPBOARDD_SOCK="$TMP/ui/no-clipboardd.sock" \
        RSTYPE_SKIP_AUTO_UPDATE=1 \
        "$SETTINGS_PY" - "$ROOT/settings/rstype-settings.py" "$TMP/ui" <<'PY' >"$TMP/ui-test.log" 2>&1
import importlib.util, os, pathlib, sys
path, ui = sys.argv[1], pathlib.Path(sys.argv[2])
try:
    from PyQt5 import QtCore, QtWidgets
except Exception:
    sys.exit(3)
spec = importlib.util.spec_from_file_location("rstype_settings", path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
# 只读助手口径
s = mod.stats_summary()
assert s["today"]["total_keys"] == 30 and s["today"]["committed_chars"] == 12, s
assert s["today_cpm"] == 6, s
assert s["tracked_days"] == 2 and s["streak_days"] == 2, s
assert len(mod.load_stats_days()) == 2  # 损坏/非日期文件被忽略
# 按键热力图只读汇总（只含键标签计数，按范围过滤日期）
assert mod.stats_key_counts(scope="today") == {"a": 28, "space": 2}, mod.stats_key_counts(scope="today")
assert mod.stats_key_counts(scope="7") == {"a": 36, "enter": 2, "space": 2}, mod.stats_key_counts(scope="7")
assert mod.stats_key_counts(scope="30") == {"a": 36, "enter": 2, "space": 2}
assert mod.stats_key_counts(scope="all") == {"a": 36, "enter": 2, "space": 2}
# 左右修饰键不区分：旧统计文件中的 shift / shift_l / shift_r 展示时统一合并到 shift
_today = __import__("datetime").date.today().isoformat()
assert mod.stats_key_counts([{"date": _today, "keys": {"shift": 3, "shift_l": 1, "shift_r": 2, "a": 2}}], scope="today") == {"shift": 6, "a": 2}
# 旧统计文件中的 Shift 组合符号（"'!()+:?_{}~）展示时归并到物理底键
assert mod.stats_key_counts([{"date": _today, "keys": {'"': 2, ":": 3, "?": 1, "(": 1, "+": 1, "a": 1}}], scope="today") == {"'": 2, ";": 3, "/": 1, "9": 1, "=": 1, "a": 1}
assert [k[1] for row in mod.HEATMAP_ROWS for k in row if k[0] == "Shift"] == ["shift", "shift"]
assert any(k[0] == "Caps" and k[1] == "capslock" for row in mod.HEATMAP_ROWS for k in row)
for _lbl, _key in (("Ctrl", "ctrl"), ("Win", "win"), ("Alt", "alt"), ("Menu", "menu")):
    assert sum(1 for row in mod.HEATMAP_ROWS for k in row if k[0] == _lbl and k[1] == _key) >= 1, _lbl
# 默认值与导航入口
assert mod.DEFAULT_RSTYPE["StatsEnabled"] == "False"
assert mod.DEFAULT_RSTYPE["StatsRetentionDays"] == "90"
assert mod.DEFAULT_RSTYPE["TraditionalOutput"] == "False"
assert mod.DEFAULT_RSTYPE["UmodeEnabled"] == "True"
assert any(k == "stats" for k, _ in mod.NAV_ITEMS)
# 数据可用性（缺失/损坏判否，有效头判是）
os.environ["RSTYPE_GLYPH"] = str(ui / "glyph" / "glyph.bin")
os.environ["RSTYPE_TRAD"] = str(ui / "trad" / "trad.bin")
assert mod.glyph_available() is True and mod.trad_available() is True
os.environ["RSTYPE_GLYPH"] = str(ui / "missing-glyph.bin")
os.environ["RSTYPE_TRAD"] = str(ui / "missing-trad.bin")
assert mod.glyph_available() is False and mod.trad_available() is False
# 置灰依赖默认数据路径，这里指向有效副本
os.environ["RSTYPE_GLYPH"] = str(ui / "glyph" / "glyph.bin")
os.environ["RSTYPE_TRAD"] = str(ui / "trad" / "trad.bin")

app = QtWidgets.QApplication([])
reload_calls = []
mod.reload_addon = lambda *a, **k: (reload_calls.append(a[0] if a else "rstype"), True)[1]
mod.ConfirmDialog.ask = staticmethod(lambda *a, **k: True)
w = mod.SettingsWindow()
# 输入页重设计：四个子页签（基础 / 输入方式 / 辅助功能 / 词库），输入法环境移到高级页
assert w.input_stack.count() == 4, w.input_stack.count()
assert w.seg_input_tab.current() == 0
assert not hasattr(w, "btn_env_system") and not hasattr(w, "btn_env_rstype")
assert [k for k, _ in mod.NAV_ITEMS][4] == "stats"
assert hasattr(w, "heatmap") and hasattr(w, "lbl_heatmap_summary")
# 统计范围默认选中「今日」
assert w.seg_heatmap_scope.current() == 0, w.seg_heatmap_scope.current()
assert w.heatmap.counts() == {"a": 28, "space": 2}, w.heatmap.counts()
assert "今日共 30 次按键" in w.lbl_heatmap_summary.text(), w.lbl_heatmap_summary.text()
# 未单列按键（功能键/导航键/小键盘等）归入「其他」，热力图应有该格并可显示计数
assert any(k[1] == "other" for row in mod.HEATMAP_ROWS for k in row), "热力图缺少「其他」格"
assert "其他" in w.lbl_heatmap_summary.text(), w.lbl_heatmap_summary.text()
w.heatmap.resize(600, 190)
img = w.heatmap.grab()
assert not img.isNull() and img.width() > 100 and img.height() >= 150
w._on_heatmap_scope(1)
assert w.heatmap.counts() == {"a": 36, "space": 2, "enter": 2}, w.heatmap.counts()
assert "最常用" in w.lbl_heatmap_summary.text() and "A 36 次" in w.lbl_heatmap_summary.text()
assert w.stats_values["keys"].text() == "30", w.stats_values["keys"].text()
assert w.stats_values["chars"].text() == "12"
assert w.stats_values["streak"].text() == "2"
assert w.stats_values["days"].text() == "2"
assert "按键 30" in w.lbl_stats_recent.text()
assert "TraditionalOutput" in w.feature_checks and "UmodeEnabled" in w.feature_checks
assert w.feature_checks["UmodeEnabled"].isEnabled() and w.feature_checks["TraditionalOutput"].isEnabled()
# 输入增强卡片逐项说明可读（文案不再只有开关名）
titles = [lbl.text() for lbl in w.findChildren(QtWidgets.QLabel)]
assert any("输入简体拼音，候选与上屏统一显示为繁体" in t for t in titles)
assert any("编辑区拼音按音节分隔显示" in t for t in titles)
assert any("组合中用 ← / → 在未完成拼音内移动光标" in t for t in titles)
assert any("候选足够时" in t and "上屏第 2 候选" in t for t in titles)
# 输入方案分类选择：全拼 / 双拼 / 五笔分开；双拼下拉 7 项、五笔下拉 2 项（五笔86 / 五笔98）
assert not hasattr(w, "combo_scheme") and not hasattr(w, "seg_shift")
cb = w.combo_shuangpin
wb = w.combo_wubi
assert type(cb).__name__ == "SelectBox" and type(wb).__name__ == "SelectBox"
assert cb.count() == 7 and cb.itemData(0) == "natural" and cb.itemData(6) == "jiajia"
assert wb.count() == 2 and wb.itemData(0) == "wubi86" and wb.itemData(1) == "wubi98"
assert not cb.isEnabled() and not wb.isEnabled() and w.seg_scheme_kind.current() == 0
assert not cb.grab().isNull() and not wb.grab().isNull()
orig_status = mod.scheme_status
mod.scheme_status = lambda sid: (sid == "full", "测试缺失")
w._refresh_scheme_combo()
assert w.seg_scheme_kind._buttons[0].isEnabled()
assert not w.seg_scheme_kind._buttons[1].isEnabled() and not w.seg_scheme_kind._buttons[2].isEnabled()
assert not cb.itemEnabled(0) and "数据不可用" in cb.itemText(0) and "测试缺失" in cb.itemTooltip(0)
assert not wb.itemEnabled(0) and "数据不可用" in wb.itemText(0) and "测试缺失" in wb.itemTooltip(0)
w._on_scheme_kind_changed(1)
assert mod.load_settings().get("Scheme", "full") == "full", "无可用双拼方案不应写配置"
w._on_scheme_kind_changed(2)
assert mod.load_settings().get("Scheme", "full") == "full", "无可用五笔方案不应写配置"
mod.scheme_status = orig_status
w._refresh_scheme_combo()
assert all(cb.itemEnabled(i) for i in range(cb.count()))
assert all(wb.itemEnabled(i) for i in range(wb.count()))
assert w.seg_scheme_kind._buttons[1].isEnabled() and w.seg_scheme_kind._buttons[2].isEnabled()
w._on_scheme_kind_changed(1)
assert w.seg_scheme_kind.current() == 1 and cb.isEnabled() and not wb.isEnabled()
assert w.cfg.get("Scheme") == "natural" and mod.load_settings().get("Scheme") == "natural"
cb._open_popup()
popup = cb._popup
assert popup is not None and not popup.grab().isNull()
cb._on_picked(1)
assert cb.currentIndex() == 1 and mod.load_settings().get("Scheme") == "flypy"
w._on_scheme_kind_changed(0)
assert w.seg_scheme_kind.current() == 0 and not cb.isEnabled() and not wb.isEnabled()
assert mod.load_settings().get("Scheme") == "full"
w._on_scheme_kind_changed(2)
assert w.seg_scheme_kind.current() == 2 and not cb.isEnabled() and wb.isEnabled()
assert mod.load_settings().get("Scheme") == "wubi86"
wb._open_popup()
popup = wb._popup
assert popup is not None and not popup.grab().isNull()
wb._on_picked(1)
assert wb.currentIndex() == 1 and w.cfg.get("Scheme") == "wubi98"
assert mod.load_settings().get("Scheme") == "wubi98"
w._on_scheme_kind_changed(1)
assert w.seg_scheme_kind.current() == 1 and cb.isEnabled() and not wb.isEnabled()
assert mod.load_settings().get("Scheme") in ("natural", "flypy", "jiajia")
# 当前配置的方案数据缺失时回退显示全拼并提示（不写配置）
mod.scheme_status = lambda sid: (sid == "full", "测试缺失")
w.cfg["Scheme"] = "wubi98"
w._refresh_scheme_combo()
assert w.seg_scheme_kind.current() == 0 and not cb.isEnabled() and not wb.isEnabled()
assert "不可用" in w.lbl_scheme_note.text() and "已按全拼显示" in w.lbl_scheme_note.text()
mod.scheme_status = orig_status
w.cfg = mod.load_settings()
w._on_scheme_kind_changed(0)
assert mod.load_settings().get("Scheme") == "full", "恢复全拼写回配置"
# 快捷键页：功能开关/修改入口（u 模式 / v 工具栏 / 计算器 / 繁体 / 分号选词 / 光标 / 联想 / 状态栏）
assert len(w._shortcut_rows) >= 20 and len(w._shortcut_cards) == 6
for key in ("UmodeEnabled", "Toolbar", "Calculator", "TraditionalOutput", "SemicolonSelect",
            "CursorMoveMode", "Associate", "ShowStatusBar", "ClipboardHistory"):
    assert key in w.feature_checks, key
assert hasattr(w, "combo_shift") and w.combo_shift.count() == 2
w._on_shift_toggle(1)
assert mod.load_settings().get("ShiftToggle") == "Off"
w._on_shift_toggle(0)
assert mod.load_settings().get("ShiftToggle") == "Both"
w.edit_shortcut_search.setText("u 模式")
QtWidgets.QApplication.processEvents()
assert any(not row.isHidden() for row, _c, _h in w._shortcut_rows)
w.edit_shortcut_search.setText("没有这个快捷键xyz")
assert all(row.isHidden() for row, _c, _h in w._shortcut_rows) and not w.shortcut_empty.isHidden()
w.edit_shortcut_search.setText("")
# 常用语和剪贴板合并页：导航标签精简为「常用语」；页内 tab 切换；剪贴板服务不可达时回退本地只读列表
assert [label for k, label in mod.NAV_ITEMS if k == "phrases"] == ["常用语"]
w._switch_page(3)
assert w.snippet_stack.count() == 2 and w.seg_snippet_tab.current() == 0
w._on_snippet_tab(1)
assert w.snippet_stack.currentIndex() == 1 and w.seg_snippet_tab.current() == 1
assert w.lbl_clip_count.text() == "共 3 条", w.lbl_clip_count.text()
assert "剪贴板服务未运行" in w.lbl_clip_note.text() and not w.lbl_clip_note.isHidden()
assert len(w._clip_entries) == 3 and w._clip_entries[0]["pinned"]
assert "置顶内容" in w._clip_entries[0]["text"]
# 剪贴板历史不显示日期；图片左侧已有「图片」标签，右侧只显示文件名（不再重复「图片 · 」）
assert not hasattr(w, "clip_scroll"), "列表改为外层页面滚动，不再嵌套滚动区"
assert w.phrase_layout.parentWidget() is w.phrase_host and w.clip_layout.parentWidget() is w.clip_host
clip_rows = [w.clip_layout.itemAt(i).widget() for i in range(w.clip_layout.count())]
clip_rows = [r for r in clip_rows if r is not None]
assert len(clip_rows) == 3, len(clip_rows)
clip_labels = [lbl.text() for r in clip_rows for lbl in r.findChildren(QtWidgets.QLabel)]
assert not any(len(t) >= 16 and t[4:5] == "-" and t[7:8] == "-" for t in clip_labels), clip_labels
assert not any(t.startswith("图片 ·") or t.startswith("图片·") for t in clip_labels), clip_labels
assert not any("已置顶" in t for t in clip_labels), "置顶不再另起一行显示文案"
assert "demo.png" in clip_labels, clip_labels
# 常用语与剪贴板列表项禁用默认右键菜单
assert all(r.contextMenuPolicy() == QtCore.Qt.NoContextMenu for r in clip_rows)
assert all(lbl.contextMenuPolicy() == QtCore.Qt.NoContextMenu
           for r in clip_rows for lbl in r.findChildren(QtWidgets.QLabel))
# 行内操作按钮仅保留图标；鼠标悬浮才显示，已置顶图钉常显且为强调态
def row_buttons(row):
    return [b for b in row.findChildren(QtWidgets.QPushButton)
            if b.objectName() in ("rowIconBtn", "rowIconDanger")]
first_btns = row_buttons(clip_rows[0])
assert len(first_btns) == 2, first_btns
pin_first = next(b for b in first_btns if b.isCheckable())
del_first = next(b for b in first_btns if not b.isCheckable())
assert pin_first.isChecked() and not pin_first.isHidden()
assert pin_first.accessibleName() == "取消置顶" and del_first.accessibleName() == "删除剪贴板条目"
assert not pin_first.isEnabled() and not del_first.isEnabled() and "只读" in del_first.toolTip()
assert pin_first.text() == "" and del_first.text() == "", "行内按钮只保留图标"
erow = w._clip_row(0, {"text": "可编辑文本", "pinned": False, "ts": 0, "is_image": False}, True)
erow_btns = row_buttons(erow)
epin = next(b for b in erow_btns if b.isCheckable())
edel = next(b for b in erow_btns if not b.isCheckable())
assert epin.isEnabled() and edel.isEnabled()
assert epin.toolTip() == "置顶" and edel.toolTip() == "删除剪贴板条目"
clip_rows[0].set_hovered(True)
assert not del_first.isHidden()
clip_rows[0].set_hovered(False)
assert del_first.isHidden() and not pin_first.isHidden()
second_btns = row_buttons(clip_rows[1])
assert len(second_btns) == 2
assert all(b.isHidden() for b in second_btns), "未置顶行未悬浮时不显示按钮"
clip_rows[1].set_hovered(True)
assert all(not b.isHidden() for b in second_btns)
clip_rows[1].set_hovered(False)
assert all(b.isHidden() for b in second_btns)
prow = w._phrase_row(0, "sfz", "身份证号码", 1)
assert prow.contextMenuPolicy() == QtCore.Qt.NoContextMenu
assert all(lbl.contextMenuPolicy() == QtCore.Qt.NoContextMenu for lbl in prow.findChildren(QtWidgets.QLabel))
prow_btns = row_buttons(prow)
assert len(prow_btns) == 1 and prow_btns[0].isHidden()
assert prow_btns[0].text() == "" and prow_btns[0].accessibleName() == "删除常用语"
prow.set_hovered(True)
assert not prow_btns[0].isHidden()
prow.set_hovered(False)
assert prow_btns[0].isHidden()
w._on_toggle_clip_pin(0)
assert "剪贴板服务未运行" in w.status_label.text()
w._on_snippet_tab(0)
assert w.snippet_stack.currentIndex() == 0
# 自绘文件选择弹窗
fpdir = ui / "fp"
fpdir.mkdir(parents=True, exist_ok=True)
(fpdir / "demo.json").write_text("{}", encoding="utf-8")
(fpdir / "sub").mkdir(exist_ok=True)
fp = mod.FilePickerDialog(None, "导入 RsType 配置", "open", str(fpdir))
fp._confirm()
assert fp.lbl_error.text() != ""
fp._filename.setText("demo.json")
fp._confirm()
assert fp.selected_path == str(fpdir / "demo.json")
fps = mod.FilePickerDialog(None, "导出 RsType 配置", "save", str(fpdir / "new.json"))
fps._confirm()
assert fps.selected_path == str(fpdir / "new.json")
assert not fp.grab().isNull()
assert sorted(w.about_rows.keys()) == ["config", "glyph", "lexicon", "phrases", "schemes", "stats", "trad", "user"]
# 开关：写 StatsEnabled 并即时生效（reload_addon 已打桩）
w._on_toggle_flag("StatsEnabled", QtCore.Qt.Checked)
cfg = mod.load_settings()
assert cfg["StatsEnabled"] == "True", cfg
# 刷新按钮：统计开启时先重载 addon 触发运行中统计落盘，再读取并提示
reload_calls.clear()
w._on_refresh_stats()
assert "rstype" in reload_calls, reload_calls
assert w.status_label.text() == "统计已刷新", w.status_label.text()
# 统计页副标题精简（不堆叠长说明）
page_desc = [lbl.text() for lbl in w.findChildren(QtWidgets.QLabel) if lbl.objectName() == "pageDesc"]
assert "仅本机按天计数，不保存输入内容" in page_desc, page_desc
# 保留天数
w._on_stats_retention(30)
assert mod.load_settings()["StatsRetentionDays"] == "30"
assert w.stepper_stats_days.value() == 30
# 清空：先停止并清空内存/文件，再恢复原开关；文件消失且摘要归零
w._on_clear_stats()
assert mod.load_settings()["StatsEnabled"] == "True"
# 只删除按天统计文件（YYYY-MM-DD.json），不误删无关文件
left = [p.name for p in (ui / "data" / "rstype" / "stats").glob("*.json")
        if len(p.stem) == 10 and p.stem[4] == "-" and p.stem[7] == "-"]
assert left == [], left
assert (ui / "data" / "rstype" / "stats" / "bad.json").exists()
assert w.stats_values["keys"].text() == "0"
assert w.lbl_stats_recent.text() == "暂无统计记录"
assert w.heatmap.counts() == {}
assert "暂无按键统计" in w.lbl_heatmap_summary.text()
assert w.chk_stats.isChecked()
# 数据许可/关于文本包含数据来源与许可说明
about_texts = [lbl.text() for lbl in w.findChildren(QtWidgets.QLabel)]
assert any("THIRD_PARTY_NOTICES" in t or "rime-wubi" in t for t in about_texts)
assert any("v8" == t for t in about_texts)
PY
    then
        echo "OK: 设置窗口统计页/开关/保留期/清空/置灰/关于许可校验（offscreen）"
        pass=$((pass + 1))
    else
        rc=$?
        if [ "$rc" = 3 ]; then
            echo "OK: 设置窗口语法检查通过（宿主无 PyQt5，跳过 UI 校验）"
            pass=$((pass + 1))
        else
            echo "FAIL: 设置窗口统计页/开关/清空/置灰校验失败（rc=$rc）"
            tail -25 "$TMP/ui-test.log" | sed 's/^/    /'
            fail=$((fail + 1))
        fi
    fi
else
    echo "FAIL: settings/rstype-settings.py 语法检查失败"
    fail=$((fail + 1))
fi

echo "== $pass 通过, $fail 失败 =="
[ "$fail" = 0 ]
