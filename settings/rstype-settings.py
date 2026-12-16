#!/usr/bin/python3
# -*- coding: utf-8 -*-
"""RsType 设置窗口（PyQt5，简约微信输入法风格）。

- 配置文件：~/.config/fcitx5/conf/rstype.conf（只改动本窗口管理的键，其余行原样保留）
- 常用语：~/.local/share/rstype/phrases.tsv（编码<TAB>文本<TAB>权重）
- 保存后通过 fcitx5 D-Bus 接口 ReloadAddonConfig("rstype"/"classicui") 立即生效

为什么不使用 Slint：Slint 在 X11（winit 后端）下没有 XIM/输入法客户端支持，
常用语里的中文无法用输入法输入；系统自带的 PyQt5 可以通过 fcitx 的 Qt 输入法模块
正常输入中文，且无需额外编译依赖。
"""
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

from PyQt5 import QtCore, QtGui, QtWidgets

__version__ = "0.1.0"

# ---------------------------------------------------------------------------
# 路径
# ---------------------------------------------------------------------------

def _xdg(env, default_rel):
    v = os.environ.get(env)
    base = Path(v) if v else Path.home() / default_rel
    return base


def config_dir():
    return _xdg("XDG_CONFIG_HOME", ".config")


def data_dir():
    return _xdg("XDG_DATA_HOME", ".local/share") / "rstype"


def rstype_conf_path():
    return config_dir() / "fcitx5" / "conf" / "rstype.conf"


def classicui_conf_path():
    return config_dir() / "fcitx5" / "conf" / "classicui.conf"


def phrases_path():
    v = os.environ.get("RSTYPE_PHRASES")
    return Path(v) if v else data_dir() / "phrases.tsv"


def user_model_path():
    return data_dir() / "user.tsv"


def lexicon_candidates():
    out = []
    if os.environ.get("RSTYPE_LEXICON"):
        out.append(Path(os.environ["RSTYPE_LEXICON"]))
    out.append(Path("/usr/share/rstype/lexicon.bin"))
    out.append(data_dir() / "lexicon.bin")
    out.append(Path("/usr/local/share/rstype/lexicon.bin"))
    return out


# ---------------------------------------------------------------------------
# INI 键值读写（尽量保留注释与其他未知键）
# ---------------------------------------------------------------------------

DEFAULT_RSTYPE = {
    "CandidateLayout": "Horizontal",
    "ShiftToggle": "Both",
    "PunctuationStyle": "Fullwidth",
    "ToggleKey": "",
    "ThemeMode": "System",
    "OfflineMode": "True",
    "UpdateUrl": "",
    "TypoCorrection": "True",
    "DateTime": "True",
    "Calculator": "True",
    "Toolbar": "True",
    "Associate": "True",
    "EmojiSuggest": "True",
    "ShowStatusBar": "True",
    "ClipboardHistory": "True",
    "ClipboardRetentionDays": "7",
    "Fuzzy": "True",
    "FuzzyZh": "True",
    "FuzzyCh": "True",
    "FuzzySh": "True",
    "FuzzyNL": "False",
    "FuzzyFH": "False",
    "FuzzyRL": "False",
    "FuzzyAn": "True",
    "FuzzyEn": "True",
    "FuzzyIn": "True",
    "FuzzyIan": "True",
    "FuzzyUan": "True",
    "FuzzyUn": "False",
    "FuzzyAnAi": "False",
    "FuzzyHuangWang": "False",
    "FuzzyUnIong": "False",
    "FuzzyEngOng": "False",
}


def read_ini_value(path, key, default=None):
    try:
        for line in Path(path).read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if not s or s.startswith("#") or s.startswith("["):
                continue
            if "=" not in s:
                continue
            k, v = s.split("=", 1)
            if k.strip() == key:
                return v.strip()
    except OSError:
        pass
    return default


def write_ini_keys(path, updates):
    """更新/追加若干键，保留文件其余内容与顺序；不存在时创建带说明的新文件。"""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError:
        lines = []
    if not lines:
        lines = ["# RsType 配置文件（由 RsType 设置窗口或手动编辑）",
                 "# 开关只认 True / False；改完保存后立即生效。", ""]
    remaining = dict(updates)
    for i, line in enumerate(lines):
        s = line.strip()
        if not s or s.startswith("#") or s.startswith("[") or "=" not in s:
            continue
        k = s.split("=", 1)[0].strip()
        if k in remaining:
            lines[i] = f"{k}={remaining.pop(k)}"
    for k, v in remaining.items():
        lines.append(f"{k}={v}")
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text("\n".join(lines) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def load_settings():
    path = rstype_conf_path()
    data = {}
    for k, d in DEFAULT_RSTYPE.items():
        data[k] = read_ini_value(path, k, d)
    return data


def atomic_write_text(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(text, encoding="utf-8")
    os.replace(tmp, path)


def first_run_marker():
    return data_dir() / "first-run-done"


def is_first_run():
    return not first_run_marker().exists() and not rstype_conf_path().exists()


def mark_first_run_done():
    try:
        marker = first_run_marker()
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.write_text("done\n", encoding="utf-8")
    except OSError:
        pass


def read_text_or_empty(path):
    try:
        return Path(path).read_text(encoding="utf-8")
    except OSError:
        return ""


def export_config_bundle(path, include_learning=True):
    """导出设置 / 常用语 /（可选）用户词频为 JSON 迁移备份。"""
    conf_text = read_text_or_empty(rstype_conf_path())
    if not conf_text.strip():
        conf_text = (
            "# RsType 配置文件（由 RsType 设置窗口或手动编辑）\n"
            "# 开关只认 True / False；改完保存后立即生效。\n\n"
            + "\n".join(f"{k}={v}" for k, v in DEFAULT_RSTYPE.items())
            + "\n"
        )
    bundle = {
        "format": "rstype-backup",
        "version": 1,
        "exported_at": int(time.time()),
        "app": "RsType",
        "app_version": __version__,
        "rstype_conf": conf_text,
        "phrases": read_text_or_empty(phrases_path()),
        "user_model": read_text_or_empty(user_model_path()) if include_learning else "",
    }
    atomic_write_text(path, json.dumps(bundle, ensure_ascii=False, indent=2) + "\n")
    return bundle


def import_config_bundle(path):
    """导入 JSON 备份：覆盖 rstype.conf / 常用语 / 用户词频（若备份中包含），返回摘要信息。"""
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(data, dict) or data.get("format") != "rstype-backup":
        raise ValueError("不是 RsType 配置备份文件")
    if int(data.get("version", 0)) != 1:
        raise ValueError("不支持的备份版本")
    conf = data.get("rstype_conf")
    if not isinstance(conf, str) or not conf.strip():
        raise ValueError("备份中缺少 RsType 配置文件内容")
    phrases = data.get("phrases", "")
    user_model = data.get("user_model", "")
    if not isinstance(phrases, str) or not isinstance(user_model, str):
        raise ValueError("备份文件格式异常")
    # 覆盖前留一份当前配置 .bak
    for src in (rstype_conf_path(), phrases_path(), user_model_path()):
        try:
            if Path(src).exists():
                shutil.copy2(src, Path(str(src) + ".bak"))
        except OSError:
            pass
    atomic_write_text(rstype_conf_path(), conf if conf.endswith("\n") else conf + "\n")
    if phrases:
        atomic_write_text(phrases_path(), phrases if phrases.endswith("\n") else phrases + "\n")
    if user_model:
        atomic_write_text(user_model_path(), user_model if user_model.endswith("\n") else user_model + "\n")
    cfg = load_settings()
    apply_theme_mode(cfg.get("ThemeMode", "System"))
    return {
        "phrases": len([l for l in phrases.splitlines() if l.strip() and not l.startswith("#")]) if phrases else 0,
        "has_user_model": bool(user_model.strip()),
    }


def detect_system_dark():
    """检测桌面当前是否为深色外观：优先 UKUI/GNOME gsettings，其次 xdg-desktop-portal。"""
    probes = [
        (["gsettings", "get", "org.ukui.style", "style-name"], True),
        (["gsettings", "get", "org.gnome.desktop.interface", "color-scheme"], False),
        (["gsettings", "get", "org.gnome.desktop.interface", "gtk-theme"], True),
    ]
    for cmd, light_is_definitive in probes:
        try:
            out = subprocess.run(cmd, capture_output=True, text=True, timeout=1.0)
        except Exception:
            continue
        if out.returncode != 0:
            continue
        val = out.stdout.strip().lower()
        if "prefer-dark" in val or "dark" in val or "night" in val or "暗" in val:
            return True
        if light_is_definitive or "prefer-light" in val or "no-preference" in val:
            return False
    try:
        out = subprocess.run([
            "gdbus", "call", "--session",
            "--dest", "org.freedesktop.portal.Desktop",
            "--object-path", "/org/freedesktop/portal/desktop",
            "--method", "org.freedesktop.portal.Settings.Read",
            "org.freedesktop.appearance", "color-scheme",
        ], capture_output=True, text=True, timeout=1.0)
        if out.returncode == 0:
            return "uint32 1" in out.stdout
    except Exception:
        pass
    return False


def apply_theme_mode(mode):
    """写入配置：跟随系统时交给 classicui 的 UseDarkTheme/DarkTheme 自动响应系统切换。"""
    if mode == "System":
        write_ini_keys(classicui_conf_path(), {
            "Theme": "rstype",
            "DarkTheme": "rstype-dark",
            "UseDarkTheme": "True",
        })
        return detect_system_dark()
    dark = mode == "Dark"
    write_ini_keys(classicui_conf_path(), {
        "Theme": "rstype-dark" if dark else "rstype",
        "DarkTheme": "rstype-dark",
        "UseDarkTheme": "False",
    })
    return dark


# ---------------------------------------------------------------------------
# 常用语文件
# ---------------------------------------------------------------------------

def _unescape(s):
    out = []
    i = 0
    while i < len(s):
        c = s[i]
        if c == "\\" and i + 1 < len(s):
            n = s[i + 1]
            if n == "n":
                out.append("\n")
            elif n == "t":
                out.append("\t")
            elif n == "\\":
                out.append("\\")
            else:
                out.append("\\")
                out.append(n)
            i += 2
        else:
            out.append(c)
            i += 1
    return "".join(out)


def _escape(s):
    return s.replace("\\", "\\\\").replace("\n", "\\n").replace("\t", "\\t")


def load_phrases():
    path = phrases_path()
    out = []
    try:
        text = path.read_text(encoding="utf-8")
    except OSError:
        return out
    for line in text.splitlines():
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 2:
            continue
        code = parts[0].strip()
        text = _unescape(parts[1])
        if not code or not text:
            continue
        try:
            weight = int(parts[2]) if len(parts) > 2 and parts[2].strip() else 100
        except ValueError:
            weight = 100
        out.append((code, text, weight))
    return out


def save_phrases(items):
    path = phrases_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    lines = ["# RsType 常用语/自定义词：编码<TAB>文本[<TAB>权重]"]
    for code, text, weight in items:
        lines.append(f"{code}\t{_escape(text)}\t{int(weight)}")
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text("\n".join(lines) + "\n", encoding="utf-8")
    os.replace(tmp, path)


def count_learned_words():
    try:
        text = user_model_path().read_text(encoding="utf-8")
    except OSError:
        return 0
    n = 0
    for line in text.splitlines():
        if line.strip() and not line.startswith("#"):
            n += 1
    return n


# ---------------------------------------------------------------------------
# 与 fcitx5 通信
# ---------------------------------------------------------------------------

def _run_busctl(args, timeout=1.5):
    try:
        p = subprocess.run(["busctl", "--user"] + args, stdout=subprocess.PIPE,
                           stderr=subprocess.DEVNULL, timeout=timeout, text=True)
        return p.stdout.strip() if p.returncode == 0 else ""
    except Exception:
        return ""


def fcitx_running():
    out = _run_busctl([
        "call", "org.freedesktop.DBus", "/org/freedesktop/DBus",
        "org.freedesktop.DBus", "NameHasOwner", "s", "org.fcitx.Fcitx5",
    ])
    return out.endswith("true")


def reload_addon(name="rstype"):
    if not fcitx_running():
        return False
    out = _run_busctl([
        "call", "org.fcitx.Fcitx5", "/controller",
        "org.fcitx.Fcitx.Controller1", "ReloadAddonConfig", "s", name,
    ])
    return bool(out)


# ---------------------------------------------------------------------------
# 自定义控件
# ---------------------------------------------------------------------------

class Segmented(QtWidgets.QWidget):
    changed = QtCore.pyqtSignal(int)

    def __init__(self, options, current=0, parent=None):
        super().__init__(parent)
        lay = QtWidgets.QHBoxLayout(self)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(6)
        self._group = QtWidgets.QButtonGroup(self)
        self._group.setExclusive(True)
        self._buttons = []
        for i, opt in enumerate(options):
            b = QtWidgets.QPushButton(opt)
            b.setCheckable(True)
            b.setProperty("seg", True)
            b.setCursor(QtCore.Qt.PointingHandCursor)
            b.setFocusPolicy(QtCore.Qt.NoFocus)
            self._group.addButton(b, i)
            lay.addWidget(b)
            self._buttons.append(b)
            b.clicked.connect(lambda _checked, idx=i: self.changed.emit(idx))
        self.set_current(current)

    def set_current(self, idx):
        if 0 <= idx < len(self._buttons):
            self._buttons[idx].setChecked(True)

    def current(self):
        return self._group.checkedId()


class Stepper(QtWidgets.QWidget):
    changed = QtCore.pyqtSignal(int)

    def __init__(self, minimum, maximum, value, parent=None):
        super().__init__(parent)
        self._min = minimum
        self._max = maximum
        self._value = max(minimum, min(maximum, value))
        lay = QtWidgets.QHBoxLayout(self)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(8)
        self.btn_minus = QtWidgets.QPushButton("−")
        self.btn_plus = QtWidgets.QPushButton("+")
        for b in (self.btn_minus, self.btn_plus):
            b.setFixedSize(28, 28)
            b.setObjectName("stepBtn")
            b.setCursor(QtCore.Qt.PointingHandCursor)
            b.setFocusPolicy(QtCore.Qt.NoFocus)
        self.lbl = QtWidgets.QLabel(str(self._value))
        self.lbl.setObjectName("stepValue")
        self.lbl.setAlignment(QtCore.Qt.AlignCenter)
        self.lbl.setFixedWidth(26)
        lay.addWidget(self.btn_minus)
        lay.addWidget(self.lbl)
        lay.addWidget(self.btn_plus)
        self.btn_minus.clicked.connect(lambda: self._step(-1))
        self.btn_plus.clicked.connect(lambda: self._step(1))
        self._update_buttons()

    def _step(self, d):
        v = max(self._min, min(self._max, self._value + d))
        if v != self._value:
            self._value = v
            self.lbl.setText(str(v))
            self._update_buttons()
            self.changed.emit(v)

    def _update_buttons(self):
        self.btn_minus.setEnabled(self._value > self._min)
        self.btn_plus.setEnabled(self._value < self._max)

    def value(self):
        return self._value


class CandidatePreview(QtWidgets.QWidget):
    """候选条外观小预览：浅/深圆角卡片 + 微信绿选中胶囊。"""

    def __init__(self, parent=None):
        super().__init__(parent)
        self.dark = False
        self.setFixedHeight(104)

    def paintEvent(self, _event):
        p = QtGui.QPainter(self)
        p.setRenderHint(QtGui.QPainter.Antialiasing, True)
        w = self.width()
        bg = QtGui.QColor("#F2F3F5" if not self.dark else "#17181A")
        p.setPen(QtCore.Qt.NoPen)
        p.setBrush(bg)
        p.drawRoundedRect(0, 0, w, self.height(), 10, 10)

        card_w = min(w - 60, 470)
        card_h = 46
        x = (w - card_w) // 2
        y = (self.height() - card_h) // 2
        # 阴影
        p.setBrush(QtGui.QColor(0, 0, 0, 28 if not self.dark else 90))
        p.drawRoundedRect(x + 2, y + 3, card_w, card_h, 11, 11)
        # 卡片
        p.setBrush(QtGui.QColor("#FFFFFF" if not self.dark else "#232428"))
        p.setPen(QtGui.QPen(QtGui.QColor("#E5E6EB" if not self.dark else "#3A3C41"), 1))
        p.drawRoundedRect(x, y, card_w, card_h, 11, 11)

        # 选中胶囊
        pill_x = x + 12
        pill_y = y + 8
        pill_w, pill_h = 66, 30
        p.setPen(QtCore.Qt.NoPen)
        p.setBrush(QtGui.QColor("#07C160"))
        p.drawRoundedRect(pill_x, pill_y, pill_w, pill_h, 9, 9)

        font = QtGui.QFont("Noto Sans CJK SC")
        font.setPixelSize(13)
        p.setFont(font)
        p.setPen(QtGui.QColor("#FFFFFF"))
        p.drawText(QtCore.QRect(pill_x, pill_y, pill_w, pill_h), QtCore.Qt.AlignCenter, "1 你好")

        p.setPen(QtGui.QColor("#1F2329" if not self.dark else "#E8E8E8"))
        items = [("2 世界", 86), ("3 输入法", 172), ("4 测试", 265)]
        for text, dx in items:
            p.drawText(QtCore.QRect(x + 78 + dx - 72, y, 90, card_h), QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, text)

        # 翻页箭头示意
        p.setPen(QtGui.QPen(QtGui.QColor("#A8ADB5" if not self.dark else "#9AA0A6"), 2))
        ax = x + card_w - 26
        ay = y + card_h // 2
        p.drawLine(ax - 4, ay - 5, ax + 1, ay)
        p.drawLine(ax + 1, ay, ax - 4, ay + 5)
        p.end()


# ---------------------------------------------------------------------------
# 主窗口
# ---------------------------------------------------------------------------

NAV_ITEMS = [("input", "输入"), ("shortcuts", "快捷键"), ("appearance", "外观"),
             ("phrases", "常用语"), ("advanced", "高级"), ("about", "关于")]

STYLE_SHEET = """
QWidget { font-family: "Noto Sans CJK SC"; font-size: 13px; color: #1F2329; }
#root { background: #F5F6F7; }
#sidebar { background: #FAFAFB; border-right: 1px solid #E9EBEF; }
#appLogo { background: #07C160; color: white; border-radius: 9px; font-size: 17px; font-weight: 700; }
#appName { font-size: 19px; font-weight: 700; }
#appSub { font-size: 12px; color: #86909C; }
#nav { text-align: left; padding: 9px 14px; border: none; border-radius: 9px;
       background: transparent; color: #4E5969; font-size: 14px; }
#nav:hover { background: #F0F1F3; }
#nav:checked { background: #E8F8EF; color: #07C160; font-weight: 700; }
#version { color: #A0A6AE; font-size: 11px; }
#pageTitle { font-size: 20px; font-weight: 700; }
#pageDesc { font-size: 12px; color: #86909C; }
#card { background: #FFFFFF; border: 1px solid #E9EBEF; border-radius: 12px; }
#cardTitle { font-size: 14px; font-weight: 700; }
#rowTitle { font-size: 13px; font-weight: 500; }
#rowDesc { font-size: 12px; color: #86909C; }
#hint { font-size: 12px; color: #86909C; }
#keycap { background: #F2F3F5; border: 1px solid #E5E6EB; border-radius: 5px;
          padding: 2px 7px; font-size: 12px; font-weight: 600; color: #1F2329; }
#keyPlus { color: #86909C; font-size: 11px; }
#shortcutDesc { font-size: 13px; color: #1F2329; }
#status { font-size: 12px; color: #07C160; }
QLineEdit { background: #F7F8FA; border: 1px solid #E5E6EB; border-radius: 8px;
            padding: 7px 10px; font-size: 13px; selection-background-color: #07C160; }
QLineEdit:focus { border: 1px solid #07C160; background: #FFFFFF; }
QPushButton#primary { background: #07C160; color: white; border: none; border-radius: 8px;
                      padding: 8px 18px; font-weight: 600; }
QPushButton#primary:hover { background: #06AD56; }
QPushButton#primary:pressed { background: #059B4D; }
QPushButton#ghost { background: #FFFFFF; color: #4E5969; border: 1px solid #E5E6EB;
                    border-radius: 8px; padding: 7px 14px; }
QPushButton#ghost:hover { background: #F7F8FA; }
QPushButton#danger { background: #FFFFFF; color: #F53F3F; border: 1px solid #FFD6D6;
                     border-radius: 8px; padding: 7px 14px; }
QPushButton#danger:hover { background: #FFF3F3; }
QPushButton[seg="true"] { background: #F2F3F5; color: #4E5969; border: none;
                          border-radius: 8px; padding: 7px 16px; font-size: 13px; }
QPushButton[seg="true"]:hover { background: #E8EAEE; }
QPushButton[seg="true"]:checked { background: #07C160; color: white; font-weight: 600; }
QPushButton#stepBtn { background: #F2F3F5; color: #4E5969; border: none; border-radius: 14px;
                      font-size: 16px; font-weight: 600; }
QPushButton#stepBtn:hover { background: #E4E7EB; }
QPushButton#stepBtn:disabled { color: #C2C7CF; }
#stepValue { font-size: 15px; font-weight: 700; }
QScrollArea { border: none; background: transparent; }
QPushButton#titleBtn, QPushButton#titleClose {
    background: transparent; color: #86909C; border: none; border-radius: 6px;
    font-size: 13px; padding: 0;
}
QPushButton#titleBtn:hover { background: #E9EBEF; color: #1F2329; }
QPushButton#titleClose:hover { background: #F53F3F; color: #FFFFFF; }
QSizeGrip { background: transparent; width: 16px; height: 16px; }
#listHost { background: transparent; }
#phraseRow { background: #F7F8FA; border-radius: 9px; }
#phraseRow:hover { background: #F1F3F5; }
#codePill { background: #E8F8EF; color: #07C160; border-radius: 6px; padding: 2px 8px;
            font-size: 12px; font-weight: 600; }
#emptyHint { color: #A0A6AE; font-size: 12px; padding: 18px 0; }
#scrollHost { background: transparent; }
#kvKey { color: #86909C; font-size: 12px; }
#kvVal { color: #1F2329; font-size: 12px; }
#kvSub { color: #A0A6AE; font-size: 11px; }
QCheckBox { spacing: 7px; font-size: 13px; color: #1F2329; }
QCheckBox::indicator { width: 16px; height: 16px; }
QCheckBox:disabled { color: #A0A6AE; }
QMessageBox { background: #FFFFFF; }
QDialog { background: #F5F6F7; }
#wizardTitle { font-size: 22px; font-weight: 700; }
#wizardSub { font-size: 13px; color: #86909C; }
#checkOk { color: #07C160; font-size: 13px; }
#checkWarn { color: #D97706; font-size: 13px; }
#wizardSummary { color: #4E5969; font-size: 13px; }
"""


class HiddenScrollArea(QtWidgets.QScrollArea):
    """滚动区：完全隐藏滚动条，仍支持滚轮 / 触控板滚动。"""

    def __init__(self, parent=None):
        super().__init__(parent)
        self.setFrameShape(QtWidgets.QFrame.NoFrame)
        self.setStyleSheet("QScrollArea { background: transparent; border: none; }")
        self.setHorizontalScrollBarPolicy(QtCore.Qt.ScrollBarAlwaysOff)
        self.setVerticalScrollBarPolicy(QtCore.Qt.ScrollBarAlwaysOff)

    def wheelEvent(self, event):
        bar = self.verticalScrollBar()
        if bar.maximum() > bar.minimum():
            pixel = event.pixelDelta().y()
            if pixel:
                bar.setValue(bar.value() - pixel)
                event.accept()
                return
            angle = event.angleDelta().y()
            if angle:
                steps = angle / 120.0
                bar.setValue(bar.value() - round(steps * 96))
                event.accept()
                return
        super().wheelEvent(event)


class TitleBar(QtWidgets.QWidget):
    """自绘标题栏：透明背景与窗口内容融为一体，负责拖动窗口和最小化/关闭。"""

    def __init__(self, parent):
        super().__init__(parent)
        self.setObjectName("titleBar")
        self._drag_offset = None
        lay = QtWidgets.QHBoxLayout(self)
        lay.setContentsMargins(0, 0, 4, 0)
        lay.setSpacing(2)
        lay.addStretch(1)
        self.btn_min = self._make_button("−", "titleBtn", "最小化")
        self.btn_close = self._make_button("✕", "titleClose", "关闭")
        self.btn_min.clicked.connect(lambda: self.window().showMinimized())
        self.btn_close.clicked.connect(lambda: self.window().close())
        lay.addWidget(self.btn_min, 0, QtCore.Qt.AlignVCenter)
        lay.addWidget(self.btn_close, 0, QtCore.Qt.AlignVCenter)

    def _make_button(self, text, name, tip):
        b = QtWidgets.QPushButton(text, self)
        b.setObjectName(name)
        b.setFixedSize(28, 28)
        b.setCursor(QtCore.Qt.PointingHandCursor)
        b.setFocusPolicy(QtCore.Qt.NoFocus)
        b.setToolTip(tip)
        return b

    def mousePressEvent(self, event):
        if event.button() == QtCore.Qt.LeftButton:
            self._drag_offset = event.globalPos() - self.window().frameGeometry().topLeft()
            event.accept()
        else:
            super().mousePressEvent(event)

    def mouseMoveEvent(self, event):
        if self._drag_offset is not None and (event.buttons() & QtCore.Qt.LeftButton):
            self.window().move(event.globalPos() - self._drag_offset)
            event.accept()
        else:
            super().mouseMoveEvent(event)

    def mouseReleaseEvent(self, event):
        self._drag_offset = None
        super().mouseReleaseEvent(event)


class SettingsWindow(QtWidgets.QWidget):
    def __init__(self):
        super().__init__()
        self.setWindowTitle("RsType 设置")
        self.setObjectName("root")
        self.setWindowFlags(QtCore.Qt.Window | QtCore.Qt.FramelessWindowHint)
        self.resize(920, 640)
        self.setMinimumSize(860, 600)

        self.cfg = load_settings()
        self._build_ui()
        self.title_bar = TitleBar(self)
        self.title_bar.setGeometry(0, 0, self.width(), 44)
        self.title_bar.raise_()
        self.size_grip = QtWidgets.QSizeGrip(self)
        self.size_grip.setFixedSize(16, 16)
        self.size_grip.raise_()
        self._sync_from_config()
        self._refresh_phrase_list()
        self._refresh_about()
        self._refresh_learn_count()

    def resizeEvent(self, event):
        super().resizeEvent(event)
        if hasattr(self, "title_bar"):
            self.title_bar.setGeometry(0, 0, self.width(), 44)
            self.title_bar.raise_()
        if hasattr(self, "size_grip"):
            self.size_grip.move(self.width() - 16, self.height() - 16)
            self.size_grip.raise_()

    # ---------------- UI 骨架 ----------------
    def _build_ui(self):
        root = QtWidgets.QHBoxLayout(self)
        root.setContentsMargins(0, 0, 0, 0)
        root.setSpacing(0)

        # 侧栏
        sidebar = QtWidgets.QFrame()
        sidebar.setObjectName("sidebar")
        sidebar.setFixedWidth(206)
        sb = QtWidgets.QVBoxLayout(sidebar)
        sb.setContentsMargins(16, 48, 16, 16)
        sb.setSpacing(6)

        brand = QtWidgets.QHBoxLayout()
        brand.setSpacing(10)
        logo = QtWidgets.QLabel("Rs")
        logo.setObjectName("appLogo")
        logo.setAlignment(QtCore.Qt.AlignCenter)
        logo.setFixedSize(38, 38)
        brand.addWidget(logo)
        bt = QtWidgets.QVBoxLayout()
        bt.setSpacing(0)
        name = QtWidgets.QLabel("RsType")
        name.setObjectName("appName")
        sub = QtWidgets.QLabel("输入法设置")
        sub.setObjectName("appSub")
        bt.addWidget(name)
        bt.addWidget(sub)
        brand.addLayout(bt)
        brand.addStretch(1)
        sb.addLayout(brand)
        sb.addSpacing(18)

        self.nav_group = QtWidgets.QButtonGroup(self)
        self.nav_group.setExclusive(True)
        self.nav_buttons = []
        for i, (_key, label) in enumerate(NAV_ITEMS):
            b = QtWidgets.QPushButton(label)
            b.setObjectName("nav")
            b.setCheckable(True)
            b.setCursor(QtCore.Qt.PointingHandCursor)
            b.setFocusPolicy(QtCore.Qt.NoFocus)
            b.clicked.connect(lambda _c, idx=i: self._switch_page(idx))
            self.nav_group.addButton(b, i)
            sb.addWidget(b)
            self.nav_buttons.append(b)
        sb.addStretch(1)
        ver = QtWidgets.QLabel(f"RsType v{__version__} · MIT / Apache-2.0")
        ver.setObjectName("version")
        ver.setWordWrap(True)
        sb.addWidget(ver)
        root.addWidget(sidebar)

        # 右侧内容
        right = QtWidgets.QWidget()
        rl = QtWidgets.QVBoxLayout(right)
        rl.setContentsMargins(28, 48, 20, 16)
        rl.setSpacing(12)
        self.pages = QtWidgets.QStackedWidget()
        self.pages.addWidget(self._build_input_page())
        self.pages.addWidget(self._build_shortcuts_page())
        self.pages.addWidget(self._build_appearance_page())
        self.pages.addWidget(self._build_phrases_page())
        self.pages.addWidget(self._build_advanced_page())
        self.pages.addWidget(self._build_about_page())
        rl.addWidget(self.pages, 1)

        bottom = QtWidgets.QHBoxLayout()
        self.status_label = QtWidgets.QLabel("")
        self.status_label.setObjectName("status")
        bottom.addStretch(1)
        bottom.addWidget(self.status_label)
        rl.addLayout(bottom)
        self._status_timer = QtCore.QTimer(self)
        self._status_timer.setSingleShot(True)
        self._status_timer.timeout.connect(lambda: self.status_label.setText(""))
        root.addWidget(right, 1)
        QtWidgets.QApplication.instance().focusChanged.connect(self._on_focus_changed)

        self._switch_page(0)

    def _page_header(self, title, desc=""):
        w = QtWidgets.QWidget()
        lay = QtWidgets.QVBoxLayout(w)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(0)
        t = QtWidgets.QLabel(title)
        t.setObjectName("pageTitle")
        lay.addWidget(t)
        return w, lay

    def _new_page(self, title, desc):
        page = QtWidgets.QWidget()
        lay = QtWidgets.QVBoxLayout(page)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(14)
        header, _hl = self._page_header(title, desc)
        lay.addWidget(header)
        return page, lay

    def _new_card(self, lay, title=None):
        card = QtWidgets.QFrame()
        card.setObjectName("card")
        cl = QtWidgets.QVBoxLayout(card)
        cl.setContentsMargins(20, 16, 20, 16)
        cl.setSpacing(12)
        if title:
            t = QtWidgets.QLabel(title)
            t.setObjectName("cardTitle")
            cl.addWidget(t)
        lay.addWidget(card)
        return cl

    def _add_row(self, card_lay, title, desc, control):
        row = QtWidgets.QHBoxLayout()
        row.setSpacing(16)
        left = QtWidgets.QVBoxLayout()
        left.setSpacing(2)
        t = QtWidgets.QLabel(title)
        t.setObjectName("rowTitle")
        left.addWidget(t)
        if desc:
            d = QtWidgets.QLabel(desc)
            d.setObjectName("rowDesc")
            d.setWordWrap(True)
            d.setMaximumWidth(400)
            left.addWidget(d)
        row.addLayout(left, 1)
        if control is not None:
            row.addWidget(control, 0, QtCore.Qt.AlignVCenter)
        card_lay.addLayout(row)
        return row

    def _add_separator(self, card_lay):
        line = QtWidgets.QFrame()
        line.setFixedHeight(1)
        line.setStyleSheet("background: #F0F1F3; border: none;")
        card_lay.addWidget(line)

    # ---------------- 输入页 ----------------
    def _build_input_page(self):
        # 输入页内容较多，放进滚动区避免小窗口下各行被垂直压缩/裁切
        page = QtWidgets.QWidget()
        outer = QtWidgets.QVBoxLayout(page)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)
        scroll = HiddenScrollArea()
        scroll.setWidgetResizable(True)
        inner = QtWidgets.QWidget()
        inner.setObjectName("scrollHost")
        lay = QtWidgets.QVBoxLayout(inner)
        lay.setContentsMargins(0, 0, 6, 0)
        lay.setSpacing(14)
        header, _hl = self._page_header("输入", "候选数量、排列方向与中英文切换方式")
        lay.addWidget(header)

        cl = self._new_card(lay, "候选条")
        self._add_separator(cl)
        self.seg_layout = Segmented(["横排候选条", "竖排列表"])
        self.seg_layout.changed.connect(self._on_layout)
        self._add_row(cl, "候选排列", "", self.seg_layout)

        cl = self._new_card(lay, "按键")
        self.seg_shift = Segmented(["左右 Shift", "仅左 Shift", "仅右 Shift", "关闭"])
        self.seg_shift.changed.connect(self._on_shift_toggle)
        self._add_row(cl, "单按 Shift 切换中英文", "", self.seg_shift)
        self._add_separator(cl)
        self.seg_punct = Segmented(["全角标点", "半角标点"])
        self.seg_punct.changed.connect(self._on_punctuation_style)
        self._add_row(cl, "中文标点样式", "", self.seg_punct)
        self._add_separator(cl)
        self.edit_toggle_key = QtWidgets.QLineEdit()
        self.edit_toggle_key.setPlaceholderText("留空只用 Shift；示例：Ctrl+Shift+Space、Alt+A、F9")
        self.edit_toggle_key.setAttribute(QtCore.Qt.WA_InputMethodEnabled, False)
        self.edit_toggle_key.editingFinished.connect(self._on_toggle_key_changed)
        self._add_row(cl, "自定义切中英快捷键", "", self.edit_toggle_key)
        self._add_separator(cl)
        hint = QtWidgets.QLabel("· 切换中英文：单按 Shift、Ctrl+Space 或自定义快捷键\n"
                                "· 选词 1–9 · 翻页 - = / Tab / PgUp PgDn · Esc 取消 · [ ] 取首尾字 · Ctrl+Delete 忘词\n"
                                "· v 工具栏（数字选分类）· v=1+2*3 计算器 · Super+. 表情 · 上屏后 Tab 联想\n"
                                "· 完整快捷键列表见左侧「快捷键」页，可搜索")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        cl.addWidget(hint)

        cl = self._new_card(lay, "功能")
        features = [
            ("TypoCorrection", "错键还原"),
            ("EmojiSuggest", "表情推荐"),
            ("DateTime", "日期时间"),
            ("Toolbar", "v 工具栏"),
            ("Calculator", "计算器"),
            ("Associate", "联想（Tab）"),
            ("ShowStatusBar", "状态栏"),
            ("ClipboardHistory", "剪贴板历史"),
        ]
        grid = QtWidgets.QGridLayout()
        grid.setHorizontalSpacing(28)
        grid.setVerticalSpacing(10)
        self.feature_checks = {}
        for i, (key, label) in enumerate(features):
            cb = QtWidgets.QCheckBox(label)
            cb.setCursor(QtCore.Qt.PointingHandCursor)
            cb.stateChanged.connect(lambda state, k=key: self._on_toggle_flag(k, state))
            self.feature_checks[key] = cb
            grid.addWidget(cb, i // 2, i % 2)
        cl.addLayout(grid)
        self._add_separator(cl)
        self.stepper_clip_days = Stepper(1, 90, 7)
        self.stepper_clip_days.changed.connect(self._on_clipboard_retention)
        self._add_row(cl, "剪贴板保留天数", "", self.stepper_clip_days)
        self._add_separator(cl)
        clip_box = QtWidgets.QWidget()
        cbl = QtWidgets.QHBoxLayout(clip_box)
        cbl.setContentsMargins(0, 0, 0, 0)
        cbl.setSpacing(10)
        clip_tip = QtWidgets.QLabel("剪贴板历史仅保存在本机，最多 50 条，Ctrl+P 可在 v 剪贴板面板置顶；不联网、不上传。")
        clip_tip.setObjectName("hint")
        clip_tip.setWordWrap(True)
        cbl.addWidget(clip_tip, 1)
        btn_clear_clip = QtWidgets.QPushButton("清空剪贴板历史")
        btn_clear_clip.setObjectName("danger")
        btn_clear_clip.setCursor(QtCore.Qt.PointingHandCursor)
        btn_clear_clip.clicked.connect(self._on_clear_clipboard)
        cbl.addWidget(btn_clear_clip)
        cl.addWidget(clip_box)

        cl = self._new_card(lay, "模糊音")
        self.chk_fuzzy = QtWidgets.QCheckBox("启用模糊音")
        self.chk_fuzzy.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_fuzzy.stateChanged.connect(self._on_fuzzy_enabled)
        cl.addWidget(self.chk_fuzzy)
        fuzzy_groups = [
            ("FuzzyZh", "zh / z"), ("FuzzyCh", "ch / c"), ("FuzzySh", "sh / s"), ("FuzzyNL", "n / l"),
            ("FuzzyFH", "f / h"), ("FuzzyRL", "r / l"), ("FuzzyAn", "an / ang"), ("FuzzyEn", "en / eng"),
            ("FuzzyIn", "in / ing"), ("FuzzyIan", "ian / iang"), ("FuzzyUan", "uan / uang"), ("FuzzyUn", "un / ong"),
            ("FuzzyAnAi", "an / ai"), ("FuzzyHuangWang", "huang / wang"), ("FuzzyUnIong", "un / iong"), ("FuzzyEngOng", "eng / ong"),
        ]
        fgrid = QtWidgets.QGridLayout()
        fgrid.setHorizontalSpacing(18)
        fgrid.setVerticalSpacing(8)
        self.fuzzy_checks = {}
        for i, (key, label) in enumerate(fuzzy_groups):
            cb = QtWidgets.QCheckBox(label)
            cb.setCursor(QtCore.Qt.PointingHandCursor)
            cb.stateChanged.connect(lambda state, k=key: self._on_toggle_flag(k, state))
            self.fuzzy_checks[key] = cb
            fgrid.addWidget(cb, i // 4, i % 4)
        cl.addLayout(fgrid)

        cl = self._new_card(lay, "用户词频学习")
        self.lbl_learn = QtWidgets.QLabel("已学习 0 个词")
        self.lbl_learn.setObjectName("hint")
        box = QtWidgets.QWidget()
        bl = QtWidgets.QHBoxLayout(box)
        bl.setContentsMargins(0, 0, 0, 0)
        bl.setSpacing(12)
        bl.addWidget(self.lbl_learn)
        btn_clear_learn = QtWidgets.QPushButton("清空学习记录")
        btn_clear_learn.setObjectName("danger")
        btn_clear_learn.setCursor(QtCore.Qt.PointingHandCursor)
        btn_clear_learn.clicked.connect(self._on_clear_learning)
        bl.addWidget(btn_clear_learn)
        self._add_row(cl, "个人词频", "", box)

        lay.addStretch(1)
        scroll.setWidget(inner)
        outer.addWidget(scroll)
        return page

    # ---------------- 快捷键页 ----------------
    def _shortcut_groups(self):
        shift_map = {"Both": "左右 Shift", "Left": "仅左 Shift", "Right": "仅右 Shift", "Off": "已关闭"}
        shift_now = shift_map.get(self.cfg.get("ShiftToggle", "Both"), "左右 Shift")
        toggle = self.cfg.get("ToggleKey", "").strip()
        if toggle:
            toggle_keys = [k.strip() for k in toggle.split("+") if k.strip()] or [toggle]
            toggle_desc = (
                "自定义切中英快捷键（当前："
                + " + ".join(toggle_keys)
                + "；可在“输入”页修改，示例：Ctrl+Shift+Space、Alt+A、F9）"
            )
        else:
            toggle_keys = ["未设置"]
            toggle_desc = "自定义切中英快捷键（当前未设置；可在“输入”页填写，如 Ctrl+Shift+Space、Alt+A、F9）"
        return [
            ("中英文与标点", [
                ([["Shift"]],
                 f"单按 Shift 切换中英文（当前：{shift_now}；可在“输入”页设为左右 / 仅左 / 仅右 / 关闭）",
                 "shift 中英 中英文 切换 英文 english"),
                ([["Ctrl", "Space"]],
                 "fcitx5 的输入法切换快捷键（在中英文 / 输入法之间切换）",
                 "ctrl space fcitx5 输入法 中英 切换"),
                ([toggle_keys], toggle_desc, "togglekey 自定义 中英 切换 快捷键"),
                ([["Shift", "Space"]],
                 "未组合时切换全角 / 半角字符模式（开启时数字、符号、字母按全角输出）",
                 "shift space 全角 半角 字符 切换 fullwidth"),
                ([["状态栏"]],
                 "点击状态栏的「中/英」与「全角标点/半角标点」立即切换（需开启状态栏）",
                 "状态栏 点击 中英 标点 切换 鼠标"),
                ([["(", "["], ["{", "<"], ["\"", "'"]],
                 "中英文模式都自动配对括号与引号（() [] {} <> “” ‘’）；光标自动停在中间，再按对应右半键跳过已补字符",
                 "括号 引号 配对 自动 光标 居中"),
                ([["\\"]],
                 "中文模式输出顿号「、」",
                 "顿号 反斜杠 backslash"),
                ([["'"]],
                 "组合中作隔音符（如 xi'an）；未组合时输出引号并自动配对",
                 "隔音 隔音符 引号 单引号"),
                ([["数字后 . , :"]],
                 "数字后面紧跟的 . , : ; _ 保持半角（如 3.14、12:30）",
                 "数字 半角 标点 小数点 冒号"),
            ]),
            ("输入与选词", [
                ([["字母"]],
                 "直接输入拼音：支持全拼、简拼、全拼 + 首字母混合，以及中英混打",
                 "字母 拼音 输入 全拼 简拼 混打"),
                ([["1 – 9"]],
                 "选择当前页对应候选",
                 "数字 选词 候选 选择"),
                ([["空格"]],
                 "上屏当前选中的候选；在 v 主菜单中确认当前分类",
                 "空格 上屏 选词 space"),
                ([["回车"]],
                 "直接上屏当前输入的原始字母（选词请用空格或数字键）",
                 "回车 enter 原始 字母 上屏"),
                ([["退格"]],
                 "删除上一个拼音字母；联想或 v 面板中逐字回退",
                 "退格 backspace 删除 拼音"),
                ([["Esc"]],
                 "取消本次组合并关闭候选框",
                 "esc 取消 关闭"),
                ([["←"], ["→"]],
                 "移动候选光标（常规候选条）",
                 "左右 方向键 移动 候选 光标"),
                ([["↑"]],
                 "上一页（常规候选条）",
                 "上箭头 上 翻页 上一页"),
                ([["↓"]],
                 "未展开时展开候选网格；网格内上下移动（第一行按 ↑ 收起）",
                 "下箭头 下 展开 网格 翻页"),
                ([["-"], ["="], ["PgUp"], ["PgDn"], ["Tab"], ["Shift", "Tab"]],
                 "上一页 / 下一页（- 与 PgUp / Shift+Tab 上一页，= 与 PgDn / Tab 下一页）",
                 "翻页 上一页 下一页 减号 等号 pageup pagedown tab"),
                ([["["], ["]"]],
                 "以词定字：取当前候选的首字 / 尾字上屏（[ 首字，] 尾字）",
                 "以词定字 首字 尾字 方括号"),
                ([["Ctrl", "Delete"]],
                 "忘词：删除当前候选的学习记录并恢复词库默认排序",
                 "忘词 删除 学习记录 ctrl delete"),
                ([["标点键"]],
                 "组合中按标点键：先上屏当前候选，再输出对应中文标点",
                 "标点 上屏 顿号 逗号 句号"),
                ([["Super", "."]],
                 "直接打开表情面板（等同 v → 4 表情）",
                 "super 表情 emoji 面板"),
                ([["鼠标左键"]],
                 "点击候选直接上屏（候选没有悬浮高亮）",
                 "鼠标 点击 选词 上屏"),
            ]),
            ("候选展开网格", [
                ([["↓"]],
                 "未展开时按 ↓ 把候选展开为 6 列网格（长候选自动跨列，行内数量随宽度变化）",
                 "展开 网格 候选 下箭头"),
                ([["方向键"]],
                 "在网格内按列位置上下左右移动选中项",
                 "方向键 移动 网格 上下左右"),
                ([["1 – 6"]],
                 "选择当前选中行的第 N 个候选（只有选中行显示 1–N 序号）",
                 "数字 选词 当前行 序号"),
                ([["↑"]],
                 "选中项位于第一行时按 ↑ 收起回普通候选条",
                 "收起 网格 上箭头 第一行"),
                ([["PgUp"], ["PgDn"], ["Tab"], ["Shift", "Tab"], ["-"], ["="]],
                 "网格翻页",
                 "网格 翻页 pageup pagedown tab"),
                ([["Esc"]],
                 "直接关闭候选框并取消本次组合",
                 "esc 关闭 网格 取消"),
                ([["滚轮"]],
                 "鼠标在候选框上滚动翻页",
                 "鼠标 滚轮 翻页 滚动"),
            ]),
            ("v 工具栏与面板", [
                ([["v"]],
                 "打开 v 工具栏：1 计算 / 2 剪贴板 / 3 常用语 / 4 表情 / 5 符号",
                 "v 工具栏 面板 计算 剪贴板 常用语 表情 符号"),
                ([["1 – 5"]],
                 "在 v 主菜单选择分类（v1 进入计算器；v 后直接输入运算符也可进入计算器）",
                 "v 分类 数字 选择 计算器"),
                ([["字母关键词"]],
                 "进入表情 / 符号 / 常用语 / 剪贴板面板后直接输入拼音、英文或编码搜索；v 主菜单直接输入关键词同时搜表情和符号",
                 "搜索 关键词 面板 表情 符号 常用语 剪贴板"),
                ([["Ctrl", "P"]],
                 "剪贴板面板：置顶 / 取消置顶当前条目（显示 ★）",
                 "剪贴板 置顶 取消 ctrl p"),
                ([["Delete"]],
                 "剪贴板面板：删除当前条目",
                 "剪贴板 删除 当前"),
                ([["Shift", "Delete"]],
                 "剪贴板面板：清空全部剪贴板历史",
                 "剪贴板 清空 全部 shift delete"),
                ([["鼠标左键"]],
                 "点击剪贴板 / 常用语 / 表情 / 符号条目直接上屏；图片剪贴板会自动写回并粘贴",
                 "鼠标 点击 上屏 图片 粘贴"),
                ([["Esc"]],
                 "关闭面板并取消本次组合",
                 "esc 关闭 面板"),
            ]),
            ("计算器与快捷转换", [
                ([["v", "1"], ["v", "="]],
                 "进入计算器；空表达式时显示多行使用提示框",
                 "计算器 v1 v= 计算"),
                ([["数字与运算符"]],
                 "输入 + - * / % ( ) 与小数算式；Shift+= 输入加号，小键盘运算符可用",
                 "计算 算式 运算符 加号 减号 乘除 小数"),
                ([["sj"]],
                 "当前日期时间候选（日期 / 时间 / 完整时间）",
                 "时间 当前 日期 sj"),
                ([["12.19"]],
                 "日期转换候选（十二月十九日 / 12月19日）",
                 "日期 转换 月 日"),
                ([["123"]],
                 "整数金额大小写转换（壹佰贰拾叁元整 / 一百二十三元整）",
                 "金额 大写 小写 人民币 转换"),
                ([["空格"], ["1 – 9"]],
                 "上屏计算结果或转换结果",
                 "上屏 结果 计算"),
            ]),
            ("联想与表情", [
                ([["Tab"]],
                 "上屏一个词后按 Tab 显示后续联想词（需开启联想，如选「我」后按 Tab）",
                 "联想 tab 后续词 推荐"),
                ([["1 – 9"], ["方向键"], ["鼠标左键"]],
                 "在联想行中选择后续词继续上屏",
                 "联想 选择 选词"),
                ([["Esc"], ["退格"]],
                 "关闭联想",
                 "联想 关闭 esc 退格"),
                ([["Super", "."]],
                 "直接打开表情面板；v 表情 / 符号面板同样支持最近使用置顶与关键词搜索",
                 "表情 符号 最近使用 搜索 super"),
                ([["鼠标左键"]],
                 "点击状态栏「中/英」「全/半角标点」动作立即切换",
                 "状态栏 切换 鼠标 点击 中英 标点"),
            ]),
        ]

    def _make_keycaps(self, keys):
        box = QtWidgets.QWidget()
        lay = QtWidgets.QHBoxLayout(box)
        lay.setContentsMargins(0, 1, 0, 0)
        lay.setSpacing(4)
        lay.setAlignment(QtCore.Qt.AlignLeft | QtCore.Qt.AlignTop)
        for ai, combo in enumerate(keys):
            if ai > 0:
                sep = QtWidgets.QLabel("/")
                sep.setObjectName("keyPlus")
                lay.addWidget(sep, 0, QtCore.Qt.AlignVCenter)
            for ki, part in enumerate(combo):
                if ki > 0:
                    plus = QtWidgets.QLabel("+")
                    plus.setObjectName("keyPlus")
                    lay.addWidget(plus, 0, QtCore.Qt.AlignVCenter)
                cap = QtWidgets.QLabel(part)
                cap.setObjectName("keycap")
                cap.setAlignment(QtCore.Qt.AlignCenter)
                lay.addWidget(cap, 0, QtCore.Qt.AlignVCenter)
        return box

    def _build_shortcuts_page(self):
        page = QtWidgets.QWidget()
        outer = QtWidgets.QVBoxLayout(page)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)

        scroll = HiddenScrollArea()
        scroll.setWidgetResizable(True)
        inner = QtWidgets.QWidget()
        inner.setObjectName("scrollHost")
        lay = QtWidgets.QVBoxLayout(inner)
        lay.setContentsMargins(0, 0, 6, 0)
        lay.setSpacing(14)
        header, _hl = self._page_header("快捷键", "所有可用按键速查，支持搜索；部分按键可在「输入」页自定义")
        lay.addWidget(header)

        bar = QtWidgets.QHBoxLayout()
        bar.setSpacing(10)
        self.edit_shortcut_search = QtWidgets.QLineEdit()
        self.edit_shortcut_search.setPlaceholderText("搜索快捷键或功能，例如：Ctrl、翻页、剪贴板、表情")
        self.edit_shortcut_search.setClearButtonEnabled(True)
        self.edit_shortcut_search.textChanged.connect(self._filter_shortcuts)
        bar.addWidget(self.edit_shortcut_search, 1)
        btn_input = QtWidgets.QPushButton("修改按键设置")
        btn_input.setObjectName("ghost")
        btn_input.setCursor(QtCore.Qt.PointingHandCursor)
        btn_input.clicked.connect(lambda: self._switch_page(0))
        bar.addWidget(btn_input)
        lay.addLayout(bar)

        self.shortcut_container = QtWidgets.QWidget()
        self.shortcut_layout = QtWidgets.QVBoxLayout(self.shortcut_container)
        self.shortcut_layout.setContentsMargins(0, 0, 0, 0)
        self.shortcut_layout.setSpacing(14)
        lay.addWidget(self.shortcut_container)

        self.shortcut_empty = QtWidgets.QLabel("没有匹配的快捷键，换个关键词试试。")
        self.shortcut_empty.setObjectName("hint")
        self.shortcut_empty.setAlignment(QtCore.Qt.AlignCenter)
        self.shortcut_empty.setVisible(False)
        lay.addWidget(self.shortcut_empty)

        lay.addStretch(1)
        scroll.setWidget(inner)
        outer.addWidget(scroll)
        self._shortcut_rows = []
        self._shortcut_cards = []
        self._populate_shortcuts()
        return page

    def _populate_shortcuts(self):
        while self.shortcut_layout.count():
            item = self.shortcut_layout.takeAt(0)
            w = item.widget()
            if w is not None:
                w.deleteLater()
        self._shortcut_rows = []
        self._shortcut_cards = []
        self.cfg = load_settings()
        for title, entries in self._shortcut_groups():
            card = QtWidgets.QFrame()
            card.setObjectName("card")
            cl = QtWidgets.QVBoxLayout(card)
            cl.setContentsMargins(20, 16, 20, 16)
            cl.setSpacing(10)
            ct = QtWidgets.QLabel(title)
            ct.setObjectName("cardTitle")
            cl.addWidget(ct)
            rows = []
            for keys, desc, keywords in entries:
                row = QtWidgets.QWidget()
                rl = QtWidgets.QHBoxLayout(row)
                rl.setContentsMargins(0, 0, 0, 0)
                rl.setSpacing(14)
                key_box = self._make_keycaps(keys)
                key_box.setFixedWidth(214)
                desc_lbl = QtWidgets.QLabel(desc)
                desc_lbl.setObjectName("shortcutDesc")
                desc_lbl.setWordWrap(True)
                desc_lbl.setSizePolicy(QtWidgets.QSizePolicy.Expanding, QtWidgets.QSizePolicy.Preferred)
                rl.addWidget(key_box, 0, QtCore.Qt.AlignTop)
                rl.addWidget(desc_lbl, 1)
                cl.addWidget(row)
                combo_text = " ".join("+".join(c) for c in keys)
                hay = f"{combo_text} {desc} {keywords}".lower()
                self._shortcut_rows.append((row, card, hay))
                rows.append(row)
            self.shortcut_layout.addWidget(card)
            self._shortcut_cards.append((card, rows))

    def _refresh_shortcuts(self):
        if not hasattr(self, "shortcut_layout"):
            return
        self._populate_shortcuts()
        self._filter_shortcuts()

    def _filter_shortcuts(self):
        if not hasattr(self, "edit_shortcut_search"):
            return
        q = self.edit_shortcut_search.text().strip().lower()
        terms = [t for t in q.split() if t]
        visible = 0
        for row, _card, hay in self._shortcut_rows:
            ok = all(t in hay for t in terms)
            row.setVisible(ok)
            if ok:
                visible += 1
        for card, rows in self._shortcut_cards:
            card.setVisible(any(not r.isHidden() for r in rows))
        self.shortcut_empty.setVisible(visible == 0)

    # ---------------- 外观页 ----------------
    def _build_appearance_page(self):
        page, lay = self._new_page("外观", "候选窗浅色 / 暗色主题；强调色固定为微信绿 #07C160")

        cl = self._new_card(lay, "候选窗预览")
        self.preview = CandidatePreview()
        cl.addWidget(self.preview)
        self._add_separator(cl)
        self.seg_theme = Segmented(["跟随系统", "浅色主题", "暗色主题"])
        self.seg_theme.changed.connect(self._on_theme_changed)
        self._add_row(cl, "主题模式", "", self.seg_theme)
        lay.addStretch(1)
        return page

    # ---------------- 常用语页 ----------------
    def _build_phrases_page(self):
        page, lay = self._new_page("常用语", "自定义词与常用短语：输入编码即可置顶出现")

        cl = self._new_card(lay, "添加常用语")
        row = QtWidgets.QHBoxLayout()
        row.setSpacing(8)
        self.edit_code = QtWidgets.QLineEdit()
        self.edit_code.setPlaceholderText("编码，如 shenfenzheng 或 sfz")
        self.edit_code.setFixedWidth(210)
        # 编码是拉丁字母，禁用输入法直接键入，避免拼音组合干扰
        self.edit_code.setAttribute(QtCore.Qt.WA_InputMethodEnabled, False)
        self.edit_text = QtWidgets.QLineEdit()
        self.edit_text.setPlaceholderText("内容，如 身份证号码")
        self.btn_add = QtWidgets.QPushButton("添加")
        self.btn_add.setObjectName("primary")
        self.btn_add.setCursor(QtCore.Qt.PointingHandCursor)
        self.btn_add.clicked.connect(self._on_add_phrase)
        self.edit_code.returnPressed.connect(self._on_add_phrase)
        self.edit_text.returnPressed.connect(self._on_add_phrase)
        row.addWidget(self.edit_code)
        row.addWidget(self.edit_text, 1)
        row.addWidget(self.btn_add)
        cl.addLayout(row)
        hint = QtWidgets.QLabel("编码支持全拼、简拼或字母码（如 mail）。")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        cl.addWidget(hint)

        cl = self._new_card(lay)
        list_card = lay.itemAt(lay.count() - 1).widget()
        list_card.setSizePolicy(QtWidgets.QSizePolicy.Preferred, QtWidgets.QSizePolicy.Expanding)
        head = QtWidgets.QHBoxLayout()
        t = QtWidgets.QLabel("我的常用语")
        t.setObjectName("cardTitle")
        self.lbl_phrase_count = QtWidgets.QLabel("")
        self.lbl_phrase_count.setObjectName("hint")
        head.addWidget(t)
        head.addStretch(1)
        head.addWidget(self.lbl_phrase_count)
        cl.addLayout(head)

        self.scroll = HiddenScrollArea()
        self.scroll.setWidgetResizable(True)
        self.scroll.setMinimumHeight(260)
        host = QtWidgets.QWidget()
        host.setObjectName("listHost")
        self.phrase_layout = QtWidgets.QVBoxLayout(host)
        self.phrase_layout.setContentsMargins(0, 0, 4, 0)
        self.phrase_layout.setSpacing(8)
        self.phrase_layout.addStretch(1)
        self.scroll.setWidget(host)
        cl.addWidget(self.scroll, 1)
        return page

    # ---------------- 高级页 ----------------
    def _build_advanced_page(self):
        page = QtWidgets.QWidget()
        outer = QtWidgets.QVBoxLayout(page)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)

        scroll = HiddenScrollArea()
        scroll.setWidgetResizable(True)
        inner = QtWidgets.QWidget()
        inner.setObjectName("scrollHost")
        lay = QtWidgets.QVBoxLayout(inner)
        lay.setContentsMargins(0, 0, 6, 0)
        lay.setSpacing(14)
        header, _hl = self._page_header("高级", "配置备份与迁移、首次运行向导、更新检查与维护工具")
        lay.addWidget(header)

        # 配置导入导出
        cl = self._new_card(lay, "配置备份与迁移")
        hint = QtWidgets.QLabel("导出设置、常用语和用户词频为 JSON 备份；导入会覆盖当前配置并重新加载输入法。")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        cl.addWidget(hint)
        self.chk_export_learning = QtWidgets.QCheckBox("导出时包含用户词频学习记录")
        self.chk_export_learning.setChecked(True)
        self.chk_export_learning.setCursor(QtCore.Qt.PointingHandCursor)
        cl.addWidget(self.chk_export_learning)
        btns = QtWidgets.QHBoxLayout()
        btns.setSpacing(10)
        self.btn_export_cfg = QtWidgets.QPushButton("导出配置…")
        self.btn_export_cfg.setObjectName("primary")
        self.btn_export_cfg.setCursor(QtCore.Qt.PointingHandCursor)
        self.btn_export_cfg.clicked.connect(self._on_export_config)
        self.btn_import_cfg = QtWidgets.QPushButton("导入配置…")
        self.btn_import_cfg.setObjectName("ghost")
        self.btn_import_cfg.setCursor(QtCore.Qt.PointingHandCursor)
        self.btn_import_cfg.clicked.connect(self._on_import_config)
        btns.addWidget(self.btn_export_cfg)
        btns.addWidget(self.btn_import_cfg)
        btns.addStretch(1)
        cl.addLayout(btns)
        self.lbl_backup_status = QtWidgets.QLabel("尚未导出或导入备份")
        self.lbl_backup_status.setObjectName("hint")
        self.lbl_backup_status.setWordWrap(True)
        cl.addWidget(self.lbl_backup_status)

        # 首次运行向导
        cl = self._new_card(lay, "首次运行向导")
        hint = QtWidgets.QLabel("重新打开首次运行向导，可快速检查环境、选择主题与基础输入选项，并加入 fcitx5 输入法列表。")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        cl.addWidget(hint)
        btn_wiz = QtWidgets.QPushButton("打开首次运行向导")
        btn_wiz.setObjectName("ghost")
        btn_wiz.setCursor(QtCore.Qt.PointingHandCursor)
        btn_wiz.clicked.connect(self._on_open_wizard)
        row_wiz = QtWidgets.QHBoxLayout()
        row_wiz.addWidget(btn_wiz)
        row_wiz.addStretch(1)
        cl.addLayout(row_wiz)

        # 更新检查
        cl = self._new_card(lay, "软件更新")
        hint = QtWidgets.QLabel("自动更新默认关闭：仅保留手动检查与提示，不会后台下载或静默安装。检查更新需要关闭单机模式并配置 UpdateUrl。")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        cl.addWidget(hint)
        self.chk_check_update = QtWidgets.QCheckBox("允许检查更新（CheckUpdate）")
        self.chk_check_update.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_check_update.stateChanged.connect(
            lambda st: self._on_toggle_flag("CheckUpdate", st))
        self._add_row(cl, "更新检查", "", self.chk_check_update)
        self.edit_update_url = QtWidgets.QLineEdit()
        self.edit_update_url.setPlaceholderText("更新清单地址，例如 https://example.com/rstype/update.json（留空则禁用在线检查）")
        self.edit_update_url.setAttribute(QtCore.Qt.WA_InputMethodEnabled, False)
        self.edit_update_url.editingFinished.connect(self._on_update_url_changed)
        self._add_row(cl, "UpdateUrl", "", self.edit_update_url)
        row_upd = QtWidgets.QHBoxLayout()
        row_upd.setSpacing(10)
        self.btn_check_update = QtWidgets.QPushButton("立即检查更新")
        self.btn_check_update.setObjectName("ghost")
        self.btn_check_update.setCursor(QtCore.Qt.PointingHandCursor)
        self.btn_check_update.clicked.connect(self._on_check_update)
        self.lbl_update_status = QtWidgets.QLabel("")
        self.lbl_update_status.setObjectName("hint")
        self.lbl_update_status.setWordWrap(True)
        row_upd.addWidget(self.btn_check_update)
        row_upd.addWidget(self.lbl_update_status, 1)
        cl.addLayout(row_upd)

        # 维护工具
        cl = self._new_card(lay, "维护工具")
        tools = [
            ("运行环境自检", self._on_run_doctor),
            ("导出诊断日志", self._on_export_logs),
            ("重新加载输入法", self._on_reload_addons),
            ("恢复默认设置", self._on_reset_defaults),
        ]
        row_tools = QtWidgets.QHBoxLayout()
        row_tools.setSpacing(10)
        for label, slot in tools:
            b = QtWidgets.QPushButton(label)
            b.setObjectName("danger" if label == "恢复默认设置" else "ghost")
            b.setCursor(QtCore.Qt.PointingHandCursor)
            b.clicked.connect(slot)
            row_tools.addWidget(b)
        row_tools.addStretch(1)
        cl.addLayout(row_tools)
        hint = QtWidgets.QLabel("恢复默认设置只重置本应用管理的配置键并同步主题；不会删除常用语、用户词频与剪贴板历史。")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        cl.addWidget(hint)

        lay.addStretch(1)
        scroll.setWidget(inner)
        outer.addWidget(scroll)
        return page

    # ---------------- 关于页 ----------------
    def _build_about_page(self):
        page = QtWidgets.QWidget()
        outer = QtWidgets.QVBoxLayout(page)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)

        scroll = HiddenScrollArea()
        scroll.setWidgetResizable(True)
        inner = QtWidgets.QWidget()
        inner.setObjectName("scrollHost")
        lay = QtWidgets.QVBoxLayout(inner)
        lay.setContentsMargins(0, 0, 6, 0)
        lay.setSpacing(14)
        header, _hl = self._page_header("关于", "RsType —— 像微信输入法一样顺手、安静的 Linux 中文输入法")
        lay.addWidget(header)

        cl = self._new_card(lay, "RsType")
        intro = QtWidgets.QLabel("本地优先、默认不联网、无账号、无广告的 fcitx5 + Rust 拼音输入法。")
        intro.setObjectName("hint")
        intro.setWordWrap(True)
        cl.addWidget(intro)
        kv = QtWidgets.QHBoxLayout()
        kv.addWidget(self._kv("当前版本", f"v{__version__}"))
        kv.addSpacing(28)
        kv.addWidget(self._kv("引擎 ABI", "v2"))
        kv.addStretch(1)
        cl.addLayout(kv)

        cl = self._new_card(lay, "文件与状态")
        self.about_rows = {}
        for key, label in [("config", "配置文件"), ("lexicon", "词库快照"),
                           ("phrases", "常用语文件"), ("user", "用户词频")]:
            row = QtWidgets.QHBoxLayout()
            row.setSpacing(12)
            k = QtWidgets.QLabel(label)
            k.setObjectName("kvKey")
            k.setFixedWidth(74)
            col = QtWidgets.QVBoxLayout()
            col.setSpacing(1)
            v = QtWidgets.QLabel("-")
            v.setObjectName("kvVal")
            v.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
            sub = QtWidgets.QLabel("")
            sub.setObjectName("kvSub")
            col.addWidget(v)
            col.addWidget(sub)
            row.addWidget(k, 0, QtCore.Qt.AlignTop)
            row.addLayout(col, 1)
            cl.addLayout(row)
            self.about_rows[key] = (v, sub)

        btns = QtWidgets.QHBoxLayout()
        btns.setSpacing(10)
        btn_cfg = QtWidgets.QPushButton("打开配置目录")
        btn_cfg.setObjectName("ghost")
        btn_cfg.setCursor(QtCore.Qt.PointingHandCursor)
        btn_cfg.clicked.connect(lambda: self._open_path(config_dir() / "fcitx5" / "conf"))
        btn_data = QtWidgets.QPushButton("打开数据目录")
        btn_data.setObjectName("ghost")
        btn_data.setCursor(QtCore.Qt.PointingHandCursor)
        btn_data.clicked.connect(lambda: self._open_path(data_dir()))
        btns.addWidget(btn_cfg)
        btns.addWidget(btn_data)
        btns.addStretch(1)
        lay.addLayout(btns)

        cl = self._new_card(lay, "单机与隐私")
        self.chk_offline = QtWidgets.QCheckBox("单机模式（关闭所有联网能力）")
        self.chk_offline.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_offline.stateChanged.connect(self._on_offline_mode_changed)
        self._add_row(cl, "不联网", "", self.chk_offline)

        cl = self._new_card(lay, "开源与致谢")
        lic = QtWidgets.QLabel("代码以 MIT OR Apache-2.0 双许可发布；词库基于 rime-ice（雾凇拼音），"
                               "语料统计来自公开中文语料，语料本身不随程序分发。")
        lic.setObjectName("hint")
        lic.setWordWrap(True)
        cl.addWidget(lic)
        lay.addStretch(1)

        scroll.setWidget(inner)
        outer.addWidget(scroll)
        return page

    def _kv(self, k, v):
        w = QtWidgets.QWidget()
        lay = QtWidgets.QHBoxLayout(w)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(8)
        kl = QtWidgets.QLabel(k)
        kl.setObjectName("kvKey")
        vl = QtWidgets.QLabel(v)
        vl.setObjectName("kvVal")
        lay.addWidget(kl)
        lay.addWidget(vl)
        return w

    # ---------------- 交互动作 ----------------
    def _on_focus_changed(self, old, new):
        # 在两个输入框之间切换时清掉未提交的输入法组合，避免预编辑串到新输入框
        if isinstance(old, QtWidgets.QLineEdit) and isinstance(new, QtWidgets.QLineEdit):
            QtGui.QGuiApplication.inputMethod().reset()

    def _switch_page(self, idx):
        self.pages.setCurrentIndex(idx)
        for i, b in enumerate(self.nav_buttons):
            b.setChecked(i == idx)
        if idx == 0:
            self._refresh_learn_count()
        elif idx == 1:
            self._refresh_shortcuts()
        elif idx == 3:
            self._refresh_phrase_list()
        elif idx == 4:
            self._refresh_advanced()
        elif idx == 5:
            self._refresh_about()

    def _toast(self, msg):
        self.status_label.setText(msg)
        self._status_timer.start(2600)

    def _sync_from_config(self):

        layout = 0 if self.cfg.get("CandidateLayout", "Horizontal") != "Vertical" else 1
        self.seg_layout.set_current(layout)

        # blocked signals until connections are attached lazily: set current is enough
        shift_map = {"Both": 0, "Left": 1, "Right": 2, "Off": 3}
        self.seg_shift.set_current(shift_map.get(self.cfg.get("ShiftToggle", "Both"), 0))
        self.seg_punct.set_current(1 if self.cfg.get("PunctuationStyle", "Fullwidth") == "Halfwidth" else 0)
        self.edit_toggle_key.setText(self.cfg.get("ToggleKey", ""))
        if hasattr(self, "shortcut_layout"):
            self._refresh_shortcuts()

        mode = self.cfg.get("ThemeMode", "System")
        if mode not in ("System", "Light", "Dark"):
            mode = "System"
        if hasattr(self, "chk_offline"):
            self.chk_offline.blockSignals(True)
            self.chk_offline.setChecked(self.cfg.get("OfflineMode", "True") != "False")
            self.chk_offline.blockSignals(False)
        for group_name in ("feature_checks", "fuzzy_checks"):
            checks = getattr(self, group_name, {})
            for key, cb in checks.items():
                cb.blockSignals(True)
                cb.setChecked(self.cfg.get(key, DEFAULT_RSTYPE.get(key, "False")) != "False")
                cb.blockSignals(False)
        if hasattr(self, "stepper_clip_days"):
            try:
                days = int(self.cfg.get("ClipboardRetentionDays", "7"))
            except ValueError:
                days = 7
            days = max(1, min(90, days))
            self.stepper_clip_days._value = days
            self.stepper_clip_days.lbl.setText(str(days))
            self.stepper_clip_days._update_buttons()
        if hasattr(self, "chk_fuzzy"):
            self.chk_fuzzy.blockSignals(True)
            self.chk_fuzzy.setChecked(self.cfg.get("Fuzzy", "True") != "False")
            self.chk_fuzzy.blockSignals(False)
            for cb in self.fuzzy_checks.values():
                cb.setEnabled(self.chk_fuzzy.isChecked())
        if mode == "System":
            dark = detect_system_dark()
            theme_idx = 0
        else:
            dark = mode == "Dark"
            theme_idx = 2 if dark else 1
        self.seg_theme.set_current(theme_idx)
        self.preview.dark = dark
        self.preview.update()

    def _refresh_learn_count(self):
        n = count_learned_words()
        self.lbl_learn.setText(f"已学习 {n} 个词" if n > 0 else "还没有学习记录")

    def _refresh_phrase_list(self):
        while self.phrase_layout.count():
            item = self.phrase_layout.takeAt(0)
            if item.widget():
                item.widget().deleteLater()
            elif item.layout():
                self._clear_layout(item.layout())
        items = load_phrases()
        self.lbl_phrase_count.setText(f"共 {len(items)} 条" if items else "")
        if not items:
            empty = QtWidgets.QLabel("还没有常用语，在上方输入编码和内容即可添加。")
            empty.setObjectName("emptyHint")
            empty.setAlignment(QtCore.Qt.AlignCenter)
            empty.setWordWrap(True)
            self.phrase_layout.addWidget(empty)
        else:
            for idx, (code, text, weight) in enumerate(items):
                self.phrase_layout.addWidget(self._phrase_row(idx, code, text, weight))
        self.phrase_layout.addStretch(1)

    def _clear_layout(self, lay):
        while lay.count():
            it = lay.takeAt(0)
            if it.widget():
                it.widget().deleteLater()
            elif it.layout():
                self._clear_layout(it.layout())

    def _phrase_row(self, idx, code, text, weight):
        row = QtWidgets.QFrame()
        row.setObjectName("phraseRow")
        lay = QtWidgets.QHBoxLayout(row)
        lay.setContentsMargins(12, 8, 10, 8)
        lay.setSpacing(10)
        pill = QtWidgets.QLabel(code)
        pill.setObjectName("codePill")
        txt = QtWidgets.QLabel(text)
        txt.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
        txt.setWordWrap(True)
        del_btn = QtWidgets.QPushButton("删除")
        del_btn.setObjectName("danger")
        del_btn.setFixedHeight(26)
        del_btn.setCursor(QtCore.Qt.PointingHandCursor)
        del_btn.clicked.connect(lambda _c, i=idx: self._on_delete_phrase(i))
        lay.addWidget(pill)
        lay.addWidget(txt, 1)
        lay.addWidget(del_btn)
        return row

    # ----- 回调 -----
    def _on_layout(self, idx):
        val = "Vertical" if idx == 1 else "Horizontal"
        self.cfg["CandidateLayout"] = val
        write_ini_keys(rstype_conf_path(), {"CandidateLayout": val})
        reload_addon("rstype")
        self._toast("已保存并生效")

    def _on_shift_toggle(self, idx):
        val = {0: "Both", 1: "Left", 2: "Right", 3: "Off"}.get(idx, "Both")
        self.cfg["ShiftToggle"] = val
        write_ini_keys(rstype_conf_path(), {"ShiftToggle": val})
        reload_addon("rstype")
        self._toast("已保存并生效")

    def _on_punctuation_style(self, idx):
        val = "Halfwidth" if idx == 1 else "Fullwidth"
        self.cfg["PunctuationStyle"] = val
        write_ini_keys(rstype_conf_path(), {"PunctuationStyle": val})
        reload_addon("rstype")
        self._toast("已保存并生效")

    def _on_toggle_key_changed(self):
        val = self.edit_toggle_key.text().strip()
        if val == self.cfg.get("ToggleKey", ""):
            return
        self.cfg["ToggleKey"] = val
        write_ini_keys(rstype_conf_path(), {"ToggleKey": val})
        reload_addon("rstype")
        self._toast("已保存自定义快捷键" if val else "已清空自定义快捷键")

    def _on_offline_mode_changed(self, state):
        val = "True" if state == QtCore.Qt.Checked else "False"
        self.cfg["OfflineMode"] = val
        write_ini_keys(rstype_conf_path(), {"OfflineMode": val})
        reload_addon("rstype")
        self._toast("已保存单机模式设置")

    def _on_toggle_flag(self, key, state):
        val = "True" if state == QtCore.Qt.Checked else "False"
        self.cfg[key] = val
        write_ini_keys(rstype_conf_path(), {key: val})
        reload_addon("rstype")
        self._toast("已保存并生效")

    def _on_clipboard_retention(self, value):
        self.cfg["ClipboardRetentionDays"] = str(value)
        write_ini_keys(rstype_conf_path(), {"ClipboardRetentionDays": str(value)})
        reload_addon("rstype")
        self._toast(f"剪贴板保留 {value} 天")

    def _on_clear_clipboard(self):
        path = data_dir() / "clipboard.tsv"
        try:
            if path.exists():
                path.unlink()
            img_dir = data_dir() / "clipboard-images"
            if img_dir.exists():
                shutil.rmtree(img_dir, ignore_errors=True)
        except OSError:
            pass
        reload_addon("rstype")
        self._toast("已清空剪贴板历史")

    def _on_fuzzy_enabled(self, state):
        val = "True" if state == QtCore.Qt.Checked else "False"
        self.cfg["Fuzzy"] = val
        write_ini_keys(rstype_conf_path(), {"Fuzzy": val})
        for cb in self.fuzzy_checks.values():
            cb.setEnabled(state == QtCore.Qt.Checked)
        reload_addon("rstype")
        self._toast("已保存并生效")

    def _on_theme_changed(self, idx):
        mode = {0: "System", 1: "Light", 2: "Dark"}.get(idx, "System")
        self.cfg["ThemeMode"] = mode
        write_ini_keys(rstype_conf_path(), {"ThemeMode": mode})
        dark = apply_theme_mode(mode)
        self.preview.dark = dark
        self.preview.update()
        reload_addon("classicui")
        self._toast("已保存并生效")

    def _on_clear_learning(self):
        n = count_learned_words()
        if n == 0:
            self._toast("没有学习记录需要清空")
            return
        ret = QtWidgets.QMessageBox.question(
            self, "清空学习记录",
            f"已学习 {n} 个词，清空后这些词会回到默认词频，确定继续？",
            QtWidgets.QMessageBox.Yes | QtWidgets.QMessageBox.No,
            QtWidgets.QMessageBox.No,
        )
        if ret != QtWidgets.QMessageBox.Yes:
            return
        try:
            user_model_path().unlink()
        except FileNotFoundError:
            pass
        except OSError as e:
            self._toast(f"清空失败：{e}")
            return
        reload_addon("rstype")
        self._refresh_learn_count()
        self._refresh_about()
        self._toast("学习记录已清空")

    def _on_add_phrase(self):
        code = self.edit_code.text().strip()
        text = self.edit_text.text().strip()
        if not code or not text:
            self._toast("编码和内容都不能为空")
            return
        if "\t" in code or "\n" in code:
            self._toast("编码不能包含制表符或换行")
            return
        items = load_phrases()
        items.append((code, text, 100))
        try:
            save_phrases(items)
        except OSError as e:
            self._toast(f"保存失败：{e}")
            return
        self.edit_code.clear()
        self.edit_text.clear()
        reload_addon("rstype")
        self._refresh_phrase_list()
        self._refresh_about()
        self._toast(f"已添加常用语「{text}」")

    def _on_delete_phrase(self, idx):
        items = load_phrases()
        if not (0 <= idx < len(items)):
            return
        code, text, _w = items.pop(idx)
        try:
            save_phrases(items)
        except OSError as e:
            self._toast(f"保存失败：{e}")
            return
        reload_addon("rstype")
        self._refresh_phrase_list()
        self._refresh_about()
        self._toast(f"已删除常用语「{text}」")

    def _refresh_advanced(self):
        self.cfg = load_settings()
        if hasattr(self, "chk_check_update"):
            self.chk_check_update.blockSignals(True)
            self.chk_check_update.setChecked(self.cfg.get("CheckUpdate", "False") != "False")
            self.chk_check_update.blockSignals(False)
        if hasattr(self, "edit_update_url"):
            self.edit_update_url.blockSignals(True)
            self.edit_update_url.setText(self.cfg.get("UpdateUrl", ""))
            self.edit_update_url.blockSignals(False)

    def _rstype_config_bin(self):
        exe_dir = Path(sys.argv[0]).resolve().parent if sys.argv and sys.argv[0] else None
        cands = []
        if exe_dir:
            cands.append(exe_dir / "rstype-config")
        cands += [Path.home() / ".local" / "bin" / "rstype-config", Path("/usr/bin/rstype-config"), Path("/usr/local/bin/rstype-config")]
        for c in cands:
            if c.exists():
                return c
        return None

    def _run_config_cmd(self, args, timeout=15):
        exe = self._rstype_config_bin()
        if exe is None:
            return False, "", "找不到 rstype-config 命令"
        try:
            out = subprocess.run([str(exe)] + list(args), capture_output=True, text=True, timeout=timeout)
            return out.returncode == 0, out.stdout.strip(), out.stderr.strip()
        except Exception as e:
            return False, "", str(e)

    def _on_export_config(self):
        default = str(Path.home() / f"rstype-backup-{time.strftime('%Y%m%d-%H%M')}.json")
        path, _ = QtWidgets.QFileDialog.getSaveFileName(self, "导出 RsType 配置", default, "RsType 备份 (*.json)")
        if not path:
            return
        try:
            bundle = export_config_bundle(path, self.chk_export_learning.isChecked())
        except OSError as e:
            self.lbl_backup_status.setText(f"导出失败：{e}")
            self._toast("导出失败")
            return
        n_phrases = len([l for l in bundle["phrases"].splitlines() if l.strip() and not l.startswith("#")])
        extra = "，含用户词频" if bundle["user_model"].strip() else ""
        self.lbl_backup_status.setText(f"已导出到 {path}（常用语 {n_phrases} 条{extra}）")
        self._toast("配置已导出")

    def _on_import_config(self):
        path, _ = QtWidgets.QFileDialog.getOpenFileName(self, "导入 RsType 配置", str(Path.home()), "RsType 备份 (*.json);;所有文件 (*)")
        if not path:
            return
        self._import_config_path(path)

    def _import_config_path(self, path):
        ret = QtWidgets.QMessageBox.question(
            self, "导入配置",
            "导入会覆盖当前设置、常用语和备份中包含的用户词频学习记录（原文件会保留 .bak 备份），确定继续？",
            QtWidgets.QMessageBox.Yes | QtWidgets.QMessageBox.No,
            QtWidgets.QMessageBox.No,
        )
        if ret != QtWidgets.QMessageBox.Yes:
            return
        try:
            info = import_config_bundle(path)
        except (OSError, ValueError, json.JSONDecodeError) as e:
            self.lbl_backup_status.setText(f"导入失败：{e}")
            self._toast("导入失败")
            return
        self.cfg = load_settings()
        self._sync_from_config()
        self._refresh_phrase_list()
        self._refresh_about()
        self._refresh_learn_count()
        self._refresh_advanced()
        reload_addon("rstype")
        reload_addon("classicui")
        extra = "，已恢复用户词频" if info.get("has_user_model") else ""
        self.lbl_backup_status.setText(f"已从 {path} 导入（常用语 {info.get('phrases', 0)} 条{extra}）")
        self._toast("配置已导入并生效")

    def _on_open_wizard(self):
        dlg = FirstRunWizard(self, reopened=True)
        dlg.exec_()
        self.cfg = load_settings()
        self._sync_from_config()
        self._refresh_about()
        self._refresh_advanced()

    def _on_update_url_changed(self):
        val = self.edit_update_url.text().strip()
        if val == self.cfg.get("UpdateUrl", ""):
            return
        self.cfg["UpdateUrl"] = val
        try:
            write_ini_keys(rstype_conf_path(), {"UpdateUrl": val})
        except OSError as e:
            self._toast(f"保存失败：{e}")
            return
        self._toast("更新源已保存")

    def _on_check_update(self):
        if self.cfg.get("OfflineMode", "True") != "False":
            self.lbl_update_status.setText("单机模式已开启：请先在“关于”页关闭单机模式后再检查更新")
            return
        self.lbl_update_status.setText("正在检查更新…")
        QtWidgets.QApplication.processEvents()
        ok, out, err = self._run_config_cmd(["check-update"])
        text = out or err or ("检查完成" if ok else "检查失败")
        self.lbl_update_status.setText(text.replace("\n", "  "))
        if err and not ok:
            QtWidgets.QMessageBox.information(self, "检查更新", text)
        elif out:
            QtWidgets.QMessageBox.information(self, "检查更新", out)

    def _on_run_doctor(self):
        ok, out, err = self._run_config_cmd(["doctor"], timeout=20)
        QtWidgets.QMessageBox.information(self, "环境自检", (out or err or "自检无输出")[:6000])

    def _on_export_logs(self):
        ok, out, err = self._run_config_cmd(["logs"], timeout=20)
        msg = out or err or "导出失败"
        self._toast("诊断日志已导出")
        QtWidgets.QMessageBox.information(self, "导出诊断日志", msg)

    def _on_reload_addons(self):
        ok, out, err = self._run_config_cmd(["reload"], timeout=10)
        self._toast("输入法配置已重新加载" if ok else "重新加载失败")

    def _on_reset_defaults(self):
        ret = QtWidgets.QMessageBox.question(
            self, "恢复默认设置",
            "将把 RsType 的配置项恢复为默认值（主题按跟随系统重新同步），不会删除常用语、学习记录和剪贴板历史。确定继续？",
            QtWidgets.QMessageBox.Yes | QtWidgets.QMessageBox.No,
            QtWidgets.QMessageBox.No,
        )
        if ret != QtWidgets.QMessageBox.Yes:
            return
        try:
            write_ini_keys(rstype_conf_path(), dict(DEFAULT_RSTYPE))
        except OSError as e:
            self._toast(f"恢复失败：{e}")
            return
        self.cfg = load_settings()
        apply_theme_mode(self.cfg.get("ThemeMode", "System"))
        self._sync_from_config()
        self._refresh_advanced()
        reload_addon("rstype")
        reload_addon("classicui")
        self._toast("已恢复默认设置")

    def _refresh_about(self):
        def set_row(key, main, sub):
            lbl, sub_lbl = self.about_rows[key]
            lbl.setText(main)
            sub_lbl.setText(sub)

        cfg_path = rstype_conf_path()
        set_row("config", str(cfg_path), "已创建" if cfg_path.exists() else "使用默认值（保存后创建）")
        lp = None
        for p in lexicon_candidates():
            if p.exists():
                lp = p
                break
        if lp:
            size_mb = lp.stat().st_size / (1024 * 1024)
            set_row("lexicon", str(lp), f"{size_mb:.1f} MB · 本地词库快照（雾凇拼音 + 腾讯词向量长尾词 + 语料词对）")
        else:
            set_row("lexicon", "未找到 lexicon.bin", "请先安装词库")
        pp = phrases_path()
        n_phrases = len(load_phrases())
        set_row("phrases", str(pp), f"{n_phrases} 条")
        up = user_model_path()
        set_row("user", str(up), f"已学习 {count_learned_words()} 个词")

    def _open_path(self, path):
        path = Path(path)
        path.mkdir(parents=True, exist_ok=True)
        QtGui.QDesktopServices.openUrl(QtCore.QUrl.fromLocalFile(str(path)))


class FirstRunWizard(QtWidgets.QDialog):
    """首次运行向导：环境检查 → 基础偏好 → 完成并加入 fcitx5 输入法列表。"""

    def __init__(self, parent=None, reopened=False):
        super().__init__(parent)
        self.setWindowTitle("RsType 首次运行向导")
        self.setObjectName("wizard")
        self.setWindowFlags(QtCore.Qt.Dialog | QtCore.Qt.FramelessWindowHint)
        self.setModal(True)
        self.resize(640, 520)
        self.setMinimumSize(620, 500)
        self.cfg = load_settings()
        self.reopened = reopened
        self._build_ui()
        self._sync_values()

    def _build_ui(self):
        root = QtWidgets.QVBoxLayout(self)
        root.setContentsMargins(28, 24, 28, 20)
        root.setSpacing(14)

        head = QtWidgets.QHBoxLayout()
        title_col = QtWidgets.QVBoxLayout()
        title_col.setSpacing(4)
        t = QtWidgets.QLabel("欢迎使用 RsType 输入法")
        t.setObjectName("wizardTitle")
        sub = QtWidgets.QLabel("几步完成基础设置：本地词库、无需联网、按你的习惯开始打字。")
        sub.setObjectName("wizardSub")
        sub.setWordWrap(True)
        title_col.addWidget(t)
        title_col.addWidget(sub)
        head.addLayout(title_col, 1)
        btn_close = QtWidgets.QPushButton("✕")
        btn_close.setObjectName("titleClose")
        btn_close.setFixedSize(28, 28)
        btn_close.setCursor(QtCore.Qt.PointingHandCursor)
        btn_close.setFocusPolicy(QtCore.Qt.NoFocus)
        btn_close.clicked.connect(lambda: self._finish(False))
        head.addWidget(btn_close, 0, QtCore.Qt.AlignTop)
        root.addLayout(head)

        self.stack = QtWidgets.QStackedWidget()
        root.addWidget(self.stack, 1)

        # 步骤 1：环境检查
        p1 = QtWidgets.QWidget()
        l1 = QtWidgets.QVBoxLayout(p1)
        l1.setContentsMargins(0, 4, 0, 0)
        l1.setSpacing(10)
        self.check_box = QtWidgets.QVBoxLayout()
        self.check_box.setSpacing(8)
        l1.addLayout(self.check_box)
        note = QtWidgets.QLabel("如果缺少词库或 fcitx5，请先运行安装脚本或参考设置窗口“关于”页中的路径。")
        note.setObjectName("hint")
        note.setWordWrap(True)
        l1.addWidget(note)
        l1.addStretch(1)
        self.stack.addWidget(p1)

        # 步骤 2：基础偏好
        p2 = QtWidgets.QWidget()
        l2 = QtWidgets.QVBoxLayout(p2)
        l2.setContentsMargins(0, 4, 0, 0)
        l2.setSpacing(14)
        card = QtWidgets.QFrame()
        card.setObjectName("card")
        cl = QtWidgets.QVBoxLayout(card)
        cl.setContentsMargins(20, 16, 20, 16)
        cl.setSpacing(12)
        self.wiz_theme = Segmented(["跟随系统", "浅色主题", "暗色主题"])
        self._wiz_row(cl, "候选窗主题", self.wiz_theme)
        self.wiz_layout = Segmented(["横排", "竖排"])
        self._wiz_row(cl, "候选排列", self.wiz_layout)
        self.wiz_punct = Segmented(["全角标点", "半角标点"])
        self._wiz_row(cl, "中文标点", self.wiz_punct)
        self.wiz_shift = Segmented(["左右 Shift", "仅左 Shift", "仅右 Shift", "关闭"])
        self._wiz_row(cl, "单按 Shift 切中英", self.wiz_shift)
        l2.addWidget(card)
        l2.addStretch(1)
        self.stack.addWidget(p2)

        # 步骤 3：完成
        p3 = QtWidgets.QWidget()
        l3 = QtWidgets.QVBoxLayout(p3)
        l3.setContentsMargins(0, 4, 0, 0)
        l3.setSpacing(12)
        self.wiz_summary = QtWidgets.QLabel("")
        self.wiz_summary.setObjectName("wizardSummary")
        self.wiz_summary.setWordWrap(True)
        l3.addWidget(self.wiz_summary)
        self.chk_add_profile = QtWidgets.QCheckBox("将 RsType 加入 fcitx5 输入法列表并设为默认")
        self.chk_add_profile.setChecked(True)
        self.chk_add_profile.setCursor(QtCore.Qt.PointingHandCursor)
        l3.addWidget(self.chk_add_profile)
        hint = QtWidgets.QLabel("下一步会写入设置并重载输入法；之后可随时在设置窗口中修改。")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        l3.addWidget(hint)
        l3.addStretch(1)
        self.stack.addWidget(p3)

        foot = QtWidgets.QHBoxLayout()
        self.btn_skip = QtWidgets.QPushButton("稍后设置")
        self.btn_skip.setObjectName("ghost")
        self.btn_skip.setCursor(QtCore.Qt.PointingHandCursor)
        self.btn_skip.clicked.connect(lambda: self._finish(False))
        self.btn_prev = QtWidgets.QPushButton("上一步")
        self.btn_prev.setObjectName("ghost")
        self.btn_prev.setCursor(QtCore.Qt.PointingHandCursor)
        self.btn_prev.clicked.connect(self._prev)
        self.btn_next = QtWidgets.QPushButton("下一步")
        self.btn_next.setObjectName("primary")
        self.btn_next.setCursor(QtCore.Qt.PointingHandCursor)
        self.btn_next.clicked.connect(self._next)
        self.lbl_step = QtWidgets.QLabel("1 / 3")
        self.lbl_step.setObjectName("hint")
        foot.addWidget(self.btn_skip)
        foot.addStretch(1)
        foot.addWidget(self.lbl_step)
        foot.addWidget(self.btn_prev)
        foot.addWidget(self.btn_next)
        root.addLayout(foot)
        self._render_checks()
        self._update_buttons()

    def _wiz_row(self, lay, title, control):
        row = QtWidgets.QHBoxLayout()
        row.setSpacing(16)
        lbl = QtWidgets.QLabel(title)
        lbl.setObjectName("rowTitle")
        row.addWidget(lbl)
        row.addStretch(1)
        row.addWidget(control)
        lay.addLayout(row)

    def _checks(self):
        out = []
        lex = next((p for p in lexicon_candidates() if p.exists()), None)
        if lex:
            out.append((True, f"词库已就绪：{lex}"))
        else:
            out.append((False, "未找到 lexicon.bin：请先安装词库到 ~/.local/share/rstype/"))
        bins = [Path.home() / ".local/bin/fcitx5", Path("/usr/local/bin/fcitx5"), Path("/usr/bin/fcitx5")]
        fc = next((p for p in bins if p.exists()), None) or (Path(shutil.which("fcitx5")) if shutil.which("fcitx5") else None)
        if fc:
            out.append((True, f"fcitx5 已找到：{fc}"))
        else:
            out.append((False, "未找到 fcitx5：请先安装 fcitx5 5.1.x"))
        theme = None
        for base in (Path.home() / ".local/share/fcitx5/themes", Path("/usr/share/fcitx5/themes")):
            if (base / "rstype").exists() and (base / "rstype-dark").exists():
                theme = base
                break
        if theme:
            out.append((True, f"候选窗浅色/暗色主题已就绪：{theme}"))
        else:
            out.append((False, "未找到 rstype / rstype-dark 主题：候选窗会回退为默认皮肤"))
        out.append((True, f"配置文件位置：{rstype_conf_path()}"))
        return out

    def _render_checks(self):
        while self.check_box.count():
            item = self.check_box.takeAt(0)
            if item.widget():
                item.widget().deleteLater()
        for ok, text in self._checks():
            lbl = QtWidgets.QLabel(("✓ " if ok else "! ") + text)
            lbl.setObjectName("checkOk" if ok else "checkWarn")
            lbl.setWordWrap(True)
            self.check_box.addWidget(lbl)

    def _sync_values(self):
        mode = self.cfg.get("ThemeMode", "System")
        self.wiz_theme.set_current({"System": 0, "Light": 1, "Dark": 2}.get(mode, 0))
        self.wiz_layout.set_current(1 if self.cfg.get("CandidateLayout", "Horizontal") == "Vertical" else 0)
        self.wiz_punct.set_current(1 if self.cfg.get("PunctuationStyle", "Fullwidth") == "Halfwidth" else 0)
        self.wiz_shift.set_current({"Both": 0, "Left": 1, "Right": 2, "Off": 3}.get(self.cfg.get("ShiftToggle", "Both"), 0))

    def _update_buttons(self):
        idx = self.stack.currentIndex()
        self.lbl_step.setText(f"{idx + 1} / 3")
        self.btn_prev.setEnabled(idx > 0)
        self.btn_prev.setVisible(idx > 0)
        self.btn_next.setText("完成并开始使用" if idx == 2 else "下一步")
        if idx == 2:
            theme = {0: "跟随系统", 1: "浅色", 2: "暗色"}.get(self.wiz_theme.current(), "跟随系统")
            layout = "竖排" if self.wiz_layout.current() == 1 else "横排"
            punct = "半角" if self.wiz_punct.current() == 1 else "全角"
            shift = ["左右 Shift", "仅左 Shift", "仅右 Shift", "关闭"][max(0, min(3, self.wiz_shift.current()))]
            self.wiz_summary.setText(
                f"即将应用：\n\n· 主题：{theme}\n· 候选排列：{layout}\n· 中文标点：{punct}\n· 单按 Shift 切中英：{shift}"
                + ("\n· 加入 fcitx5 输入法列表并设为默认" if self.chk_add_profile.isChecked() else "")
            )

    def _prev(self):
        if self.stack.currentIndex() > 0:
            self.stack.setCurrentIndex(self.stack.currentIndex() - 1)
            self._update_buttons()

    def _next(self):
        idx = self.stack.currentIndex()
        if idx < 2:
            self.stack.setCurrentIndex(idx + 1)
            self._update_buttons()
        else:
            self._finish(True)

    def _finish(self, apply_changes):
        if apply_changes:
            mode = {0: "System", 1: "Light", 2: "Dark"}.get(self.wiz_theme.current(), "System")
            layout = "Vertical" if self.wiz_layout.current() == 1 else "Horizontal"
            punct = "Halfwidth" if self.wiz_punct.current() == 1 else "Fullwidth"
            shift = {0: "Both", 1: "Left", 2: "Right", 3: "Off"}.get(self.wiz_shift.current(), "Both")
            try:
                write_ini_keys(rstype_conf_path(), {
                    "ThemeMode": mode,
                    "CandidateLayout": layout,
                    "PunctuationStyle": punct,
                    "ShiftToggle": shift,
                })
                apply_theme_mode(mode)
            except OSError as e:
                QtWidgets.QMessageBox.warning(self, "保存失败", f"写入配置失败：{e}")
                return
            exe = None
            for c in (Path(sys.argv[0]).resolve().parent / "rstype-config" if sys.argv and sys.argv[0] else None,
                      Path.home() / ".local/bin/rstype-config", Path("/usr/bin/rstype-config")):
                if c and c.exists():
                    exe = c
                    break
            if self.chk_add_profile.isChecked() and exe:
                try:
                    subprocess.run([str(exe), "setup", "--no-restart"], capture_output=True, text=True, timeout=20)
                except Exception:
                    pass
            reload_addon("rstype")
            reload_addon("classicui")
        mark_first_run_done()
        self.accept()

    def closeEvent(self, event):
        mark_first_run_done()
        super().closeEvent(event)


class GreenCheckStyle(QtWidgets.QProxyStyle):
    """复选框指示器统一使用微信绿 #07C160（避免系统默认蓝色强调色与界面其他位置不一致）。"""

    def __init__(self):
        super().__init__(QtWidgets.QStyleFactory.create("Fusion"))

    def drawPrimitive(self, element, option, painter, widget=None):
        if element == QtWidgets.QStyle.PE_IndicatorCheckBox:
            painter.save()
            painter.setRenderHint(QtGui.QPainter.Antialiasing, True)
            rect = QtCore.QRectF(option.rect).adjusted(0.5, 0.5, -0.5, -0.5)
            enabled = bool(option.state & QtWidgets.QStyle.State_Enabled)
            checked = bool(option.state & QtWidgets.QStyle.State_On)
            hover = bool(option.state & QtWidgets.QStyle.State_MouseOver)
            if checked:
                fill = QtGui.QColor("#07C160" if enabled else "#A7E8C3")
                painter.setPen(QtCore.Qt.NoPen)
                painter.setBrush(fill)
                painter.drawRoundedRect(rect, 4, 4)
                pen = QtGui.QPen(QtGui.QColor("#FFFFFF"), 1.8)
                pen.setCapStyle(QtCore.Qt.RoundCap)
                pen.setJoinStyle(QtCore.Qt.RoundJoin)
                painter.setPen(pen)
                painter.setBrush(QtCore.Qt.NoBrush)
                x, y, w, h = rect.x(), rect.y(), rect.width(), rect.height()
                path = QtGui.QPainterPath()
                path.moveTo(x + w * 0.24, y + h * 0.52)
                path.lineTo(x + w * 0.42, y + h * 0.70)
                path.lineTo(x + w * 0.77, y + h * 0.32)
                painter.drawPath(path)
            else:
                painter.setPen(QtGui.QPen(
                    QtGui.QColor("#07C160" if hover else "#C9CDD4"), 1.4))
                painter.setBrush(QtGui.QColor("#FFFFFF"))
                painter.drawRoundedRect(rect, 4, 4)
            painter.restore()
            return
        super().drawPrimitive(element, option, painter, widget)


def main():
    argv = sys.argv[1:]
    if "--export-config" in argv:
        i = argv.index("--export-config")
        if i + 1 >= len(argv):
            print("用法: rstype-settings --export-config <文件.json> [--no-learning]", file=sys.stderr)
            return 2
        path = argv[i + 1]
        try:
            bundle = export_config_bundle(path, "--no-learning" not in argv)
        except OSError as e:
            print(f"导出失败: {e}", file=sys.stderr)
            return 1
        print(f"已导出配置: {path}（常用语 {len([l for l in bundle['phrases'].splitlines() if l.strip()])} 条"
              f"{'，含用户词频' if bundle['user_model'].strip() else ''}）")
        return 0
    if "--import-config" in argv:
        i = argv.index("--import-config")
        if i + 1 >= len(argv):
            print("用法: rstype-settings --import-config <文件.json>", file=sys.stderr)
            return 2
        path = argv[i + 1]
        try:
            info = import_config_bundle(path)
        except (OSError, ValueError, json.JSONDecodeError) as e:
            print(f"导入失败: {e}", file=sys.stderr)
            return 1
        print(f"已导入配置: {path}（常用语 {info.get('phrases', 0)} 条"
              f"{'，含用户词频' if info.get('has_user_model') else ''}）")
        return 0
    app = QtWidgets.QApplication(sys.argv)
    app.setApplicationName("RsType 设置")
    app.setStyle(GreenCheckStyle())
    app.setStyleSheet(STYLE_SHEET)
    # 高 DPI（Kylin 桌面常见 2x 缩放）
    w = SettingsWindow()
    # 居中到鼠标所在屏幕（没有则主屏）的可用区域
    screen = app.screenAt(QtGui.QCursor.pos()) or app.primaryScreen()
    if screen is not None:
        geo = screen.availableGeometry()
        w.move(geo.center().x() - w.width() // 2, geo.center().y() - w.height() // 2)
    w.show()
    show_wizard = ("--wizard" in argv) or (
        os.environ.get("RSTYPE_SKIP_WIZARD") != "1" and is_first_run()
    )
    if show_wizard:
        def run_wizard():
            dlg = FirstRunWizard(w, reopened=not is_first_run())
            dlg.exec_()
            w.cfg = load_settings()
            w._sync_from_config()
            w._refresh_about()
            w._refresh_advanced()
        QtCore.QTimer.singleShot(0, run_wizard)
    return app.exec_()


if __name__ == "__main__":
    QtCore.QCoreApplication.setAttribute(QtCore.Qt.AA_EnableHighDpiScaling, True)
    QtCore.QCoreApplication.setAttribute(QtCore.Qt.AA_UseHighDpiPixmaps, True)
    sys.exit(main())
