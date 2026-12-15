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

NAV_ITEMS = [("input", "输入"), ("appearance", "外观"),
             ("phrases", "常用语"), ("about", "关于")]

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
        self.pages.addWidget(self._build_appearance_page())
        self.pages.addWidget(self._build_phrases_page())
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
                                "· 选词 1–9 · 翻页 - = / ↑ ↓ / Tab · Esc 取消 · [ ] 取首尾字 · Ctrl+Delete 忘词\n"
                                "· v 工具栏（数字选分类）· v=1+2*3 计算器 · Super+. 表情 · 上屏后 Tab 联想")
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
        elif idx == 2:
            self._refresh_phrase_list()
        elif idx == 3:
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
    return app.exec_()


if __name__ == "__main__":
    QtCore.QCoreApplication.setAttribute(QtCore.Qt.AA_EnableHighDpiScaling, True)
    QtCore.QCoreApplication.setAttribute(QtCore.Qt.AA_UseHighDpiPixmaps, True)
    sys.exit(main())
