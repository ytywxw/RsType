#!/usr/bin/python3
# -*- coding: utf-8 -*-
"""RsType 设置窗口（PyQt5，简约风格）。

- 配置文件：~/.config/rstype/rstype.conf（只改动本窗口管理的键，其余行原样保留；
  首次运行时若新路径不存在而旧路径 ~/.config/fcitx5/conf/rstype.conf 存在，会自动原样迁移）
- 常用语：~/.local/share/rstype/phrases.tsv（编码<TAB>文本<TAB>权重）
- 保存后通过平台适配层 `rstype-config ime reload <addon>` 立即生效（不直接调用 fcitx5 D-Bus）

为什么不使用 Slint：Slint 在 X11（winit 后端）下没有 XIM/输入法客户端支持，
常用语里的中文无法用输入法输入；系统自带的 PyQt5 可以通过 fcitx 的 Qt 输入法模块
正常输入中文，且无需额外编译依赖。
"""
import json
import os
import re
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


def cache_dir():
    return _xdg("XDG_CACHE_HOME", ".cache") / "rstype"


def update_state_path():
    return cache_dir() / "update-state.json"


def load_update_state():
    """读取后台/设置窗口共用的更新检查缓存（由 rstype-config 写入）。"""
    try:
        data = json.loads(update_state_path().read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except Exception:
        return {}


def parse_version(v):
    """把语义化版本转成可比较的整数元组（与 rstype-config 的 compare_versions 一致）。"""
    core = str(v or "").strip().lstrip("vV").split("-")[0].split("+")[0]
    parts = []
    for piece in core.split("."):
        try:
            parts.append(int(piece))
        except ValueError:
            parts.append(0)
    while len(parts) < 3:
        parts.append(0)
    return tuple(parts[:4])


def is_newer_version(candidate, current=None):
    """candidate 是否比当前版本新。"""
    return parse_version(candidate) > parse_version(current if current is not None else __version__)


def load_valid_update_state():
    """读取可展示的更新缓存。

    只信任来自网络更新源（http/https）且版本严格高于当前版本的缓存；
    本地测试源（file://）、旧格式缓存或已经升级后的历史残留一律忽略，
    避免打开设置时凭空出现「下载并安装」。
    """
    state = load_update_state()
    if not state:
        return {}
    source = str(state.get("source") or "").strip()
    if not source.startswith(("http://", "https://")):
        return {}
    version = str(state.get("version") or "").strip()
    if version and not is_newer_version(version):
        return {}
    return state


def rstype_conf_path():
    """RsType 自有配置规范路径（RF-03：从 fcitx5 配置目录独立）。"""
    return config_dir() / "rstype" / "rstype.conf"


def legacy_rstype_conf_path():
    """旧版配置文件路径：仅作为首次运行只读迁移来源，不删除。"""
    return config_dir() / "fcitx5" / "conf" / "rstype.conf"


def ensure_conf_migrated():
    """新配置不存在而旧配置存在时，原样复制到新路径（保留未知键/注释/废弃键，不动旧文件）。"""
    new = rstype_conf_path()
    if new.exists():
        return False
    legacy = legacy_rstype_conf_path()
    try:
        text = legacy.read_text(encoding="utf-8")
    except OSError:
        return False
    try:
        atomic_write_text(new, text)
        return True
    except OSError:
        return False


def rstype_config_bin():
    """定位 rstype-config（平台适配层入口），找不到时返回 None。"""
    env = os.environ.get("RSTYPE_CONFIG_BIN")
    here = Path(__file__).resolve().parent
    cands = []
    if env:
        cands.append(Path(env))
    cands.extend([
        here / "rstype-config",
        here.parent / "target" / "release" / "rstype-config",
        Path.home() / ".local" / "bin" / "rstype-config",
        Path("/usr/local/bin/rstype-config"),
        Path("/usr/bin/rstype-config"),
    ])
    for c in cands:
        try:
            if c.is_file() and os.access(c, os.X_OK):
                return c
        except OSError:
            continue
    return None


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


def app_icon_candidates():
    """应用图标查找顺序：环境变量 → 源码树 → 安装前缀 → 用户/系统图标主题。"""
    here = Path(__file__).resolve().parent
    out = []
    env = os.environ.get("RSTYPE_ICON")
    if env:
        out.append(Path(env))
    out.append(here.parent / "addon" / "data" / "rstype.svg")
    out.append(here.parent.parent / "share" / "icons" / "hicolor" / "scalable" / "apps" / "rstype.svg")
    out.append(Path.home() / ".local" / "share" / "icons" / "hicolor" / "scalable" / "apps" / "rstype.svg")
    out.append(Path("/usr/share/icons/hicolor/scalable/apps/rstype.svg"))
    out.append(here.parent.parent / "assets" / "logo" / "rstype-logo.svg")
    out.append(here.parent / "assets" / "logo" / "rstype-logo.svg")
    return out


def app_icon_path():
    for path in app_icon_candidates():
        if path.is_file():
            return path
    return None


def app_icon():
    """返回应用图标（无可用图标文件时返回空 QIcon）。"""
    path = app_icon_path()
    return QtGui.QIcon(str(path)) if path else QtGui.QIcon()


# ---------------------------------------------------------------------------
# 配色（唯一来源：themes/palette.json）
#
# 候选窗主题（themes/rstype*）、主题生成脚本（themes/gen_theme_assets.py）、
# 应用图标（addon/data/rstype.svg）与设置界面都从同一份 palette.json 取色：
#   - 修改配色：编辑 themes/palette.json，再运行
#     `python3 themes/gen_theme_assets.py` 重新生成候选窗主题与图标；
#   - 设置界面运行时直接读取 palette.json 并按主题注入 QSS / 自绘控件，
#     新增主题只需在 palette.json 的 themes 中增加一个主题条目。
# ---------------------------------------------------------------------------

_TOKEN_RE = re.compile(r"@\{([a-z0-9_]+)\}")
_PALETTE = None
_APP_DARK = False
# 兜底配色：仅在 palette.json 缺失/损坏时使用，正常安装不会走到这里。
_FALLBACK_COLORS = {
    "accent": "#03A9F4",
    "accent_on": "#FFFFFF",
    "window_bg": "#F5F6F7",
    "card_bg": "#FFFFFF",
    "text": "#1F2329",
    "text_secondary": "#4E5969",
    "text_muted": "#86909C",
}


def palette_candidates():
    """palette.json 查找顺序：环境变量 → 源码树 → 安装前缀 → 用户/系统数据目录。"""
    out = []
    env = os.environ.get("RSTYPE_PALETTE")
    if env:
        out.append(Path(env))
    here = Path(__file__).resolve()
    out.append(here.parent.parent / "themes" / "palette.json")
    out.append(here.parent.parent / "share" / "rstype" / "palette.json")
    out.append(data_dir() / "palette.json")
    out.append(Path("/usr/share/rstype/palette.json"))
    return out


def _resolve_palette_colors(colors):
    """展开主题内的 @token 引用（如 candidate_highlight -> @accent）。"""
    out = dict(colors)
    for key, value in list(out.items()):
        seen = {key}
        while isinstance(value, str) and value.startswith("@"):
            ref = value[1:]
            if ref in seen or ref not in out:
                break
            seen.add(ref)
            value = out[ref]
        out[key] = value
    return out


def load_palette():
    """读取并缓存配色表（含所有主题）。"""
    global _PALETTE
    if _PALETTE is not None:
        return _PALETTE
    for path in palette_candidates():
        try:
            raw = json.loads(Path(path).read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        themes = raw.get("themes") if isinstance(raw, dict) else None
        if not isinstance(themes, dict) or not themes:
            continue
        for theme in themes.values():
            colors = theme.get("colors") if isinstance(theme, dict) else None
            if isinstance(colors, dict):
                theme["colors"] = _resolve_palette_colors(colors)
        _PALETTE = raw
        return _PALETTE
    light = dict(_FALLBACK_COLORS)
    dark = dict(_FALLBACK_COLORS)
    dark.update({
        "window_bg": "#17181A",
        "card_bg": "#232428",
        "text": "#E6E7EA",
        "text_secondary": "#B8BCC4",
        "text_muted": "#9AA0A6",
        "accent_text": "#38BDF8",
    })
    _PALETTE = {
        "default_theme": "light",
        "dark_theme": "dark",
        "themes": {"light": {"colors": light}, "dark": {"colors": dark}},
    }
    return _PALETTE


def theme_name(dark=None):
    """当前（或指定深浅）对应的主题名（palette.json themes 中的键）。"""
    if dark is None:
        dark = _APP_DARK
    pal = load_palette()
    return pal.get("dark_theme", "dark") if dark else pal.get("default_theme", "light")


def theme_colors(dark=None):
    """返回当前（或指定深浅）主题的颜色 token 表。"""
    pal = load_palette()
    themes = pal.get("themes", {})
    name = theme_name(dark)
    theme = themes.get(name) or themes.get("light") or next(iter(themes.values()))
    return theme.get("colors", {})


def color(token, dark=None):
    """取主题 token 的值（颜色为十六进制字符串，阴影透明度等为数字；缺失时兜底不抛异常）。"""
    value = theme_colors(dark).get(token)
    if value is None or value == "":
        value = _FALLBACK_COLORS.get(token)
    if value is None or value == "":
        return "#808080"
    return value


# ---------------------------------------------------------------------------
# INI 键值读写（尽量保留注释与其他未知键）
# ---------------------------------------------------------------------------

# 已移除/废弃的配置键：写回时不再生效，恢复默认设置时清理。
OBSOLETE_RSTYPE_KEYS = ("PageSize", "CandidateLayout", "OfflineMode", "ToggleKey")

# 配置文件头部说明（与 crates/rstype-config/src/lib.rs 的 to_ini 保持一致）
RSTYPE_CONF_HEADER = (
    "# RsType 配置文件（由 RsType 设置窗口或手动编辑）\n"
    "# 开关只认 True / False；改完保存后立即生效。\n\n"
)

DEFAULT_RSTYPE = {
    "ShiftToggle": "Both",
    "PunctuationStyle": "Fullwidth",
    "ThemeMode": "System",
    "CheckUpdate": "True",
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
        lines = RSTYPE_CONF_HEADER.splitlines()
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


def remove_ini_keys(path, keys):
    """删除指定配置键（保留注释与其他键）；文件不存在时忽略。"""
    path = Path(path)
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError:
        return
    keep = []
    changed = False
    for line in lines:
        s = line.strip()
        if s and not s.startswith("#") and not s.startswith("[") and "=" in s:
            if s.split("=", 1)[0].strip() in keys:
                changed = True
                continue
        keep.append(line)
    if changed:
        tmp = path.with_name(path.name + ".tmp")
        tmp.write_text("\n".join(keep) + "\n", encoding="utf-8")
        os.replace(tmp, path)


def default_rstype_conf_text():
    return RSTYPE_CONF_HEADER + "\n".join(f"{k}={v}" for k, v in DEFAULT_RSTYPE.items()) + "\n"


def load_settings():
    ensure_conf_migrated()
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
    return (
        not first_run_marker().exists()
        and not rstype_conf_path().exists()
        and not legacy_rstype_conf_path().exists()
    )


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
        conf_text = default_rstype_conf_text()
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


def _gsettings_get(schema, key):
    try:
        out = subprocess.run(["gsettings", "get", schema, key],
                             capture_output=True, text=True, timeout=1.0)
    except Exception:
        return ""
    if out.returncode != 0:
        return ""
    return out.stdout.strip().lower()


def detect_system_dark():
    """检测桌面当前是否为深色外观。

    Kylin V10/V11：读取 org.ukui.style style-name 与 ukui-settings-daemon 的 dark-mode；
    GNOME 系：color-scheme / gtk-theme；最后再用 xdg-desktop-portal 的 color-scheme 兜底。
    """
    if _gsettings_get("org.ukui.SettingsDaemon.plugins.color", "dark-mode") == "true":
        return True
    for schema, key in (
        ("org.ukui.style", "style-name"),
        ("org.ukui.style", "widget-theme-name"),
        ("org.mate.interface", "gtk-theme"),
        ("org.gnome.desktop.interface", "gtk-theme"),
    ):
        val = _gsettings_get(schema, key)
        if val and any(k in val for k in ("dark", "black", "night", "暗")):
            return True
    cs = _gsettings_get("org.gnome.desktop.interface", "color-scheme")
    if "prefer-dark" in cs:
        return True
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
    """通过平台适配层写入 classicui 主题配置（跟随系统时交给 UseDarkTheme 自动切换）。"""
    exe = rstype_config_bin()
    if mode == "System":
        dark = detect_system_dark()
    else:
        dark = mode == "Dark"
    if exe is None:
        return dark
    try:
        out = subprocess.run([str(exe), "ime", "theme", mode],
                             capture_output=True, text=True, timeout=3)
        if out.returncode == 0:
            for line in out.stdout.splitlines():
                if line.startswith("dark=") and mode != "System":
                    return line.split("=", 1)[1].strip() == "true"
    except Exception:
        pass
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


def load_user_entries():
    """读取 user.tsv，返回 [{word, weight, last, code, pending, hits}]（按权重排序）。"""
    try:
        text = user_model_path().read_text(encoding="utf-8")
    except OSError:
        return []
    out = []
    for line in text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 2 or not parts[0]:
            continue
        word = parts[0]
        try:
            weight = float(parts[1])
        except ValueError:
            weight = 0.0
        try:
            last = int(parts[2]) if len(parts) > 2 and parts[2].strip() else 0
        except ValueError:
            last = 0
        code = parts[3].strip() if len(parts) > 3 else ""
        flag = parts[4].strip() if len(parts) > 4 else ""
        pending = flag.startswith("p") and flag[1:].isdigit()
        hits = int(flag[1:]) if pending else 0
        out.append({
            "word": word, "weight": weight, "last": last, "code": code,
            "pending": pending, "hits": hits,
        })
    out.sort(key=lambda e: (e["pending"], -e["weight"], e["word"]))
    return out


def save_user_entries(entries):
    """按 engine 识别的 TSV 格式写回 user.tsv（待确认条目保留 pN 标记）。"""
    lines = []
    for e in entries:
        if e["pending"]:
            lines.append(f"{e['word']}\t0.000\t{e['last']}\t{e['code']}\tp{e['hits']}")
        elif e["code"]:
            lines.append(f"{e['word']}\t{e['weight']:.3f}\t{e['last']}\t{e['code']}")
        else:
            lines.append(f"{e['word']}\t{e['weight']:.3f}\t{e['last']}")
    atomic_write_text(user_model_path(), ("\n".join(lines) + "\n") if lines else "")


def count_learned_words():
    return sum(1 for e in load_user_entries() if not e["pending"])


def count_pending_words():
    return sum(1 for e in load_user_entries() if e["pending"])


# ---------------------------------------------------------------------------
# 平台适配层（经 rstype-config ime ...，不再直接调用 fcitx5 D-Bus）
# ---------------------------------------------------------------------------

def reload_addon(name="rstype"):
    exe = rstype_config_bin()
    if exe is None:
        return False
    try:
        p = subprocess.run([str(exe), "ime", "reload", name],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=1.5)
        return p.returncode == 0
    except Exception:
        return False


def reload_addon_async(name="rstype"):
    """后台重载插件配置，不阻塞界面（删除词条等高频操作）。"""
    exe = rstype_config_bin()
    if exe is None:
        return False
    try:
        subprocess.Popen(
            [str(exe), "ime", "reload", name],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        return True
    except Exception:
        return False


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
    """候选条外观预览：按 classicui 实际渲染参数（1x 主题边距/圆角/字号）绘制，
    使预览看到的卡片、选中胶囊、序号弱化、候选间距与右侧翻页箭头和真实候选窗一致。"""

    # 与 themes/gen_theme_assets.py 的 1x 主题几何保持一致：
    # 卡片圆角 10、高亮圆角 6、文本左右边距 6、卡片内水平留白 4、箭头 14×14。
    _PAD_X = 4
    _TEXT_MARGIN_X = 6
    _ARROW = 14
    _CARD_H = 42
    _PILL_H = 34
    _CARD_RADIUS = 10
    _PILL_RADIUS = 6
    _CANDIDATES = [
        ("1 ", "的"), ("2 ", "到"), ("3 ", "道"), ("4 ", "都"), ("5 ", "点"),
        ("6 ", "对"), ("7 ", "等"), ("8 ", "待"), ("9 ", "打"),
    ]

    def __init__(self, parent=None):
        super().__init__(parent)
        self.dark = False
        self.setFixedHeight(104)

    def _shadow_rect(self, p, x, y, w, h, radius, dy, spread, alpha):
        if alpha <= 0:
            return
        p.setPen(QtCore.Qt.NoPen)
        p.setBrush(QtGui.QColor(0, 0, 0, alpha))
        p.drawRoundedRect(QtCore.QRectF(x - spread, y - spread + dy,
                                        w + 2 * spread, h + 2 * spread),
                          radius + spread, radius + spread)

    def _draw_arrow(self, p, cx, cy, left, alpha, rgb):
        color = QtGui.QColor(rgb)
        color.setAlphaF(max(0.0, min(1.0, alpha)))
        pen = QtGui.QPen(color, 1.6)
        pen.setCapStyle(QtCore.Qt.RoundCap)
        pen.setJoinStyle(QtCore.Qt.RoundJoin)
        p.setPen(pen)
        p.setBrush(QtCore.Qt.NoBrush)
        # 与 make_arrow() 的 28×28 折线坐标按 0.5 缩放到 14×14
        pts = [(5.25, 3.75), (9.25, 7.0), (5.25, 10.25)]
        if left:
            pts = [(self._ARROW - px, py) for px, py in pts]
        path = QtGui.QPainterPath()
        path.moveTo(cx - self._ARROW / 2 + pts[0][0],
                    cy - self._ARROW / 2 + pts[0][1])
        for px, py in pts[1:]:
            path.lineTo(cx - self._ARROW / 2 + px, cy - self._ARROW / 2 + py)
        p.drawPath(path)

    def paintEvent(self, _event):
        p = QtGui.QPainter(self)
        p.setRenderHint(QtGui.QPainter.Antialiasing, True)
        w = self.width()
        h = self.height()

        # 预览底板
        p.setPen(QtCore.Qt.NoPen)
        p.setBrush(QtGui.QColor(color("preview_bg", self.dark)))
        p.drawRoundedRect(0, 0, w, h, 10, 10)

        card_w = min(max(w - 56, 280), 500)
        card_h = self._CARD_H
        x = (w - card_w) / 2.0
        y = (h - card_h) / 2.0

        # 柔和阴影（候选窗主题的层叠投影）
        shadow_alpha = float(color("candidate_shadow_alpha", self.dark) or 0.0)
        for dy, spread, factor in ((2, 0, 0.45), (3, 2, 0.22), (4, 4, 0.10)):
            self._shadow_rect(p, x, y, card_w, card_h, self._CARD_RADIUS,
                              dy, spread, int(255 * shadow_alpha * factor))

        # 卡片
        p.setPen(QtGui.QPen(QtGui.QColor(color("candidate_border", self.dark)), 1))
        p.setBrush(QtGui.QColor(color("candidate_bg", self.dark)))
        p.drawRoundedRect(QtCore.QRectF(x, y, card_w, card_h),
                          self._CARD_RADIUS, self._CARD_RADIUS)

        # 字体：与 classicui 的 Noto Sans CJK SC 11pt 完全一致
        font = QtGui.QFont("Noto Sans CJK SC")
        font.setPointSizeF(11)
        p.setFont(font)
        fm = QtGui.QFontMetricsF(font)

        text_color = QtGui.QColor(color("candidate_text", self.dark))
        highlight_bg = QtGui.QColor(color("candidate_highlight", self.dark))
        highlight_fg = QtGui.QColor(color("candidate_highlight_text", self.dark))

        # 横向布局：与 classicui 相同——总宽固定，扣掉箭头后把剩余空间均分给各候选
        pad = self._PAD_X
        arrow_reserve = self._ARROW * 2
        avail = card_w - pad * 2 - arrow_reserve
        extra_w = self._TEXT_MARGIN_X * 2
        widths = []
        natural = 0.0
        for label, text in self._CANDIDATES:
            lw = fm.horizontalAdvance(label)
            cw = fm.horizontalAdvance(text)
            widths.append((lw, cw))
            natural += lw + cw + extra_w
        gap = max(0.0, (avail - natural) / len(self._CANDIDATES))

        pill_y = y + (card_h - self._PILL_H) / 2.0
        slot_x = x + pad
        for idx, ((label, text), (lw, cw)) in enumerate(zip(self._CANDIDATES, widths)):
            selected = idx == 0
            if selected:
                p.setPen(QtCore.Qt.NoPen)
                p.setBrush(highlight_bg)
                pill_w = lw + cw + extra_w
                p.drawRoundedRect(QtCore.QRectF(slot_x, pill_y, pill_w, self._PILL_H),
                                  self._PILL_RADIUS, self._PILL_RADIUS)
            text_x = slot_x + self._TEXT_MARGIN_X
            label_rect = QtCore.QRectF(text_x, y, lw + 2, card_h)
            cand_rect = QtCore.QRectF(text_x + lw, y, cw + 2, card_h)
            if selected:
                p.setPen(highlight_fg)
            else:
                dim = QtGui.QColor(text_color)
                dim.setAlphaF(0.5)  # 与 classicui 候选序号 dim 半透明一致
                p.setPen(dim)
            p.drawText(label_rect, QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, label)
            p.setPen(highlight_fg if selected else text_color)
            p.drawText(cand_rect, QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, text)
            slot_x += lw + cw + extra_w + gap

        # 右侧翻页箭头（首页：上一页弱化、下一页正常，与真实候选窗一致）
        arrow_rgb = color("candidate_arrow", self.dark)
        cy = y + card_h / 2.0
        next_cx = x + card_w - pad - self._ARROW / 2.0
        prev_cx = next_cx - self._ARROW
        self._draw_arrow(p, prev_cx, cy, True, 0.35, arrow_rgb)
        self._draw_arrow(p, next_cx, cy, False, 0.85, arrow_rgb)
        p.end()


# ---------------------------------------------------------------------------
# 自绘通用组件（圆角窗框、标题栏、按钮、卡片）
# ---------------------------------------------------------------------------

def apply_round_mask(widget, radius=12):
    """给无边框窗口应用圆角形状遮罩，避免 X11 透明背景产生残影。"""
    path = QtGui.QPainterPath()
    path.addRoundedRect(QtCore.QRectF(widget.rect()), radius, radius)
    widget.setMask(QtGui.QRegion(path.toFillPolygon().toPolygon()))


def make_title_close(slot, parent=None, tip="关闭"):
    """标题右上角关闭按钮（自绘窗口统一尺寸、样式与悬浮效果）。"""
    btn = QtWidgets.QPushButton("✕", parent)
    btn.setObjectName("titleClose")
    btn.setFixedSize(28, 28)
    btn.setCursor(QtCore.Qt.PointingHandCursor)
    btn.setFocusPolicy(QtCore.Qt.NoFocus)
    btn.setToolTip(tip)
    btn.clicked.connect(slot)
    return btn


def make_button(text, kind="ghost", slot=None, parent=None):
    """统一样式的按钮：primary / ghost / danger。"""
    btn = QtWidgets.QPushButton(text, parent)
    btn.setObjectName(kind)
    btn.setCursor(QtCore.Qt.PointingHandCursor)
    btn.setFocusPolicy(QtCore.Qt.NoFocus)
    if slot is not None:
        btn.clicked.connect(slot)
    return btn


def make_card(parent=None, margins=(20, 16, 20, 16), spacing=12):
    """统一卡片容器，返回 (QFrame, QVBoxLayout)。"""
    card = QtWidgets.QFrame(parent)
    card.setObjectName("card")
    lay = QtWidgets.QVBoxLayout(card)
    lay.setContentsMargins(*margins)
    lay.setSpacing(spacing)
    return card, lay


class FramedDialog(QtWidgets.QDialog):
    """自绘弹窗基类：无边框圆角、标准「标题 + 关闭」标题行、顶部拖动区。"""

    DRAG_TOP = 56

    def __init__(self, parent=None, title="", object_name="resultDialog", spacing=12):
        super().__init__(parent)
        self.setWindowTitle(title)
        self.setObjectName(object_name)
        self.setWindowFlags(QtCore.Qt.Dialog | QtCore.Qt.FramelessWindowHint)
        self.setModal(True)
        self._drag_offset = None
        self.root_layout = QtWidgets.QVBoxLayout(self)
        self.root_layout.setContentsMargins(22, 16, 22, 16)
        self.root_layout.setSpacing(spacing)

    def add_header(self, title, on_close=None):
        """添加标准标题行：左侧标题 + 右侧关闭按钮。"""
        head = QtWidgets.QHBoxLayout()
        head.setSpacing(8)
        t = QtWidgets.QLabel(title)
        t.setObjectName("dialogTitle")
        head.addWidget(t, 1, QtCore.Qt.AlignVCenter)
        self.btn_close_title = make_title_close(on_close or self.reject, self)
        head.addWidget(self.btn_close_title, 0, QtCore.Qt.AlignVCenter)
        self.root_layout.addLayout(head)
        return head

    def _update_round_mask(self):
        apply_round_mask(self)

    def resizeEvent(self, event):
        super().resizeEvent(event)
        self._update_round_mask()

    def mousePressEvent(self, event):
        if event.button() == QtCore.Qt.LeftButton and event.pos().y() <= self.DRAG_TOP:
            self._drag_offset = event.globalPos() - self.frameGeometry().topLeft()
            event.accept()
            return
        super().mousePressEvent(event)

    def mouseMoveEvent(self, event):
        if self._drag_offset is not None and (event.buttons() & QtCore.Qt.LeftButton):
            self.move(event.globalPos() - self._drag_offset)
            event.accept()
            return
        super().mouseMoveEvent(event)

    def mouseReleaseEvent(self, event):
        self._drag_offset = None
        super().mouseReleaseEvent(event)


# ---------------------------------------------------------------------------
# 主窗口
# ---------------------------------------------------------------------------

class LexiconListModel(QtCore.QAbstractListModel):
    """个人词库列表模型：数据直接放模型里，避免上千行控件重建卡顿。"""

    def __init__(self, parent=None):
        super().__init__(parent)
        self._entries = []

    def set_entries(self, entries):
        self.beginResetModel()
        self._entries = list(entries)
        self.endResetModel()

    def rowCount(self, parent=QtCore.QModelIndex()):
        return 0 if parent.isValid() else len(self._entries)

    def data(self, index, role=QtCore.Qt.DisplayRole):
        if not index.isValid() or not (0 <= index.row() < len(self._entries)):
            return None
        if role == QtCore.Qt.UserRole:
            return self._entries[index.row()]
        if role == QtCore.Qt.SizeHintRole:
            return QtCore.QSize(120, 44)
        return None


class LexiconDelegate(QtWidgets.QStyledItemDelegate):
    """个人词库列表的自绘行：词条 + 编码徽标 + 权重 + 删除按钮。"""

    deleteClicked = QtCore.pyqtSignal(int)

    BTN_W, BTN_H = 54, 28

    def _row_rect(self, rect):
        return rect.adjusted(0, 2, 0, -2)

    def _btn_rect(self, rect):
        row = self._row_rect(rect)
        return QtCore.QRect(row.right() - self.BTN_W - 8,
                            row.center().y() - self.BTN_H // 2,
                            self.BTN_W, self.BTN_H)

    def paint(self, painter, option, index):
        painter.save()
        painter.setRenderHint(QtGui.QPainter.Antialiasing, True)
        row = self._row_rect(option.rect)
        hover = bool(option.state & QtWidgets.QStyle.State_MouseOver)
        painter.setPen(QtCore.Qt.NoPen)
        if hover:
            painter.setBrush(QtGui.QColor(color("phrase_hover_bg")))
        else:
            painter.setBrush(QtGui.QColor(color("phrase_bg")))
        painter.drawRoundedRect(row, 9, 9)

        entry = index.data(QtCore.Qt.UserRole) or {}
        fg = QtGui.QColor(color("text"))
        muted = QtGui.QColor(color("text_muted"))
        accent = QtGui.QColor(color("accent_text"))
        pill_bg = QtGui.QColor(color("accent_soft"))
        x = row.left() + 12
        cy = row.center().y()

        word_font = QtGui.QFont(option.font)
        word_font.setPointSizeF(max(9.0, word_font.pointSizeF() + 1.0))
        word_font.setBold(True)
        word_fm = QtGui.QFontMetrics(word_font)
        painter.setFont(word_font)
        painter.setPen(fg)
        word = entry.get("word", "")
        word_w = word_fm.horizontalAdvance(word)
        painter.drawText(QtCore.QRect(x, row.top(), word_w + 4, row.height()),
                         QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, word)
        x += word_w + 10

        font = option.font
        fm = QtGui.QFontMetrics(font)
        painter.setFont(font)
        if entry.get("pending"):
            pill = f"待确认 {entry.get('hits', 0)}/2"
            sub = "再次选择后转为正式用户词"
        else:
            pill = entry.get("code", "")
            sub = f"权重 {entry.get('weight', 0.0):.2f}"
        if pill:
            pw = fm.horizontalAdvance(pill) + 16
            ph = 22
            prect = QtCore.QRect(x, cy - ph // 2, pw, ph)
            painter.setPen(QtCore.Qt.NoPen)
            painter.setBrush(pill_bg)
            painter.drawRoundedRect(prect, 6, 6)
            painter.setPen(accent)
            painter.drawText(prect, QtCore.Qt.AlignCenter, pill)
            x += pw + 8

        btn_rect = self._btn_rect(option.rect)
        avail = btn_rect.left() - 8 - x
        if avail > 24:
            painter.setPen(muted)
            text = fm.elidedText(sub, QtCore.Qt.ElideRight, avail)
            painter.drawText(QtCore.QRect(x, row.top(), avail, row.height()),
                             QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, text)

        pen = QtGui.QPen(QtGui.QColor(color("danger_border")))
        pen.setWidthF(1.0)
        painter.setPen(pen)
        painter.setBrush(QtGui.QColor(color("secondary_bg")))
        painter.drawRoundedRect(btn_rect, 8, 8)
        painter.setPen(QtGui.QColor(color("danger")))
        painter.drawText(btn_rect, QtCore.Qt.AlignCenter, "删除")
        painter.restore()

    def sizeHint(self, option, index):
        return QtCore.QSize(120, 44)

    def editorEvent(self, event, model, option, index):
        etype = event.type()
        if etype == QtCore.QEvent.MouseButtonRelease and event.button() == QtCore.Qt.LeftButton:
            if self._btn_rect(option.rect).contains(event.pos()):
                self.deleteClicked.emit(index.row())
                return True
        return False


class UserLexiconDialog(FramedDialog):
    """个人词库管理：自绘圆角窗口，查看、搜索、删除已学新词/词频条目。"""

    def __init__(self, parent=None, on_changed=None):
        super().__init__(parent, title="个人词库", object_name="lexDialog", spacing=10)
        self.resize(600, 580)
        self.setMinimumSize(480, 380)
        self._on_changed = on_changed
        self._entries = []
        self._shown = []
        self._build()
        self._reload()
        self._update_round_mask()

    def _build(self):
        lay = self.root_layout
        self.add_header("个人词库", self.accept)

        self.lbl_summary = QtWidgets.QLabel("")
        self.lbl_summary.setObjectName("hint")
        lay.addWidget(self.lbl_summary)

        self.edit_search = QtWidgets.QLineEdit()
        self.edit_search.setPlaceholderText("搜索词或拼音…")
        self.edit_search.setClearButtonEnabled(True)
        self.edit_search.setAttribute(QtCore.Qt.WA_InputMethodEnabled, False)
        self._search_timer = QtCore.QTimer(self)
        self._search_timer.setSingleShot(True)
        self._search_timer.setInterval(140)
        self._search_timer.timeout.connect(self._refresh_list)
        self.edit_search.textChanged.connect(lambda _t: self._search_timer.start())
        lay.addWidget(self.edit_search)

        card, cl = make_card(self, margins=(8, 8, 8, 8), spacing=0)
        self.list = QtWidgets.QListView()
        self.list.setObjectName("lexList")
        self._model = LexiconListModel(self)
        self.list.setModel(self._model)
        self.list.setFrameShape(QtWidgets.QFrame.NoFrame)
        self.list.setSelectionMode(QtWidgets.QAbstractItemView.NoSelection)
        self.list.setFocusPolicy(QtCore.Qt.NoFocus)
        self.list.setHorizontalScrollBarPolicy(QtCore.Qt.ScrollBarAlwaysOff)
        self.list.setVerticalScrollMode(QtWidgets.QAbstractItemView.ScrollPerPixel)
        self.list.setUniformItemSizes(True)
        self.list.setMouseTracking(True)
        self.list.viewport().setAttribute(QtCore.Qt.WA_Hover, True)
        self._delegate = LexiconDelegate(self.list)
        self._delegate.deleteClicked.connect(self._on_delete_row)
        self.list.setItemDelegate(self._delegate)
        cl.addWidget(self.list, 1)
        self.empty_label = QtWidgets.QLabel("")
        self.empty_label.setObjectName("emptyHint")
        self.empty_label.setAlignment(QtCore.Qt.AlignCenter)
        self.empty_label.setVisible(False)
        cl.addWidget(self.empty_label, 1)
        lay.addWidget(card, 1)

        btns = QtWidgets.QHBoxLayout()
        btns.setSpacing(10)
        self.btn_clear = make_button("清空全部", "danger", self._on_clear_all)
        btns.addWidget(self.btn_clear)
        btns.addStretch(1)
        btns.addWidget(make_button("关闭", "ghost", self.accept))
        lay.addLayout(btns)

    def _reload(self):
        self._entries = load_user_entries()
        self._refresh_list()

    def _refresh_list(self):
        confirmed = sum(1 for e in self._entries if not e["pending"])
        pending = sum(1 for e in self._entries if e["pending"])
        total_txt = f"共 {len(self._entries)} 条（{confirmed} 个已学词"
        if pending:
            total_txt += f"，{pending} 个待确认"
        total_txt += "）"
        q = self.edit_search.text().strip().lower()
        if q:
            shown = [e for e in self._entries
                     if q in e["word"].lower() or q in e["code"].lower()]
            total_txt += f" · 匹配 {len(shown)} 条"
        else:
            shown = list(self._entries)
        self._shown = shown
        self.lbl_summary.setText(total_txt)
        self.btn_clear.setEnabled(bool(self._entries))

        self._model.set_entries(shown)

        if not shown:
            self.empty_label.setText("没有匹配的词条" if q else "还没有个人词库记录")
            self.empty_label.setVisible(True)
            self.list.setVisible(False)
        else:
            self.empty_label.setVisible(False)
            self.list.setVisible(True)
            if q:
                self.list.scrollToTop()

    def _persist(self):
        try:
            save_user_entries(self._entries)
        except OSError as e:
            ConfirmDialog.alert(self, "个人词库", f"保存失败：{e}")
            return False
        reload_addon_async("rstype")
        if self._on_changed:
            self._on_changed()
        return True

    def _on_delete_row(self, row):
        if row < 0 or row >= len(self._shown):
            return
        word = self._shown[row]["word"]
        self._entries = [e for e in self._entries if e["word"] != word]
        if self._persist():
            self._refresh_list()

    def _on_clear_all(self):
        if not self._entries:
            return
        ok = ConfirmDialog.ask(
            self, "清空个人词库",
            f"将删除全部 {len(self._entries)} 条个人词库记录（已学词与待确认词），确定继续？",
            confirm_label="清空全部",
        )
        if not ok:
            return
        self._entries = []
        if self._persist():
            self._refresh_list()


NAV_ITEMS = [("input", "输入"), ("shortcuts", "快捷键"), ("appearance", "外观"),
             ("phrases", "常用语"), ("advanced", "高级"), ("about", "关于")]

# 样式表模板：颜色用 @{token} 占位，由 palette.json 按主题注入，
# 浅色 / 暗色 / 以后新增的主题共用这一套规则。
STYLE_SHEET_TEMPLATE = """
QWidget { font-family: "Noto Sans CJK SC"; font-size: 13px; color: @{text}; }
#root { background: @{window_bg}; border-radius: 12px; }
#sidebar { background: @{sidebar_bg}; border-right: 1px solid @{sidebar_border};
           border-top-left-radius: 12px; border-bottom-left-radius: 12px; }
#appLogo { background: @{accent}; color: @{accent_on}; border-radius: 9px; font-size: 17px; font-weight: 700; }
#appName { font-size: 19px; font-weight: 700; }
#appSub { font-size: 12px; color: @{text_muted}; }
#nav { text-align: left; padding: 9px 14px; border: none; border-radius: 9px;
       background: transparent; color: @{text_secondary}; font-size: 14px; }
#nav:hover { background: @{nav_hover_bg}; }
#nav:checked { background: @{accent_soft}; color: @{accent_text}; font-weight: 700; }
#version { color: @{text_faint}; font-size: 11px; }
#pageTitle { font-size: 20px; font-weight: 700; }
#pageDesc { font-size: 12px; color: @{text_muted}; }
#card { background: @{card_bg}; border: 1px solid @{card_border}; border-radius: 12px; }
#cardTitle { font-size: 14px; font-weight: 700; }
#rowTitle { font-size: 13px; font-weight: 500; }
#rowDesc { font-size: 12px; color: @{text_muted}; }
#hint { font-size: 12px; color: @{text_muted}; }
#keycap { background: @{keycap_bg}; border: 1px solid @{keycap_border}; border-radius: 5px;
          padding: 2px 7px; font-size: 12px; font-weight: 600; color: @{text}; }
#keyPlus { color: @{key_plus}; font-size: 11px; }
#shortcutDesc { font-size: 13px; color: @{text}; }
#status { font-size: 12px; color: @{accent_text}; background: @{status_bg}; border: 1px solid @{status_border};
          border-radius: 8px; padding: 5px 12px; }
QLineEdit { background: @{control_bg}; border: 1px solid @{control_border}; border-radius: 8px;
            padding: 7px 10px; font-size: 13px; color: @{text}; selection-background-color: @{accent};
            selection-color: @{accent_on}; }
QLineEdit:focus { border: 1px solid @{accent}; background: @{control_focus_bg}; }
QPushButton#primary { background: @{accent}; color: @{accent_on}; border: none; border-radius: 8px;
                      padding: 7px 18px; font-weight: 600; }
QPushButton#primary:hover { background: @{accent_hover}; }
QPushButton#primary:pressed { background: @{accent_pressed}; }
QPushButton#ghost { background: @{secondary_bg}; color: @{ghost_text}; border: 1px solid @{control_border};
                    border-radius: 8px; padding: 7px 14px; }
QPushButton#ghost:hover { background: @{ghost_hover_bg}; }
QPushButton#ghost:disabled, QPushButton#danger:disabled { color: @{text_disabled}; background: @{control_disabled_bg}; border-color: @{control_disabled_border}; }
QLineEdit:disabled { color: @{input_disabled_text}; background: @{control_disabled_bg}; border-color: @{control_disabled_border}; }
QPushButton#danger { background: @{secondary_bg}; color: @{danger}; border: 1px solid @{danger_border};
                     border-radius: 8px; padding: 7px 14px; }
QPushButton#danger:hover { background: @{danger_hover_bg}; }
QPushButton[seg="true"] { background: @{seg_bg}; color: @{seg_text}; border: none;
                          border-radius: 8px; padding: 7px 16px; font-size: 13px; }
QPushButton[seg="true"]:hover { background: @{seg_hover_bg}; }
QPushButton[seg="true"]:checked { background: @{accent}; color: @{accent_on}; font-weight: 600; }
QPushButton#stepBtn { background: @{seg_bg}; color: @{seg_text}; border: none; border-radius: 14px;
                      font-size: 16px; font-weight: 600; }
QPushButton#stepBtn:hover { background: @{step_hover_bg}; }
QPushButton#stepBtn:disabled { color: @{text_disabled}; }
#stepValue { font-size: 15px; font-weight: 700; }
QScrollArea { border: none; background: transparent; }
QPushButton#titleBtn, QPushButton#titleClose {
    background: transparent; color: @{text_muted}; border: none; border-radius: 6px;
    font-size: 13px; padding: 0;
}
QPushButton#titleBtn:hover { background: @{title_hover_bg}; color: @{text}; }
QPushButton#titleClose:hover { background: @{danger_solid}; color: @{accent_on}; }
QSizeGrip { background: transparent; width: 16px; height: 16px; }
#listHost { background: transparent; }
#phraseRow { background: @{phrase_bg}; border-radius: 9px; }
#phraseRow:hover { background: @{phrase_hover_bg}; }
#codePill { background: @{accent_soft}; color: @{accent_text}; border-radius: 6px; padding: 2px 8px;
            font-size: 12px; font-weight: 600; }
#emptyHint { color: @{text_faint}; font-size: 12px; padding: 18px 0; }
#scrollHost { background: transparent; }
#kvKey { color: @{text_muted}; font-size: 12px; }
#kvVal { color: @{text}; font-size: 12px; }
#kvSub { color: @{text_faint}; font-size: 11px; }
QFrame#separator { background: @{separator}; border: none; }
QCheckBox { spacing: 7px; font-size: 13px; color: @{text}; }
QCheckBox::indicator { width: 16px; height: 16px; }
QCheckBox:disabled { color: @{input_disabled_text}; }
QDialog { background: @{window_bg}; }
QDialog#wizard { background: @{window_bg}; border-radius: 12px; }
QDialog#resultDialog, QDialog#lexDialog, QDialog#confirmDialog { background: @{window_bg}; border-radius: 12px; }
#dialogTitle { font-size: 18px; font-weight: 700; }
#dialogMsg { font-size: 13px; color: @{dialog_text}; }
QListWidget#lexList { background: transparent; border: none; outline: none; }
QListWidget#lexList::item { border: none; background: transparent; }
QListWidget#lexList QScrollBar:vertical { background: transparent; width: 6px; margin: 2px 0; }
QListWidget#lexList QScrollBar::handle:vertical { background: @{scrollbar}; border-radius: 3px; min-height: 28px; }
QListWidget#lexList QScrollBar::add-line:vertical, QListWidget#lexList QScrollBar::sub-line:vertical { height: 0; }
QListWidget#lexList QScrollBar::add-page:vertical, QListWidget#lexList QScrollBar::sub-page:vertical { background: transparent; }
QPlainTextEdit#resultText { background: transparent; border: none; color: @{text};
                            selection-background-color: @{accent}; selection-color: @{accent_on}; }
QPlainTextEdit#resultText QScrollBar:vertical { background: transparent; width: 6px; margin: 0; }
QPlainTextEdit#resultText QScrollBar::handle:vertical { background: @{scrollbar}; border-radius: 3px; min-height: 28px; }
QPlainTextEdit#resultText QScrollBar::add-line:vertical, QPlainTextEdit#resultText QScrollBar::sub-line:vertical { height: 0; }
QPlainTextEdit#resultText QScrollBar::add-page:vertical, QPlainTextEdit#resultText QScrollBar::sub-page:vertical { background: transparent; }
#wizardTitle { font-size: 22px; font-weight: 700; }
#wizardSub { font-size: 13px; color: @{text_muted}; }
#checkOk { color: @{accent}; font-size: 13px; }
#checkWarn { color: @{warn}; font-size: 13px; }
#wizardSummary { color: @{text_secondary}; font-size: 13px; }
QToolTip { background: @{tooltip_bg}; color: @{tooltip_text}; border: 1px solid @{tooltip_border}; }
"""


def build_style_sheet(dark=False):
    """把当前（或指定深浅）主题的颜色注入样式表模板。"""
    tokens = theme_colors(bool(dark))

    def repl(match):
        value = tokens.get(match.group(1))
        return str(value) if value is not None else "#808080"

    return _TOKEN_RE.sub(repl, STYLE_SHEET_TEMPLATE)


def apply_app_theme(dark):
    """给整个 Qt 应用（设置窗口/对话框/向导）应用当前主题样式。"""
    global _APP_DARK
    _APP_DARK = bool(dark)
    app = QtWidgets.QApplication.instance()
    if app is not None:
        app.setStyleSheet(build_style_sheet(_APP_DARK))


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


class ResultDialog(FramedDialog):
    """自绘结果窗口：圆角无边框、卡片式文本区，风格与设置窗口一致。"""

    def __init__(self, parent, title, content, copy_label="复制全部"):
        super().__init__(parent, title=title, object_name="resultDialog", spacing=12)
        self.resize(640, 520)
        self.setMinimumSize(520, 380)
        self._content = content
        self._copy_label = copy_label
        self._build_ui(title)
        self._update_round_mask()

    def _build_ui(self, title):
        lay = self.root_layout
        self.add_header(title, self.accept)

        card, cl = make_card(self, margins=(12, 10, 12, 10), spacing=0)
        self.text = QtWidgets.QPlainTextEdit()
        self.text.setObjectName("resultText")
        self.text.setReadOnly(True)
        self.text.setFrameShape(QtWidgets.QFrame.NoFrame)
        self.text.setLineWrapMode(QtWidgets.QPlainTextEdit.WidgetWidth)
        self.text.setHorizontalScrollBarPolicy(QtCore.Qt.ScrollBarAlwaysOff)
        self.text.setTextInteractionFlags(
            QtCore.Qt.TextSelectableByMouse | QtCore.Qt.TextSelectableByKeyboard)
        self.text.setCursorWidth(0)
        self.text.setPlainText(self._content)
        self.text.moveCursor(QtGui.QTextCursor.Start)
        cl.addWidget(self.text, 1)
        lay.addWidget(card, 1)

        btns = QtWidgets.QHBoxLayout()
        btns.setSpacing(10)
        self.btn_copy = make_button(self._copy_label, "ghost", self._on_copy)
        btns.addWidget(self.btn_copy)
        btns.addStretch(1)
        self.btn_ok = make_button("关闭", "primary", self.accept)
        self.btn_ok.setDefault(True)
        btns.addWidget(self.btn_ok)
        lay.addLayout(btns)

    def _on_copy(self):
        QtWidgets.QApplication.clipboard().setText(self._content)
        self.btn_copy.setText("已复制")
        QtCore.QTimer.singleShot(
            1400, lambda: self.btn_copy.setText(self._copy_label) if hasattr(self, "btn_copy") else None)


class ConfirmDialog(FramedDialog):
    """自绘确认/提示弹窗：圆角无边框，浅/暗主题与设置窗口一致。"""

    def __init__(self, parent, title, message, confirm_label="确定", danger=True, show_cancel=True):
        super().__init__(parent, title=title, object_name="confirmDialog", spacing=12)
        self._accepted = False
        self._build_ui(title, message, confirm_label, danger, show_cancel)
        self.setFixedWidth(440)
        self.adjustSize()
        self._update_round_mask()

    def _build_ui(self, title, message, confirm_label, danger, show_cancel):
        lay = self.root_layout
        lay.setContentsMargins(22, 16, 22, 18)
        self.add_header(title, self._on_cancel)

        card, cl = make_card(self, margins=(16, 14, 16, 14), spacing=0)
        msg = QtWidgets.QLabel(message)
        msg.setObjectName("dialogMsg")
        msg.setWordWrap(True)
        msg.setFixedWidth(360)
        cl.addWidget(msg)
        lay.addWidget(card)

        btns = QtWidgets.QHBoxLayout()
        btns.setSpacing(10)
        btns.addStretch(1)
        if show_cancel:
            self.btn_cancel = make_button("取消", "ghost", self._on_cancel)
            btns.addWidget(self.btn_cancel)
        self.btn_ok = make_button(confirm_label, "danger" if danger else "primary", self._on_ok)
        btns.addWidget(self.btn_ok)
        lay.addLayout(btns)

    def _on_ok(self):
        self._accepted = True
        self.accept()

    def _on_cancel(self):
        self._accepted = False
        self.reject()

    @staticmethod
    def ask(parent, title, message, confirm_label="确定", danger=True):
        dlg = ConfirmDialog(parent, title, message, confirm_label=confirm_label,
                            danger=danger, show_cancel=True)
        dlg.exec_()
        return dlg._accepted

    @staticmethod
    def alert(parent, title, message):
        dlg = ConfirmDialog(parent, title, message, confirm_label="知道了",
                            danger=False, show_cancel=False)
        dlg.exec_()


class LogoWidget(QtWidgets.QWidget):
    """使用 QIcon 矢量绘制品牌图标，按设备像素比自动清晰渲染且不会被控件边界裁切。"""

    def __init__(self, icon, size=38, parent=None):
        super().__init__(parent)
        self._icon = icon
        self.setFixedSize(size, size)
        self.setObjectName("appLogoImage")
        self.setToolTip("RsType")
        self.setAttribute(QtCore.Qt.WA_TranslucentBackground, True)

    def paintEvent(self, _event):
        if self._icon.isNull():
            return
        painter = QtGui.QPainter(self)
        painter.setRenderHint(QtGui.QPainter.Antialiasing, True)
        painter.setRenderHint(QtGui.QPainter.SmoothPixmapTransform, True)
        # 四边各留 1px，避免抗锯齿边缘贴住控件边界看起来像被裁掉
        rect = self.rect().adjusted(1, 1, -1, -1)
        self._icon.paint(painter, rect, QtCore.Qt.AlignCenter, QtGui.QIcon.Normal)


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
        # 固定窗口尺寸，不随页面内容变化；按可用工作区（已包含系统 DPI 缩放后的逻辑像素）
        # 计算，低分辨率/高缩放下等比缩小，避免超出屏幕。
        w, h = self._fixed_window_size()
        self.setFixedSize(w, h)

        self.cfg = load_settings()
        self._build_ui()
        self.title_bar = TitleBar(self)
        self.title_bar.setGeometry(0, 0, self.width(), 44)
        self.title_bar.raise_()
        self._update_round_mask()
        self._dark_theme = False
        self._sync_from_config()
        self._refresh_phrase_list()
        self._refresh_about()
        self._refresh_learn_count()
        # 跟随系统时监听系统深浅色切换，实时刷新设置窗口与预览
        self._theme_watch = QtCore.QTimer(self)
        self._theme_watch.setInterval(1000)
        self._theme_watch.timeout.connect(self._watch_system_theme)
        self._theme_watch.start()
        self._update_proc = None
        self._install_proc = None
        if os.environ.get("RSTYPE_SKIP_AUTO_UPDATE") != "1":
            QtCore.QTimer.singleShot(900, self._auto_check_update)

    @staticmethod
    def _fixed_window_size():
        """固定逻辑尺寸：基准 920×640，按当前屏幕可用工作区与缩放比例收缩，不随页面内容改变。"""
        base_w, base_h = 920, 640
        app = QtWidgets.QApplication.instance()
        screen = app.primaryScreen() if app is not None else None
        if screen is None:
            return base_w, base_h
        avail = screen.availableGeometry()
        aw, ah = max(1, avail.width()), max(1, avail.height())
        # Qt 已按系统缩放率（AA_EnableHighDpiScaling）换算逻辑像素；这里只负责在小工作区等比收缩
        scale = min(1.0, aw / 1280.0, ah / 800.0)
        w = round(base_w * scale)
        h = round(base_h * scale)
        w = min(max(720, w), max(640, int(aw * 0.94)))
        h = min(max(480, h), max(420, int(ah * 0.92)))
        return int(w), int(h)

    def _apply_dark_theme(self, dark):
        dark = bool(dark)
        self._dark_theme = dark
        if hasattr(self, "preview"):
            self.preview.dark = dark
            self.preview.update()
        apply_app_theme(dark)

    def _watch_system_theme(self):
        if self.cfg.get("ThemeMode", "System") != "System":
            return
        dark = detect_system_dark()
        if dark != getattr(self, "_dark_theme", dark):
            self._apply_dark_theme(dark)

    def _update_round_mask(self):
        """无边框窗口用圆角形状遮罩，避免 X11 透明背景在部分桌面产生残影。"""
        apply_round_mask(self)

    def resizeEvent(self, event):
        super().resizeEvent(event)
        self._update_round_mask()
        if hasattr(self, "title_bar"):
            self.title_bar.setGeometry(0, 0, self.width(), 44)
            self.title_bar.raise_()
        self._position_status()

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
        sb.setContentsMargins(16, 14, 16, 16)
        sb.setSpacing(6)

        brand = QtWidgets.QHBoxLayout()
        brand.setSpacing(10)
        icon = app_icon()
        if icon.isNull():
            # 图标资源缺失时退回文字标识
            logo = QtWidgets.QLabel("Rs")
            logo.setObjectName("appLogo")
            logo.setAlignment(QtCore.Qt.AlignCenter)
            logo.setFixedSize(38, 38)
        else:
            logo = LogoWidget(icon, 38)
        brand.addWidget(logo)
        name = QtWidgets.QLabel("RsType")
        name.setObjectName("appName")
        brand.addWidget(name)
        brand.addStretch(1)
        sb.addLayout(brand)
        sb.addSpacing(14)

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
        self._right_panel = right
        rl = QtWidgets.QVBoxLayout(right)
        rl.setContentsMargins(24, 16, 18, 14)
        rl.setSpacing(12)
        self.pages = QtWidgets.QStackedWidget()
        self.pages.addWidget(self._build_input_page())
        self.pages.addWidget(self._build_shortcuts_page())
        self.pages.addWidget(self._build_appearance_page())
        self.pages.addWidget(self._build_phrases_page())
        self.pages.addWidget(self._build_advanced_page())
        self.pages.addWidget(self._build_about_page())
        rl.addWidget(self.pages, 1)

        # 状态提示浮层（不占布局高度，避免右侧底部常驻一条空白）
        self.status_label = QtWidgets.QLabel("", right)
        self.status_label.setObjectName("status")
        self.status_label.setAttribute(QtCore.Qt.WA_TransparentForMouseEvents, True)
        self.status_label.hide()
        self._status_timer = QtCore.QTimer(self)
        self._status_timer.setSingleShot(True)
        self._status_timer.timeout.connect(self.status_label.hide)
        root.addWidget(right, 1)
        QtWidgets.QApplication.instance().focusChanged.connect(self._on_focus_changed)

        self._switch_page(0)

    def _page_header(self, title, desc=""):
        w = QtWidgets.QWidget()
        lay = QtWidgets.QVBoxLayout(w)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(2)
        t = QtWidgets.QLabel(title)
        t.setObjectName("pageTitle")
        lay.addWidget(t)
        if desc:
            d = QtWidgets.QLabel(desc)
            d.setObjectName("pageDesc")
            d.setWordWrap(True)
            lay.addWidget(d)
        return w, lay

    def _new_page(self, title, desc=""):
        page = QtWidgets.QWidget()
        lay = QtWidgets.QVBoxLayout(page)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(12)
        header, _hl = self._page_header(title, desc)
        lay.addWidget(header)
        return page, lay

    def _scroll_page(self, title, desc=""):
        """带页头与隐藏滚动条的统一页面骨架，返回 (page, 内容布局)。内容末尾请调用 addStretch(1)。"""
        page = QtWidgets.QWidget()
        outer = QtWidgets.QVBoxLayout(page)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)
        header, _hl = self._page_header(title, desc)
        outer.addWidget(header)
        outer.addSpacing(12)
        scroll = HiddenScrollArea()
        scroll.setWidgetResizable(True)
        inner = QtWidgets.QWidget()
        inner.setObjectName("scrollHost")
        lay = QtWidgets.QVBoxLayout(inner)
        lay.setContentsMargins(0, 0, 6, 4)
        lay.setSpacing(12)
        scroll.setWidget(inner)
        outer.addWidget(scroll, 1)
        return page, lay

    def _new_card(self, lay, title=None):
        card, cl = make_card()
        if title:
            t = QtWidgets.QLabel(title)
            t.setObjectName("cardTitle")
            cl.addWidget(t)
        lay.addWidget(card)
        return cl

    def _add_row(self, card_lay, title, desc, control=None):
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
            left.addWidget(d)
        row.addLayout(left, 1)
        if control is not None:
            row.addWidget(control, 0, QtCore.Qt.AlignVCenter)
        card_lay.addLayout(row)
        return row

    def _add_separator(self, card_lay):
        line = QtWidgets.QFrame()
        line.setObjectName("separator")
        line.setFixedHeight(1)
        card_lay.addWidget(line)

    # ---------------- 输入页 ----------------
    def _build_input_page(self):
        page, lay = self._scroll_page("输入", "按键习惯、辅助功能与用户词频学习")

        cl = self._new_card(lay, "按键")
        self.seg_shift = Segmented(["左右 Shift", "仅左 Shift", "仅右 Shift", "关闭"])
        self.seg_shift.changed.connect(self._on_shift_toggle)
        self._add_row(cl, "单按 Shift 切换中英文", "", self.seg_shift)
        self._add_separator(cl)
        self.seg_punct = Segmented(["全角标点", "半角标点"])
        self.seg_punct.changed.connect(self._on_punctuation_style)
        self._add_row(cl, "中文标点样式", "", self.seg_punct)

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
        grid.setHorizontalSpacing(24)
        grid.setVerticalSpacing(10)
        grid.setColumnStretch(0, 1)
        grid.setColumnStretch(1, 1)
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
        cbl.addStretch(1)
        btn_clear_clip = make_button("清空剪贴板历史", "danger", self._on_clear_clipboard)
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
        fgrid.setHorizontalSpacing(16)
        fgrid.setVerticalSpacing(9)
        for col in range(4):
            fgrid.setColumnStretch(col, 1)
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
        self.lbl_learn.setObjectName("rowDesc")
        self.lbl_learn.setWordWrap(True)
        cl.addWidget(self.lbl_learn)
        row_learn = QtWidgets.QHBoxLayout()
        row_learn.setSpacing(10)
        row_learn.addWidget(make_button("管理个人词库…", "ghost", self._on_manage_learning))
        row_learn.addWidget(make_button("清空学习记录", "danger", self._on_clear_learning))
        row_learn.addStretch(1)
        cl.addLayout(row_learn)

        lay.addStretch(1)
        return page

    # ---------------- 快捷键页 ----------------
    def _shortcut_groups(self):
        shift_map = {"Both": "左右 Shift", "Left": "仅左 Shift", "Right": "仅右 Shift", "Off": "已关闭"}
        shift_now = shift_map.get(self.cfg.get("ShiftToggle", "Both"), "左右 Shift")
        return [
            ("中英文与输入模式", [
                ([["Shift"]],
                 f"单按 Shift 切换中英文（当前：{shift_now}；可在“输入”页设为左右 / 仅左 / 仅右 / 关闭）；组合中先上屏已输入的原始字母",
                 "shift 中英 中英文 切换 英文 english"),
                ([["Ctrl", "Space"]],
                 "fcitx5 的输入法切换快捷键（中英文 / 输入法间切换）",
                 "ctrl space fcitx5 输入法 中英 切换 组合键"),
                ([["Shift", "Space"]],
                 "切换全角 / 半角字符模式（未组合时；开启后数字、符号、字母按全角输出）",
                 "shift space 全角 半角 字符 切换 组合键 fullwidth"),
                ([["Shift", "字母"]],
                 "中文状态按住 Shift 打字母直接输出大写字母；组合中会先上屏当前候选再插入大写（不切换中英文）",
                 "shift 大写 字母 英文 组合 上屏 混输"),
            ]),
            ("组合键与功能键", [
                ([["Ctrl", "Delete"]],
                 "忘词：删除当前候选的学习记录，恢复词库默认排序",
                 "忘词 删除 学习记录 ctrl delete 组合键"),
                ([["上屏后", "Tab"]],
                 "显示联想后续词（需开启联想；如选「我」后按 Tab，再用数字或方向键选择后续词）",
                 "联想 tab 后续词 推荐"),
                ([["["], ["]"]],
                 "以词定字：取当前候选的首字 / 尾字上屏（[ 首字，] 尾字）",
                 "以词定字 首字 尾字 方括号"),
                ([["↓"], ["↑"]],
                 "未展开时按 ↓ 展开 6 列候选网格；选中第一行按 ↑ 收起回普通候选条；网格内方向键移动、数字键选当前行、Esc 直接关闭",
                 "展开 网格 收起 候选 上下 方向键 序号"),
            ]),
            ("v 工具栏与面板", [
                ([["v"]],
                 "打开 v 工具栏：1 计算 / 2 剪贴板 / 3 常用语 / 4 表情 / 5 符号（数字选分类）",
                 "v 工具栏 面板 计算 剪贴板 常用语 表情 符号"),
                ([["关键词"]],
                 "进入表情 / 符号 / 常用语 / 剪贴板面板后直接输入拼音、英文或编码搜索；v 主菜单直接输入关键词同时搜索表情和符号",
                 "搜索 关键词 面板 表情 符号 常用语 剪贴板"),
                ([["Ctrl", "P"]],
                 "剪贴板面板：置顶 / 取消置顶当前条目（显示 ★）",
                 "剪贴板 置顶 取消 ctrl p 组合键"),
                ([["Delete"]],
                 "剪贴板面板：删除当前条目",
                 "剪贴板 删除 当前 条目"),
                ([["Shift", "Delete"]],
                 "剪贴板面板：清空全部剪贴板历史",
                 "剪贴板 清空 全部 历史 shift delete 组合键"),
            ]),
            ("计算器与快捷转换", [
                ([["v", "1"], ["v", "="]],
                 "进入计算器；空表达式时显示多行使用提示框",
                 "计算器 v1 v= 计算 快捷"),
                ([["Shift", "="]],
                 "计算器中输入加号（小键盘运算符同样可用）",
                 "计算器 加号 shift 等号 计算 组合键"),
                ([["sj"]],
                 "当前日期时间候选（日期 / 时间 / 完整时间）",
                 "时间 当前 日期 sj"),
                ([["12.19"]],
                 "日期转换候选（十二月十九日 / 12月19日）",
                 "日期 转换 月 日"),
                ([["123"]],
                 "整数金额大小写转换（壹佰贰拾叁元整 / 一百二十三元整）",
                 "金额 大写 小写 人民币 转换"),
            ]),
            ("表情与符号", [
                ([["Super", "."]],
                 "直接打开表情面板（等同 v → 4 表情）",
                 "super 表情 emoji 面板 组合键"),
                ([["关键词"]],
                 "表情 / 符号面板中直接输入关键词搜索；最近使用自动置顶",
                 "表情 符号 搜索 最近使用 关键词"),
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
        page, lay = self._scroll_page("快捷键", "组合键与特色功能速查，支持搜索；常规打字与选词按键不再逐条罗列")

        bar = QtWidgets.QHBoxLayout()
        bar.setSpacing(10)
        self.edit_shortcut_search = QtWidgets.QLineEdit()
        self.edit_shortcut_search.setPlaceholderText("搜索组合键或功能，例如：Ctrl、置顶、表情、计算器")
        self.edit_shortcut_search.setClearButtonEnabled(True)
        self.edit_shortcut_search.textChanged.connect(self._filter_shortcuts)
        bar.addWidget(self.edit_shortcut_search, 1)
        btn_input = make_button("修改按键设置", "ghost", lambda: self._switch_page(0))
        bar.addWidget(btn_input)
        lay.addLayout(bar)

        self.shortcut_container = QtWidgets.QWidget()
        self.shortcut_layout = QtWidgets.QVBoxLayout(self.shortcut_container)
        self.shortcut_layout.setContentsMargins(0, 0, 0, 0)
        self.shortcut_layout.setSpacing(12)
        lay.addWidget(self.shortcut_container)

        self.shortcut_empty = QtWidgets.QLabel("没有匹配的快捷键，换个关键词试试。")
        self.shortcut_empty.setObjectName("hint")
        self.shortcut_empty.setAlignment(QtCore.Qt.AlignCenter)
        self.shortcut_empty.setVisible(False)
        lay.addWidget(self.shortcut_empty)

        lay.addStretch(1)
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
            card, cl = make_card(margins=(20, 16, 20, 16), spacing=10)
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
        page, lay = self._new_page(
            "外观", f"候选窗浅色 / 暗色主题；强调色统一为 {color('accent')}")

        cl = self._new_card(lay, "主题与预览")
        self.preview = CandidatePreview()
        cl.addWidget(self.preview)
        self._add_separator(cl)
        self.seg_theme = Segmented(["跟随系统", "浅色主题", "暗色主题"])
        self.seg_theme.changed.connect(self._on_theme_changed)
        self._add_row(cl, "主题模式", "跟随系统时会实时响应桌面深浅色切换", self.seg_theme)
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
        self.btn_add = make_button("添加", "primary", self._on_add_phrase)
        self.edit_code.returnPressed.connect(self._on_add_phrase)
        self.edit_text.returnPressed.connect(self._on_add_phrase)
        row.addWidget(self.edit_code)
        row.addWidget(self.edit_text, 1)
        row.addWidget(self.btn_add)
        cl.addLayout(row)

        card, cl = make_card()
        card.setSizePolicy(QtWidgets.QSizePolicy.Preferred, QtWidgets.QSizePolicy.Expanding)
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
        lay.addWidget(card, 1)
        return page

    # ---------------- 高级页 ----------------
    def _build_advanced_page(self):
        page, lay = self._scroll_page("高级", "配置备份、首次向导、自动更新与维护工具")

        # 配置导入导出
        cl = self._new_card(lay, "配置备份与迁移")
        self.chk_export_learning = QtWidgets.QCheckBox("导出时包含用户词频学习记录")
        self.chk_export_learning.setChecked(True)
        self.chk_export_learning.setCursor(QtCore.Qt.PointingHandCursor)
        cl.addWidget(self.chk_export_learning)
        btns = QtWidgets.QHBoxLayout()
        btns.setSpacing(10)
        self.btn_export_cfg = make_button("导出配置…", "primary", self._on_export_config)
        self.btn_import_cfg = make_button("导入配置…", "ghost", self._on_import_config)
        btns.addWidget(self.btn_export_cfg)
        btns.addWidget(self.btn_import_cfg)
        btns.addStretch(1)
        cl.addLayout(btns)
        self.lbl_backup_status = QtWidgets.QLabel("尚未导出或导入备份")
        self.lbl_backup_status.setObjectName("hint")
        self.lbl_backup_status.setWordWrap(True)
        cl.addWidget(self.lbl_backup_status)

        # 首次运行向导
        cl = self._new_card(lay)
        btn_wiz = make_button("打开首次运行向导", "ghost", self._on_open_wizard)
        self._add_row(cl, "首次运行向导", "重新检查运行环境，并快速设置主题、候选排列等基础偏好", btn_wiz)

        # 自动更新
        cl = self._new_card(lay, "自动更新")
        self.chk_check_update = QtWidgets.QCheckBox("有新版本时在后台检查并提醒")
        self.chk_check_update.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_check_update.stateChanged.connect(
            lambda st: self._on_toggle_flag("CheckUpdate", st))
        cl.addWidget(self.chk_check_update)
        lbl_update_desc = QtWidgets.QLabel("后台每天检查一次，发现新版本时提醒你确认；不会自动安装。")
        lbl_update_desc.setObjectName("rowDesc")
        lbl_update_desc.setWordWrap(True)
        cl.addWidget(lbl_update_desc)
        self._add_separator(cl)
        row_upd = QtWidgets.QHBoxLayout()
        row_upd.setSpacing(10)
        self.btn_check_update = make_button("检查更新", "ghost", self._on_check_update)
        self.btn_install_update = make_button("下载并安装", "primary", self._on_install_update)
        self.btn_install_update.setVisible(False)
        row_upd.addWidget(self.btn_check_update)
        row_upd.addWidget(self.btn_install_update)
        row_upd.addStretch(1)
        cl.addLayout(row_upd)
        self.lbl_update_status = QtWidgets.QLabel("")
        self.lbl_update_status.setObjectName("hint")
        self.lbl_update_status.setWordWrap(True)
        cl.addWidget(self.lbl_update_status)
        lbl_update_source = QtWidgets.QLabel("更新源：内置 GitHub Releases，无需配置")
        lbl_update_source.setObjectName("hint")
        lbl_update_source.setWordWrap(True)
        cl.addWidget(lbl_update_source)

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
            b = make_button(label, "danger" if label == "恢复默认设置" else "ghost", slot)
            row_tools.addWidget(b)
        row_tools.addStretch(1)
        cl.addLayout(row_tools)

        lay.addStretch(1)
        return page

    # ---------------- 关于页 ----------------
    def _build_about_page(self):
        page, lay = self._scroll_page("关于", "版本信息、文件位置与开源许可")

        cl = self._new_card(lay, "RsType")
        kv = QtWidgets.QHBoxLayout()
        kv.addWidget(self._kv("当前版本", f"v{__version__}"))
        kv.addSpacing(32)
        kv.addWidget(self._kv("引擎 ABI", "v3"))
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
        self._add_separator(cl)
        btns = QtWidgets.QHBoxLayout()
        btns.setSpacing(10)
        btn_cfg = make_button("打开配置目录", "ghost",
                              lambda: self._open_path(config_dir() / "rstype"))
        btn_data = make_button("打开数据目录", "ghost", lambda: self._open_path(data_dir()))
        btns.addWidget(btn_cfg)
        btns.addWidget(btn_data)
        btns.addStretch(1)
        cl.addLayout(btns)

        cl = self._new_card(lay, "隐私")
        priv = QtWidgets.QLabel("输入内容只在本机处理，不上传、不需要账号；只有「自动更新」会按更新源地址发起检查/下载请求，可在「高级 → 自动更新」关闭。")
        priv.setObjectName("hint")
        priv.setWordWrap(True)
        cl.addWidget(priv)

        cl = self._new_card(lay, "开源与致谢")
        lic = QtWidgets.QLabel("代码以 MIT OR Apache-2.0 双许可发布；词库基于 rime-ice（雾凇拼音），"
                               "语料统计来自公开中文语料，语料本身不随程序分发。")
        lic.setObjectName("hint")
        lic.setWordWrap(True)
        cl.addWidget(lic)
        lay.addStretch(1)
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

    def _position_status(self):
        if not hasattr(self, "status_label") or not hasattr(self, "_right_panel"):
            return
        self.status_label.adjustSize()
        x = max(12, self._right_panel.width() - self.status_label.width() - 22)
        y = max(12, self._right_panel.height() - self.status_label.height() - 14)
        self.status_label.move(x, y)

    def _toast(self, msg):
        self.status_label.setText(msg)
        self._position_status()
        self.status_label.show()
        self.status_label.raise_()
        self._status_timer.start(2600)

    def _sync_from_config(self):

        # blocked signals until connections are attached lazily: set current is enough
        shift_map = {"Both": 0, "Left": 1, "Right": 2, "Off": 3}
        self.seg_shift.set_current(shift_map.get(self.cfg.get("ShiftToggle", "Both"), 0))
        self.seg_punct.set_current(1 if self.cfg.get("PunctuationStyle", "Fullwidth") == "Halfwidth" else 0)
        if hasattr(self, "shortcut_layout"):
            self._refresh_shortcuts()

        mode = self.cfg.get("ThemeMode", "System")
        if mode not in ("System", "Light", "Dark"):
            mode = "System"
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
        self._apply_dark_theme(dark)

    def _refresh_learn_count(self):
        n = count_learned_words()
        p = count_pending_words()
        if n > 0 or p > 0:
            txt = f"已学习 {n} 个词"
            if p > 0:
                txt += f"（{p} 个新词待再次确认）"
            self.lbl_learn.setText(txt)
        else:
            self.lbl_learn.setText("还没有学习记录")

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
        pill.setMaximumWidth(190)
        pill.setToolTip(code)
        txt = QtWidgets.QLabel(text)
        txt.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
        txt.setWordWrap(True)
        txt.setMinimumWidth(0)
        del_btn = QtWidgets.QPushButton("删除")
        del_btn.setObjectName("danger")
        del_btn.setFixedSize(64, 30)
        del_btn.setStyleSheet("padding: 0 12px;")
        del_btn.setCursor(QtCore.Qt.PointingHandCursor)
        del_btn.clicked.connect(lambda _c, i=idx: self._on_delete_phrase(i))
        lay.addWidget(pill)
        lay.addWidget(txt, 1)
        lay.addWidget(del_btn)
        return row

    # ----- 回调 -----
    def _on_shift_toggle(self, idx):
        val = {0: "Both", 1: "Left", 2: "Right", 3: "Off"}.get(idx, "Both")
        self.cfg["ShiftToggle"] = val
        write_ini_keys(rstype_conf_path(), {"ShiftToggle": val})
        reload_addon("rstype")

    def _on_punctuation_style(self, idx):
        val = "Halfwidth" if idx == 1 else "Fullwidth"
        self.cfg["PunctuationStyle"] = val
        write_ini_keys(rstype_conf_path(), {"PunctuationStyle": val})
        reload_addon("rstype")

    def _on_toggle_flag(self, key, state):
        val = "True" if state == QtCore.Qt.Checked else "False"
        self.cfg[key] = val
        write_ini_keys(rstype_conf_path(), {key: val})
        reload_addon("rstype")
        if key == "CheckUpdate" and hasattr(self, "lbl_update_status"):
            self._show_update_state(load_valid_update_state())

    def _on_clipboard_retention(self, value):
        self.cfg["ClipboardRetentionDays"] = str(value)
        write_ini_keys(rstype_conf_path(), {"ClipboardRetentionDays": str(value)})
        reload_addon("rstype")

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

    def _on_theme_changed(self, idx):
        mode = {0: "System", 1: "Light", 2: "Dark"}.get(idx, "System")
        self.cfg["ThemeMode"] = mode
        write_ini_keys(rstype_conf_path(), {"ThemeMode": mode})
        dark = apply_theme_mode(mode)
        self._apply_dark_theme(dark)
        reload_addon("classicui")

    def _on_manage_learning(self):
        dlg = UserLexiconDialog(self, on_changed=self._on_user_lexicon_changed)
        dlg.exec_()
        self._refresh_learn_count()
        self._refresh_about()

    def _on_user_lexicon_changed(self):
        self._refresh_learn_count()
        self._refresh_about()

    def _on_clear_learning(self):
        n = count_learned_words()
        p = count_pending_words()
        if n == 0 and p == 0:
            self._toast("没有学习记录需要清空")
            return
        extra = f"（另有 {p} 个待确认新词）" if p else ""
        ok = ConfirmDialog.ask(
            self, "清空学习记录",
            f"已学习 {n} 个词{extra}，清空后这些词会回到默认词频，确定继续？",
            confirm_label="清空",
        )
        if not ok:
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
            self.chk_check_update.setChecked(self.cfg.get("CheckUpdate", "True") != "False")
            self.chk_check_update.blockSignals(False)
        if hasattr(self, "lbl_update_status"):
            self._show_update_state(load_valid_update_state())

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
        ok = ConfirmDialog.ask(
            self, "导入配置",
            "导入会覆盖当前设置、常用语和备份中包含的用户词频学习记录（原文件会保留 .bak 备份），确定继续？",
            confirm_label="导入并覆盖",
        )
        if not ok:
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

    def _show_update_state(self, data, status=None):
        """根据更新检查结果/缓存刷新更新卡片的状态文字与「下载并安装」按钮。"""
        if not hasattr(self, "lbl_update_status"):
            return
        data = data or {}
        cur = data.get("current") or __version__
        err = (data.get("error") or "").strip()
        ver = (data.get("version") or "").strip()
        btn = getattr(self, "btn_install_update", None)

        def hide_btn():
            if btn is not None:
                btn.setVisible(False)

        if status in ("skipped", "not_due"):
            return
        cfg_enabled = self.cfg.get("CheckUpdate", "True") != "False"
        if status == "disabled" or (status is None and not cfg_enabled):
            self.lbl_update_status.setText(f"当前版本 v{cur} · 自动更新已关闭")
            hide_btn()
            return
        if status == "no_source":
            self.lbl_update_status.setText(f"当前版本 v{cur} · 开发版本暂未发布更新源")
            hide_btn()
            return
        if status is None and not data:
            # 没有可用的更新缓存：区分「从未检查」与「上次检查已是最新」（忽略本地测试源残留）
            raw = load_update_state()
            raw_src = str(raw.get("source") or "").strip()
            if raw.get("last_success") and raw_src.startswith(("http://", "https://")):
                self.lbl_update_status.setText(f"当前版本 v{cur} · 已是最新版本")
            else:
                self.lbl_update_status.setText(f"当前版本 v{cur} · 尚未检查更新")
            hide_btn()
            return
        if err:
            self.lbl_update_status.setText(f"当前版本 v{cur} · 检查失败：{err}")
            hide_btn()
            return
        if ver and is_newer_version(ver, cur):
            notes = (data.get("notes") or "").strip().replace("\n", " ")
            if len(notes) > 60:
                notes = notes[:60] + "…"
            txt = f"发现新版本 v{ver}（当前 v{cur}）"
            if notes:
                txt += f" · {notes}"
            self.lbl_update_status.setText(txt)
            if btn is not None:
                btn.setText("下载并安装")
                btn.setEnabled(True)
                btn.setVisible(True)
        elif status == "up_to_date" or ver or data.get("last_success"):
            # 缓存记录的版本已不高于当前版本：按无更新处理
            self.lbl_update_status.setText(f"当前版本 v{cur} · 已是最新版本")
            hide_btn()
        else:
            self.lbl_update_status.setText(f"当前版本 v{cur} · 尚未检查更新")
            hide_btn()

    def _parse_update_json(self, out):
        for line in reversed((out or "").strip().splitlines()):
            line = line.strip()
            if line.startswith("{") and line.endswith("}"):
                try:
                    data = json.loads(line)
                    if isinstance(data, dict) and "status" in data:
                        return data
                except ValueError:
                    pass
        return None

    def _update_result_text(self, data):
        cur = data.get("current") or __version__
        status = data.get("status")
        if status == "error":
            return f"检查更新失败：{data.get('error', '未知错误')}"
        if status == "no_source":
            return ("当前为开发版本，尚未配置内置更新源；发布后默认从 GitHub Releases 检查更新，无需手动配置。")
        if status == "update_available":
            lines = [
                f"当前版本：v{cur}    最新版本：v{data.get('version', '')}",
            ]
            if data.get("published_at"):
                lines.append(f"发布时间：{data['published_at']}")
            if data.get("notes"):
                lines.append(f"\n更新说明：\n{data['notes']}")
            lines.append("\n点击「下载并安装」可自动下载并校验 SHA256，再通过系统授权安装。")
            if data.get("url"):
                lines.append(f"下载地址：{data['url']}")
            if data.get("sha256"):
                lines.append(f"SHA256：{data['sha256']}")
            return "\n".join(lines)
        return f"当前版本：v{cur}\n已是最新版本。"

    def _auto_check_update(self):
        """设置窗口打开后后台检查更新：每天最多一次，失败约 1 小时后重试（不阻塞输入）。"""
        if os.environ.get("RSTYPE_NO_UPDATE_CHECK") in ("1", "true", "True"):
            return
        try:
            cfg = load_settings()
        except Exception:
            return
        if cfg.get("CheckUpdate", "True") == "False":
            return
        if self._update_proc is not None:
            return
        exe = self._rstype_config_bin()
        if exe is None:
            return
        self.lbl_update_status.setText(f"当前版本 v{__version__} · 正在后台检查更新…")
        proc = QtCore.QProcess(self)
        proc.finished.connect(self._on_auto_check_finished)
        self._update_proc = proc
        proc.start(str(exe), ["check-update", "--auto", "--json"])

    def _on_auto_check_finished(self, code, _status):
        proc = self._update_proc
        self._update_proc = None
        if proc is None:
            return
        out = bytes(proc.readAllStandardOutput()).decode("utf-8", "replace").strip()
        data = self._parse_update_json(out)
        if data is not None:
            self._show_update_state(data, data.get("status"))
        elif code != 0:
            err = bytes(proc.readAllStandardError()).decode("utf-8", "replace").strip()
            if err:
                self.lbl_update_status.setText(f"当前版本 v{__version__} · 自动检查失败：{err}")

    def _on_check_update(self):
        self.lbl_update_status.setText(f"当前版本 v{__version__} · 正在检查更新…")
        QtWidgets.QApplication.processEvents()
        ok, out, err = self._run_config_cmd(["check-update", "--json"], timeout=20)
        data = self._parse_update_json(out)
        if data is not None:
            self._show_update_state(data, data.get("status"))
            text = self._update_result_text(data)
        else:
            text = (out or err or ("检查完成" if ok else "检查失败")).strip()
            self.lbl_update_status.setText(text.replace("\n", " "))
        ResultDialog(self, "检查更新", text).exec_()

    def _on_install_update(self):
        state = load_valid_update_state()
        ver = (state.get("version") or "").strip()
        if not ver:
            self._toast("当前没有可用更新，请先检查更新")
            self._show_update_state(state)
            return
        ok = ConfirmDialog.ask(
            self, "下载并安装更新",
            f"将下载 RsType v{ver} 更新包，校验 SHA256 后通过系统授权安装（需要管理员密码，安装后会重启 fcitx5）。确定继续？",
            confirm_label="下载并安装",
            danger=False,
        )
        if not ok:
            return
        exe = self._rstype_config_bin()
        if exe is None:
            ResultDialog(self, "更新失败", "找不到 rstype-config 命令").exec_()
            return
        if self._install_proc is not None:
            return
        self.btn_install_update.setEnabled(False)
        self.btn_install_update.setText("正在更新…")
        self.lbl_update_status.setText(f"正在下载并安装 v{ver}，如弹出管理员授权窗口请确认…")
        proc = QtCore.QProcess(self)
        proc.finished.connect(lambda code, _st: self._on_install_finished(code, ver))
        self._install_proc = proc
        proc.start(str(exe), ["update", "--install"])

    def _on_install_finished(self, code, ver):
        proc = self._install_proc
        self._install_proc = None
        out = bytes(proc.readAllStandardOutput()).decode("utf-8", "replace").strip() if proc else ""
        err = bytes(proc.readAllStandardError()).decode("utf-8", "replace").strip() if proc else ""
        if hasattr(self, "btn_install_update"):
            self.btn_install_update.setEnabled(True)
            self.btn_install_update.setText("下载并安装")
        if code == 0:
            if hasattr(self, "btn_install_update"):
                self.btn_install_update.setVisible(False)
            self.lbl_update_status.setText(f"当前版本 v{__version__} · 已安装更新 v{ver}")
            ResultDialog(self, "更新完成", out or f"已安装 RsType v{ver}。").exec_()
        else:
            text = "\n".join(x for x in (out, err) if x).strip() or "更新失败"
            last = text.splitlines()[-1][:90]
            self.lbl_update_status.setText(f"当前版本 v{__version__} · 更新失败：{last}")
            ResultDialog(self, "更新失败", text).exec_()

    def _on_run_doctor(self):
        ok, out, err = self._run_config_cmd(["doctor"], timeout=20)
        content = (out or err or "自检无输出")[:6000]
        ResultDialog(self, "环境自检", content).exec_()

    def _on_export_logs(self):
        ok, out, err = self._run_config_cmd(["logs"], timeout=20)
        msg = out or err or "导出失败"
        self._toast("诊断日志已导出")
        ResultDialog(self, "导出诊断日志", msg).exec_()

    def _on_reload_addons(self):
        ok, out, err = self._run_config_cmd(["reload"], timeout=10)
        self._toast("输入法配置已重新加载" if ok else "重新加载失败")

    def _on_reset_defaults(self):
        ok = ConfirmDialog.ask(
            self, "恢复默认设置",
            "将把 RsType 的配置项恢复为默认值（主题按跟随系统重新同步），不会删除常用语、学习记录和剪贴板历史。确定继续？",
            confirm_label="恢复默认",
        )
        if not ok:
            return
        try:
            write_ini_keys(rstype_conf_path(), dict(DEFAULT_RSTYPE))
            remove_ini_keys(rstype_conf_path(), OBSOLETE_RSTYPE_KEYS)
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
        pending_n = count_pending_words()
        about_txt = f"已学习 {count_learned_words()} 个词"
        if pending_n:
            about_txt += f"，{pending_n} 个待确认"
        set_row("user", str(up), about_txt)

    def _open_path(self, path):
        path = Path(path)
        path.mkdir(parents=True, exist_ok=True)
        QtGui.QDesktopServices.openUrl(QtCore.QUrl.fromLocalFile(str(path)))


class FirstRunWizard(FramedDialog):
    """首次运行向导：环境检查 → 基础偏好 → 完成并加入 fcitx5 输入法列表。"""

    def __init__(self, parent=None, reopened=False):
        self.reopened = reopened
        super().__init__(
            parent,
            title="RsType 设置向导" if reopened else "RsType 首次运行向导",
            object_name="wizard",
            spacing=14,
        )
        self.resize(640, 520)
        self.setMinimumSize(620, 500)
        self.root_layout.setContentsMargins(28, 24, 28, 20)
        self.cfg = load_settings()
        self._build_ui()
        self._sync_values()
        self._update_round_mask()

    def _build_ui(self):
        root = self.root_layout

        head = QtWidgets.QHBoxLayout()
        title_col = QtWidgets.QVBoxLayout()
        title_col.setSpacing(4)
        t = QtWidgets.QLabel("调整 RsType 基础设置" if self.reopened else "欢迎使用 RsType 输入法")
        t.setObjectName("wizardTitle")
        sub = QtWidgets.QLabel(
            "修改主题、标点与 Shift 切换，完成后立即生效。" if self.reopened
            else "几步完成基础设置：本地词库、无需账号、按你的习惯开始打字。"
        )
        sub.setObjectName("wizardSub")
        sub.setWordWrap(True)
        title_col.addWidget(t)
        title_col.addWidget(sub)
        head.addLayout(title_col, 1)
        btn_close = make_title_close(lambda: self._finish(False), self)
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
        card, cl = make_card(margins=(20, 16, 20, 16), spacing=12)
        self.wiz_theme = Segmented(["跟随系统", "浅色主题", "暗色主题"])
        self._wiz_row(cl, "候选窗主题", self.wiz_theme)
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
        self.chk_add_profile.setChecked(not self.reopened)
        self.chk_add_profile.setCursor(QtCore.Qt.PointingHandCursor)
        l3.addWidget(self.chk_add_profile)
        hint = QtWidgets.QLabel("下一步会写入设置并重载输入法；之后可随时在设置窗口中修改。")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        l3.addWidget(hint)
        l3.addStretch(1)
        self.stack.addWidget(p3)

        foot = QtWidgets.QHBoxLayout()
        self.btn_skip = make_button("稍后设置", "ghost", lambda: self._finish(False))
        self.btn_prev = make_button("上一步", "ghost", self._prev)
        self.btn_next = make_button("下一步", "primary", self._next)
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
            punct = "半角" if self.wiz_punct.current() == 1 else "全角"
            shift = ["左右 Shift", "仅左 Shift", "仅右 Shift", "关闭"][max(0, min(3, self.wiz_shift.current()))]
            self.wiz_summary.setText(
                f"即将应用：\n\n· 主题：{theme}\n· 中文标点：{punct}\n· 单按 Shift 切中英：{shift}"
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
            punct = "Halfwidth" if self.wiz_punct.current() == 1 else "Fullwidth"
            shift = {0: "Both", 1: "Left", 2: "Right", 3: "Off"}.get(self.wiz_shift.current(), "Both")
            try:
                write_ini_keys(rstype_conf_path(), {
                    "ThemeMode": mode,
                    "PunctuationStyle": punct,
                    "ShiftToggle": shift,
                })
                apply_theme_mode(mode)
            except OSError as e:
                ConfirmDialog.alert(self, "保存失败", f"写入配置失败：{e}")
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


class AccentCheckStyle(QtWidgets.QProxyStyle):
    """复选框指示器统一使用当前主题的强调色（避免系统默认强调色与界面其他位置不一致）。"""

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
                fill = QtGui.QColor(color("accent") if enabled else color("accent_disabled"))
                painter.setPen(QtCore.Qt.NoPen)
                painter.setBrush(fill)
                painter.drawRoundedRect(rect, 4, 4)
                pen = QtGui.QPen(QtGui.QColor(color("accent_on")), 1.8)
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
                    QtGui.QColor(color("accent") if hover else color("check_unchecked_border")), 1.4))
                painter.setBrush(QtGui.QColor(color("check_unchecked_bg")))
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
    icon = app_icon()
    if not icon.isNull():
        app.setWindowIcon(icon)
    app.setStyle(AccentCheckStyle())
    app.setStyleSheet(build_style_sheet(False))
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
