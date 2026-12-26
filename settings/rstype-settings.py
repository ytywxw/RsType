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
import datetime
import json
import math
import os
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import zlib
from pathlib import Path

from PyQt5 import QtCore, QtGui, QtWidgets

__version__ = "0.3.0"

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


def voice_models_dir():
    """已导入语音模型根目录（与 rstype-assist::voice::models_root 一致）。"""
    return data_dir() / "models" / "voice"


def translate_models_dir():
    """已导入本地翻译模型根目录（与 rstype-assist::local_translate::models_root 一致）。"""
    return data_dir() / "models" / "translate"


def _kill_model_proc(proc):
    """终止模型下载/导入子进程及其同组子进程（curl 等）。"""
    if proc is None:
        return
    try:
        os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
    except Exception:
        try:
            proc.terminate()
        except Exception:
            pass


def _model_proc_worker(task):
    """后台执行模型下载/导入子进程并收集输出（UI 线程经 QTimer 轮询 task）。"""
    proc = None
    try:
        proc = subprocess.Popen(
            task["cmd"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, start_new_session=True)
        task["proc"] = proc
        if task.get("cancel"):
            _kill_model_proc(proc)
        out = bytearray()
        fd = proc.stdout.fileno()
        while True:
            chunk = os.read(fd, 512)
            if not chunk:
                break
            out.extend(chunk)
            if len(out) > 16384:
                del out[:-8192]
            task["text"] = out.decode("utf-8", "replace")
        task["code"] = proc.wait()
    except Exception as e:
        task["error"] = str(e)
        task["code"] = -1
    finally:
        try:
            if proc is not None and proc.stdout is not None:
                proc.stdout.close()
        except Exception:
            pass
        task["done"] = True


# R-32：内置输入方案（id, 显示名）；与 crates/rstype-core/src/scheme.rs 保持一致
SCHEME_CHOICES = (
    ("full", "全拼（默认）"),
    ("natural", "自然码"),
    ("flypy", "小鹤双拼"),
    ("mspy", "微软双拼"),
    ("sogou", "搜狗双拼"),
    ("abc", "智能ABC"),
    ("ziguang", "紫光双拼"),
    ("jiajia", "拼音加加"),
    ("wubi86", "五笔86"),
    ("wubi98", "五笔98"),
)
WUBI_SCHEME_IDS = ("wubi86", "wubi98")
SHUANGPIN_CHOICES = tuple((k, label) for k, label in SCHEME_CHOICES if k not in ("full",) + WUBI_SCHEME_IDS)
WUBI_CHOICES = tuple((k, label) for k, label in SCHEME_CHOICES if k in WUBI_SCHEME_IDS)
SCHEME_FILE_MAGIC = b"RSSP"
SCHEME_FORMAT_VERSION = 1
SCHEME_KIND_MAPPING = 1
SCHEME_KIND_CODETABLE = 2


def scheme_candidates(scheme_id):
    if not scheme_id or any(ch not in "abcdefghijklmnopqrstuvwxyz0123456789_-" for ch in scheme_id):
        return []
    filename = scheme_id + ".scheme"
    env_dir = os.environ.get("RSTYPE_SCHEMES", "")
    if env_dir:
        return [Path(env_dir) / filename]
    return [
        data_dir() / "schemes" / filename,
        Path("/usr/share/rstype/schemes") / filename,
        Path("/usr/local/share/rstype/schemes") / filename,
    ]


def scheme_status(scheme_id):
    """校验方案数据是否可用，返回 (可用, 不可用原因)；与核心加载校验规则一致。"""
    if scheme_id == "full":
        return True, ""
    candidates = scheme_candidates(scheme_id)
    if not candidates:
        return False, "未知方案"
    reason = "未安装方案数据"
    for path in candidates:
        if not path.exists():
            continue
        try:
            raw = path.read_bytes()
        except OSError as exc:
            reason = f"读取失败：{exc}"
            continue
        if len(raw) < 20 or raw[:4] != SCHEME_FILE_MAGIC:
            reason = "数据损坏（文件标识不匹配）"
            continue
        version, kind, length, crc = struct.unpack_from("<IIII", raw, 4)
        if version != SCHEME_FORMAT_VERSION or kind not in (SCHEME_KIND_MAPPING, SCHEME_KIND_CODETABLE):
            reason = "数据版本或类型不受支持"
            continue
        if len(raw) != 20 + length:
            reason = "数据长度不一致"
            continue
        if (zlib.crc32(raw[20:]) & 0xFFFFFFFF) != crc:
            reason = "数据校验失败（CRC32 不匹配）"
            continue
        payload = raw[20:]
        if kind == SCHEME_KIND_MAPPING:
            text = payload.decode("utf-8", "replace")
            if not any(line.strip() == f"id={scheme_id}" for line in text.splitlines()):
                reason = "方案标识与文件名不一致"
                continue
        else:
            # 码表型：payload 以 u16 id 长度 + id 开头
            if len(payload) < 2:
                reason = "数据损坏（码表头过短）"
                continue
            id_len = struct.unpack_from("<H", payload, 0)[0]
            if id_len == 0 or 2 + id_len > len(payload):
                reason = "数据损坏（码表 id 长度非法）"
                continue
            try:
                data_id = payload[2:2 + id_len].decode("utf-8")
            except UnicodeDecodeError:
                reason = "数据损坏（码表 id 非 UTF-8）"
                continue
            if data_id != scheme_id:
                reason = "方案标识与文件名不一致"
                continue
        return True, ""
    return False, reason




def glyph_available():
    """u 模式字库 glyph.bin 是否可用（RSGL + 版本 1）。"""
    env = os.environ.get("RSTYPE_GLYPH", "")
    cands = [Path(env)] if env else [
        data_dir() / "glyph.bin",
        Path("/usr/share/rstype/glyph.bin"),
        Path("/usr/local/share/rstype/glyph.bin"),
    ]
    for p in cands:
        try:
            head = p.read_bytes()[:16]
        except OSError:
            continue
        if len(head) >= 8 and head[:4] == b"RSGL" and struct.unpack_from("<I", head, 4)[0] == 1:
            return True
    return False


def trad_available():
    """简繁映射表 trad.bin 是否可用（RSTRAD01 + 版本 1）。"""
    env = os.environ.get("RSTYPE_TRAD", "")
    cands = [Path(env)] if env else [
        data_dir() / "trad.bin",
        Path("/usr/share/rstype/trad.bin"),
        Path("/usr/local/share/rstype/trad.bin"),
    ]
    for p in cands:
        try:
            head = p.read_bytes()[:12]
        except OSError:
            continue
        if len(head) >= 12 and head[:8] == b"RSTRAD01" and struct.unpack_from("<I", head, 8)[0] == 1:
            return True
    return False


def stats_dir():
    env = os.environ.get("RSTYPE_STATS_DIR", "")
    if env:
        return Path(env)
    return data_dir() / "stats"


def load_stats_days():
    """读取按天统计文件（只取五个封闭计数/日期字段；损坏或非日期文件忽略）。"""
    d = stats_dir()
    days = []
    try:
        entries = list(d.iterdir())
    except OSError:
        return days
    for p in entries:
        if p.suffix != ".json" or not re.fullmatch(r"\d{4}-\d{2}-\d{2}", p.stem):
            continue
        try:
            data = json.loads(p.read_text(encoding="utf-8"))
        except Exception:
            continue
        if not isinstance(data, dict) or data.get("date") != p.stem:
            continue
        try:
            total_keys = max(0, int(data.get("total_keys", 0)))
            committed = max(0, int(data.get("committed_chars", 0)))
            active = max(0, int(data.get("active_seconds", 0)))
        except (TypeError, ValueError):
            continue
        raw_keys = data.get("keys")
        keys = {}
        if isinstance(raw_keys, dict):
            for k, v in raw_keys.items():
                if not isinstance(k, str) or len(k) > 16:
                    continue
                try:
                    n = int(v)
                except (TypeError, ValueError):
                    continue
                if n > 0:
                    keys[k] = keys.get(k, 0) + n
        days.append({
            "date": p.stem,
            "total_keys": total_keys,
            "committed_chars": committed,
            "active_seconds": active,
            "keys": keys,
        })
    days.sort(key=lambda x: x["date"])
    return days


def stats_summary():
    """统计只读汇总（今日/连续天数/累计/最近 7 天），口径与 rstype-stats 一致。"""
    today_date = datetime.date.today()
    today = today_date.isoformat()
    days = load_stats_days()
    by_date = {d["date"]: d for d in days}
    today_data = by_date.get(today, {
        "date": today, "total_keys": 0, "committed_chars": 0, "active_seconds": 0,
    })
    active = {
        d["date"] for d in days
        if d["total_keys"] > 0 or d["committed_chars"] > 0 or d["active_seconds"] > 0
    }
    if today in active:
        anchor = today_date
    else:
        anchor = today_date - datetime.timedelta(days=1)
    streak = 0
    while anchor.isoformat() in active:
        streak += 1
        anchor -= datetime.timedelta(days=1)
    total_keys = sum(d["total_keys"] for d in days)
    committed = sum(d["committed_chars"] for d in days)
    active_secs = sum(d["active_seconds"] for d in days)
    today_cpm = (today_data["committed_chars"] * 60 // today_data["active_seconds"]) if today_data["active_seconds"] else 0
    return {
        "today": today_data,
        "today_cpm": today_cpm,
        "tracked_days": len(days),
        "total_keys": total_keys,
        "committed_chars": committed,
        "active_seconds": active_secs,
        "streak_days": streak,
        "recent": days[-7:],
    }


HEATMAP_SCOPES = ("today", "7", "30", "all")


# 旧统计文件中的 Shift 组合符号标签 → 物理底键（新版核心已按物理键归并，这里兼容历史数据）
SHIFT_SYMBOL_TO_KEY = {
    "~": "`", "!": "1", "@": "2", "#": "3", "$": "4", "%": "5", "^": "6", "&": "7",
    "*": "8", "(": "9", ")": "0", "_": "-", "+": "=", "{": "[", "}": "]", "|": "\\",
    ":": ";", '"': "'", "<": ",", ">": ".", "?": "/",
}


def stats_key_counts(days=None, scope="7"):
    """汇总各键次数（仅键标签计数，不含输入内容或按键顺序）。
    scope: today 今日 / 7 近 7 天 / 30 近 30 天 / all 全部记录。"""
    if days is None:
        days = load_stats_days()
    today = datetime.date.today()
    if scope == "today":
        start, end = today, today
    elif scope == "30":
        start, end = today - datetime.timedelta(days=29), today
    elif scope == "all":
        start, end = None, today
    else:
        start, end = today - datetime.timedelta(days=6), today
    out = {}
    for day in days:
        try:
            d = datetime.date.fromisoformat(day["date"])
        except ValueError:
            continue
        if end is not None and d > end:
            continue
        if start is not None and d < start:
            continue
        for k, v in (day.get("keys") or {}).items():
            k = SHIFT_SYMBOL_TO_KEY.get(k, k)
            out[k] = out.get(k, 0) + int(v)
    # 兼容旧统计文件：左右 Shift（旧合并 shift / 旧 shift_l、shift_r）统一合并到 shift
    for _k in ("shift_l", "shift_r"):
        if _k in out:
            out["shift"] = out.get("shift", 0) + out.pop(_k)
    return out


def env_mode_state():
    """读取当前用户的环境切换状态（只读，不创建/修改任何文件）。"""
    cfg = config_dir() / "rstype"
    mode = "rstype"
    try:
        raw = (cfg / "env-mode").read_text(encoding="utf-8").strip().lower()
        if raw == "system":
            mode = "system"
    except OSError:
        pass
    snap_path = cfg / "env-snapshot.json"
    if not snap_path.exists():
        return {"mode": mode, "snapshot": False, "framework": "unknown", "baseline_found": False}
    try:
        data = json.loads(snap_path.read_text(encoding="utf-8"))
    except Exception:
        return {"mode": mode, "snapshot": True, "framework": "unknown", "baseline_found": False}
    if not isinstance(data, dict):
        return {"mode": mode, "snapshot": True, "framework": "unknown", "baseline_found": False}
    return {
        "mode": mode,
        "snapshot": True,
        "framework": str(data.get("framework", "unknown")),
        "baseline_found": bool(data.get("baseline_found", False)),
    }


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

    只信任来自网络地址（http/https）且版本严格高于当前版本的缓存；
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


def devlog_path():
    """N-06 开发者模式日志（仅记录上屏事件，明文 JSONL，0600）。"""
    return data_dir() / "devlog.jsonl"


def devlog_rotated_path():
    return devlog_path().with_name(devlog_path().name + ".1")


def devlog_stats():
    """返回 (条数, 占用字节数)，含轮转备份 .1。"""
    entries = 0
    total_bytes = 0
    for p in (devlog_path(), devlog_rotated_path()):
        try:
            raw = p.read_bytes()
        except OSError:
            continue
        total_bytes += len(raw)
        entries += sum(1 for line in raw.splitlines() if line.strip())
    return entries, total_bytes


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


def assist_byok_path():
    """智能助手 BYOK 配置（0600，翻译与 AI 润色共用）。"""
    return config_dir() / "rstype" / "assist-byok.conf"


def rstype_assist_bin():
    """定位 rstype-assist（内置智能助手 CLI），找不到时返回 None。"""
    env = os.environ.get("RSTYPE_ASSIST_BIN", "").strip()
    if env and Path(env).exists():
        return Path(env)
    here = Path(__file__).resolve().parent
    cands = []
    exe_dir = Path(sys.argv[0]).resolve().parent if sys.argv and sys.argv[0] else None
    if exe_dir:
        cands.append(exe_dir / "rstype-assist")
    cands.extend([
        here / "rstype-assist",
        here.parent / "target" / "release" / "rstype-assist",
        Path.home() / ".local" / "bin" / "rstype-assist",
        Path("/usr/local/bin/rstype-assist"),
        Path("/usr/bin/rstype-assist"),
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
    "AutoSpaceCJKAlpha": "False",
    "AutoSpaceCJKDigit": "False",
    "SemicolonSelect": "False",
    "PreSegment": "True",
    "SyllableSeparator": "Apostrophe",
    "CursorMoveMode": "False",
    "TraditionalOutput": "False",
    "DeveloperMode": "False",
    "AssistVoiceEnabled": "False",
    "AssistTranslateEnabled": "False",
    "AssistPolishEnabled": "False",
    "AssistVoiceConsent": "False",
    "AssistTranslateConsent": "False",
    "AssistPolishConsent": "False",
    "AssistTranslateTarget": "Auto",
    "AssistTranslateFormal": "False",
    "AssistTranslateKey": "Shift",
    "AssistTranslateBackend": "Byok",
    "UmodeEnabled": "True",
    "WubiAutoCommit": "True",
    "WubiShowRemaining": "True",
    "StatsEnabled": "False",
    "StatsRetentionDays": "90",
    "Scheme": "full",
    "UpdateUrl": "",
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


TRANSLATE_KEY_NAMES = {
    "f1": "F1", "f2": "F2", "f3": "F3", "f4": "F4", "f5": "F5", "f6": "F6",
    "f7": "F7", "f8": "F8", "f9": "F9", "f10": "F10", "f11": "F11", "f12": "F12",
    "f13": "F13", "f14": "F14", "f15": "F15", "f16": "F16", "f17": "F17",
    "f18": "F18", "f19": "F19", "f20": "F20", "f21": "F21", "f22": "F22",
    "f23": "F23", "f24": "F24",
    "control_l": "Control_L", "control_r": "Control_R",
    "meta_l": "Meta_L", "meta_r": "Meta_R",
    "alt_l": "Alt_L", "alt_r": "Alt_R",
    "super_l": "Super_L", "super_r": "Super_R",
    "caps_lock": "Caps_Lock", "num_lock": "Num_Lock", "scroll_lock": "Scroll_Lock",
    "pause": "Pause", "print": "Print", "menu": "Menu",
}
TRANSLATE_KEY_SYMS = {
    "F1": 0xffbe, "F2": 0xffbf, "F3": 0xffc0, "F4": 0xffc1, "F5": 0xffc2, "F6": 0xffc3,
    "F7": 0xffc4, "F8": 0xffc5, "F9": 0xffc6, "F10": 0xffc7, "F11": 0xffc8, "F12": 0xffc9,
    "F13": 0xffca, "F14": 0xffcb, "F15": 0xffcc, "F16": 0xffcd, "F17": 0xffce,
    "F18": 0xffcf, "F19": 0xffd0, "F20": 0xffd1, "F21": 0xffd2, "F22": 0xffd3,
    "F23": 0xffd4, "F24": 0xffd5,
    "Control_L": 0xffe3, "Control_R": 0xffe4, "Meta_L": 0xffe7, "Meta_R": 0xffe8,
    "Alt_L": 0xffe9, "Alt_R": 0xffea, "Super_L": 0xffeb, "Super_R": 0xffec,
    "Caps_Lock": 0xffe5, "Num_Lock": 0xff7f, "Scroll_Lock": 0xff14,
    "Pause": 0xff13, "Print": 0xff61, "Menu": 0xff67,
}
TRANSLATE_KEY_ALIASES = {
    "ctrl_l": "Control_L", "ctrl_r": "Control_R",
    "alt_l": "Alt_L", "alt_r": "Alt_R", "super_l": "Super_L", "super_r": "Super_R",
    "capslock": "Caps_Lock", "numlock": "Num_Lock", "scrolllock": "Scroll_Lock",
}


def normalize_translate_key(raw):
    """规范化互译快捷键（与 Rust rstype_config::keys 一致）；返回 (ok, 规范化值或错误说明)。"""
    k = str(raw or "").strip()
    if not k:
        return False, "互译快捷键不能为空（可用 Shift、off，或 F1–F24 / Control_R 等按键）"
    lower = k.lower()
    if lower in ("shift", "single", "single_shift"):
        return True, "Shift"
    if lower in ("off", "none", "disabled", "disable"):
        return True, "off"
    alias = TRANSLATE_KEY_ALIASES.get(lower, k)
    canon = TRANSLATE_KEY_NAMES.get(alias.lower())
    if canon is None and lower.startswith("0x"):
        hx = lower[2:]
        if hx and len(hx) <= 8 and all(c in "0123456789abcdef" for c in hx):
            sym = int(hx, 16)
            for name, val in TRANSLATE_KEY_SYMS.items():
                if val == sym:
                    canon = name
                    break
    if canon is None:
        return False, "格式无效：可用 Shift/off，或 F1–F24、Control_R、Alt_L、Super_L、Caps_Lock 等按键，或 0x 开头的 keysym"
    return True, canon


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


def first_run_pending_marker():
    """安装/会话启动器在写入 rstype.conf 之前放置：记录“本机是全新安装，尚未完成引导”。"""
    return data_dir() / "first-run-pending"


def is_first_run():
    if first_run_marker().exists():
        return False
    # 新安装时启动器会先写 rstype.conf，因此不能只看配置是否存在；
    # 由安装/会话启动器在首次写配置前放置 first-run-pending 作为明确标记。
    if first_run_pending_marker().exists():
        return True
    return (
        not rstype_conf_path().exists()
        and not legacy_rstype_conf_path().exists()
    )


def mark_first_run_done():
    try:
        marker = first_run_marker()
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.write_text("done\n", encoding="utf-8")
        try:
            first_run_pending_marker().unlink()
        except FileNotFoundError:
            pass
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


# ---------------------------------------------------------------------------
# 剪贴板历史（独立服务协议 + 本地文件只读回退）
# ---------------------------------------------------------------------------

def clipboardd_socket_path():
    """独立剪贴板服务 IPC socket 路径（与服务端保持同一规则，可由环境变量覆盖）。"""
    v = os.environ.get("RSTYPE_CLIPBOARDD_SOCK")
    if v:
        return Path(v)
    base = os.environ.get("XDG_CACHE_HOME")
    cache = Path(base) if base else Path.home() / ".cache"
    return cache / "rstype" / "clipboardd.sock"


def clipboardd_request(payload, timeout=0.35):
    """向 rstype-clipboardd 发送一条请求帧（u32 大端长度 + UTF-8 负载），返回响应文本；不可达返回 None。"""
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(timeout)
    try:
        sock.connect(str(clipboardd_socket_path()))
        data = payload.encode("utf-8")
        sock.sendall(struct.pack(">I", len(data)) + data)

        def _recv_exact(n):
            buf = bytearray()
            while len(buf) < n:
                chunk = sock.recv(n - len(buf))
                if not chunk:
                    return None
                buf.extend(chunk)
            return bytes(buf)

        head = _recv_exact(4)
        if head is None:
            return None
        length = struct.unpack(">I", head)[0]
        if length > 8 * 1024 * 1024:
            return None
        body = _recv_exact(length)
        return body.decode("utf-8", "replace") if body is not None else None
    except OSError:
        return None
    finally:
        try:
            sock.close()
        except OSError:
            pass


def _clip_unescape(s):
    out = []
    i = 0
    while i < len(s):
        if s[i] == "\\" and i + 1 < len(s):
            n = s[i + 1]
            out.append({"n": "\n", "r": "\r", "t": "\t", "\\": "\\"}.get(n, "\\" + n))
            i += 2
        else:
            out.append(s[i])
            i += 1
    return "".join(out)


def load_clipboard_entries():
    """读取剪贴板历史，返回 (entries, via_service)。
    entries 为 [{text, pinned, ts, is_image}]；优先请求独立剪贴板服务 LIST，
    服务不可达时回退只读解析本地 clipboard.tsv（置顶优先、按时间倒序、最多 50 条）。"""
    resp = clipboardd_request("LIST")
    if resp is not None:
        lines = resp.splitlines()
        if lines and lines[0] == "LIST":
            entries = []
            for line in lines[1:]:
                if not line:
                    continue
                parts = line.split("\t")
                if len(parts) < 4 or parts[0] not in ("TEXT", "IMAGE"):
                    continue
                try:
                    text = bytes.fromhex(parts[1]).decode("utf-8")
                    ts = int(parts[3])
                except (ValueError, UnicodeDecodeError):
                    continue
                if not text:
                    continue
                entries.append({"text": text, "pinned": parts[2] == "1",
                                "ts": ts, "is_image": parts[0] == "IMAGE"})
            return entries, True
    path = data_dir() / "clipboard.tsv"
    entries = []
    try:
        text = path.read_text(encoding="utf-8")
    except OSError:
        return entries, False
    for line in text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("\t", 2)
        if len(parts) < 3:
            continue
        flag, ts_raw, body = parts
        if flag not in ("u", "p", "i", "P", "I"):
            continue
        try:
            ts = int(ts_raw)
        except ValueError:
            ts = 0
        decoded = _clip_unescape(body)
        if not decoded:
            continue
        is_image = flag in ("i", "I", "P")
        if is_image and not Path(decoded).exists():
            continue
        entries.append({"text": decoded, "pinned": flag in ("p", "P"),
                        "ts": ts, "is_image": is_image})
    entries.sort(key=lambda e: (not e["pinned"], -e["ts"]))
    return entries[:50], False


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

HEATMAP_ROWS = [
    [("`", "`", 1.0), ("1", "1", 1.0), ("2", "2", 1.0), ("3", "3", 1.0), ("4", "4", 1.0),
     ("5", "5", 1.0), ("6", "6", 1.0), ("7", "7", 1.0), ("8", "8", 1.0), ("9", "9", 1.0),
     ("0", "0", 1.0), ("-", "-", 1.0), ("=", "=", 1.0), ("⌫", "backspace", 1.7)],
    [("Tab", "tab", 1.6), ("Q", "q", 1.0), ("W", "w", 1.0), ("E", "e", 1.0), ("R", "r", 1.0),
     ("T", "t", 1.0), ("Y", "y", 1.0), ("U", "u", 1.0), ("I", "i", 1.0), ("O", "o", 1.0),
     ("P", "p", 1.0), ("[", "[", 1.0), ("]", "]", 1.0), ("\\", "\\", 1.3)],
    [("Caps", "capslock", 1.9), ("A", "a", 1.0), ("S", "s", 1.0), ("D", "d", 1.0), ("F", "f", 1.0),
     ("G", "g", 1.0), ("H", "h", 1.0), ("J", "j", 1.0), ("K", "k", 1.0), ("L", "l", 1.0),
     (";", ";", 1.0), ("'", "'", 1.0), ("Enter", "enter", 2.0)],
    [("Shift", "shift", 2.5), ("Z", "z", 1.0), ("X", "x", 1.0), ("C", "c", 1.0), ("V", "v", 1.0),
     ("B", "b", 1.0), ("N", "n", 1.0), ("M", "m", 1.0), (",", ",", 1.0), (".", ".", 1.0),
     ("/", "/", 1.0), ("Shift", "shift", 2.5)],
    [("Ctrl", "ctrl", 1.5), ("Win", "win", 1.5), ("Alt", "alt", 1.5), ("Space", "space", 5.2),
     ("Alt", "alt", 1.5), ("Win", "win", 1.5), ("Ctrl", "ctrl", 1.5), ("Menu", "menu", 1.5)],
    [("Esc", "esc", 1.3), ("←", "left", 1.1), ("↓", "down", 1.1), ("↑", "up", 1.1),
     ("→", "right", 1.1), ("Del", "delete", 1.3), ("其他", "other", 3.0)],
]
HEATMAP_KEY_NAMES = {
    "space": "空格", "enter": "回车", "backspace": "退格", "tab": "Tab",
    "shift": "Shift（左右合计）", "capslock": "CapsLock", "ctrl": "Ctrl（左右合计）",
    "win": "Win（左右合计）", "alt": "Alt（左右合计）", "menu": "Menu",
    "esc": "Esc", "delete": "Delete", "left": "←", "right": "→",
    "up": "↑", "down": "↓", "other": "其他",
}


class KeyHeatmapWidget(QtWidgets.QWidget):
    """按键热力图：只根据按天统计文件的 keys 计数绘制，不接触输入内容。"""

    def __init__(self, parent=None):
        super().__init__(parent)
        self._counts = {}
        self._rects = []
        self.setMouseTracking(True)
        self.setMinimumHeight(210)
        self.setSizePolicy(QtWidgets.QSizePolicy.Expanding, QtWidgets.QSizePolicy.Fixed)

    def set_counts(self, counts):
        clean = {}
        for k, v in (counts or {}).items():
            try:
                n = int(v)
            except (TypeError, ValueError):
                continue
            if n > 0:
                clean[str(k)] = n
        self._counts = clean
        QtWidgets.QToolTip.hideText()
        self.update()

    def counts(self):
        return dict(self._counts)

    @staticmethod
    def _c(token, fallback):
        try:
            c = QtGui.QColor(color(token))
        except Exception:
            c = QtGui.QColor()
        return c if c.isValid() else QtGui.QColor(fallback)

    @staticmethod
    def _mix(a, b, t):
        t = max(0.0, min(1.0, t))
        return QtGui.QColor(
            int(a.red() + (b.red() - a.red()) * t),
            int(a.green() + (b.green() - a.green()) * t),
            int(a.blue() + (b.blue() - a.blue()) * t),
        )

    def paintEvent(self, _event):
        p = QtGui.QPainter(self)
        p.setRenderHint(QtGui.QPainter.Antialiasing, True)
        w, h = self.width(), self.height()
        margin, gap = 6.0, 4.0
        rows = HEATMAP_ROWS
        max_sum = max(sum(k[2] for k in row) for row in rows)
        avail = max(40.0, w - 2 * margin)
        unit = avail / max_sum
        row_h = max(18.0, (h - 2 * margin - gap * (len(rows) - 1)) / len(rows))
        base = self._c("keycap_bg", "#F2F3F5")
        border = self._c("keycap_border", "#E5E6EB")
        accent = self._c("accent", "#03A9F4")
        text = self._c("text", "#1F2329")
        muted = self._c("text_muted", "#86909C")
        on_accent = self._c("accent_on", "#FFFFFF")
        max_count = max(self._counts.values()) if self._counts else 0
        total = sum(self._counts.values())
        self._rects = []
        font = self.font()
        font.setPointSizeF(max(7.0, min(9.0, row_h * 0.30)))
        for ri, row in enumerate(rows):
            y = margin + ri * (row_h + gap)
            row_w = sum(k[2] for k in row) * unit
            x = margin + (avail - row_w) / 2.0
            for label, stat_key, weight in row:
                kw = max(8.0, weight * unit - gap)
                rect = QtCore.QRectF(x, y, kw, row_h)
                count = self._counts.get(stat_key, 0) if stat_key else 0
                t = 0.0
                if max_count > 0 and count > 0:
                    t = math.log1p(count) / math.log1p(max_count)
                if stat_key is None:
                    fill = self._mix(base, self._c("window_bg", "#F5F6F7"), 0.55)
                    pen_c = self._mix(border, base, 0.5)
                elif count <= 0:
                    fill = base
                    pen_c = border
                else:
                    fill = self._mix(self._mix(base, accent, 0.18), accent, 0.82 * t)
                    pen_c = self._mix(border, accent, 0.45 + 0.5 * t)
                p.setBrush(fill)
                p.setPen(QtGui.QPen(pen_c, 1.0))
                p.drawRoundedRect(rect, 4.5, 4.5)
                if label:
                    p.setFont(font)
                    if stat_key is None or count <= 0:
                        p.setPen(self._mix(muted, text, 0.55))
                    else:
                        p.setPen(on_accent if t > 0.55 else text)
                    p.drawText(rect, QtCore.Qt.AlignCenter, label)
                if stat_key:
                    self._rects.append((rect, stat_key, count))
                x += weight * unit
        p.end()

    def mouseMoveEvent(self, event):
        pos = event.pos()
        total = sum(self._counts.values())
        for rect, stat_key, count in self._rects:
            if rect.contains(pos.x(), pos.y()):
                name = HEATMAP_KEY_NAMES.get(stat_key, stat_key.upper() if len(stat_key) == 1 else stat_key)
                share = f"（占 {count * 100.0 / total:.1f}%）" if total and count else ""
                QtWidgets.QToolTip.showText(event.globalPos(), f"{name}：{count} 次{share}", self)
                return
        QtWidgets.QToolTip.hideText()
        super().mouseMoveEvent(event)

    def leaveEvent(self, event):
        QtWidgets.QToolTip.hideText()
        super().leaveEvent(event)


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

    def set_item_enabled(self, idx, enabled):
        if 0 <= idx < len(self._buttons):
            self._buttons[idx].setEnabled(bool(enabled))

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
    使预览看到的卡片、选中胶囊、序号弱化、候选间距与右侧向下展开箭头和真实候选窗一致。"""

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

    def _draw_arrow(self, p, cx, cy, alpha, rgb):
        color = QtGui.QColor(rgb)
        color.setAlphaF(max(0.0, min(1.0, alpha)))
        pen = QtGui.QPen(color, 1.6)
        pen.setCapStyle(QtCore.Qt.RoundCap)
        pen.setJoinStyle(QtCore.Qt.RoundJoin)
        p.setPen(pen)
        p.setBrush(QtCore.Qt.NoBrush)
        # 与经典界面下拉箭头一致：14×14 向下折线（提示可按 ↓ 展开候选网格）
        pts = [(3.75, 5.25), (7.0, 9.25), (10.25, 5.25)]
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
        arrow_reserve = self._ARROW + pad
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

        # 右侧向下展开箭头（与真实候选窗一致：单个向下箭头，点击/按 ↓ 展开网格）
        arrow_rgb = color("candidate_arrow", self.dark)
        cy = y + card_h / 2.0
        next_cx = x + card_w - pad - self._ARROW / 2.0
        self._draw_arrow(p, next_cx, cy, 0.85, arrow_rgb)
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


class _SelectPopup(QtWidgets.QWidget):
    """自绘下拉列表浮层：圆角卡片、主题色高亮/选中标记，不依赖 QComboBox 原生弹层。"""

    picked = QtCore.pyqtSignal(int)
    ROW_H = 34
    PAD = 6

    def __init__(self, owner):
        super().__init__(None, QtCore.Qt.Popup | QtCore.Qt.FramelessWindowHint |
                         QtCore.Qt.NoDropShadowWindowHint)
        self.setAttribute(QtCore.Qt.WA_TranslucentBackground, True)
        self.setMouseTracking(True)
        self.setFocusPolicy(QtCore.Qt.StrongFocus)
        self._owner = owner
        self._items = [dict(it) for it in owner._items]
        self._hover = owner.currentIndex()
        if self._hover < 0:
            self._hover = self._next_enabled(0, 1)
        fm = owner.fontMetrics()
        widths = [fm.horizontalAdvance(it["text"]) for it in self._items] or [140]
        w = max(owner.width(), max(widths) + 56, 180)
        w = min(max(w, 180), 380)
        h = self.PAD * 2 + max(1, len(self._items)) * self.ROW_H
        self.setFixedSize(w, h)
        apply_round_mask(self, 10)

    def _next_enabled(self, start, step):
        n = len(self._items)
        if n == 0:
            return -1
        i = start
        for _ in range(n):
            if 0 <= i < n and self._items[i]["enabled"]:
                return i
            i += step
        return -1

    def _row_at(self, y):
        if y < self.PAD:
            return -1
        idx = int((y - self.PAD) // self.ROW_H)
        if 0 <= idx < len(self._items):
            return idx
        return -1

    def paintEvent(self, event):
        painter = QtGui.QPainter(self)
        painter.setRenderHint(QtGui.QPainter.Antialiasing, True)
        rect = QtCore.QRectF(self.rect()).adjusted(0.5, 0.5, -0.5, -0.5)
        painter.setPen(QtGui.QPen(QtGui.QColor(color("card_border")), 1.0))
        painter.setBrush(QtGui.QColor(color("card_bg")))
        painter.drawRoundedRect(rect, 10, 10)
        fm = self.fontMetrics()
        for i, item in enumerate(self._items):
            row = QtCore.QRectF(6, self.PAD + i * self.ROW_H, self.width() - 12, self.ROW_H)
            enabled = item["enabled"]
            hovered = (i == self._hover) and enabled
            if hovered:
                painter.setPen(QtCore.Qt.NoPen)
                painter.setBrush(QtGui.QColor(color("accent_soft")))
                painter.drawRoundedRect(row.adjusted(0, 2, 0, -2), 7, 7)
            selected = (i == self._owner.currentIndex())
            if not enabled:
                text_color = color("input_disabled_text")
            elif hovered or selected:
                text_color = color("accent_text")
            else:
                text_color = color("text")
            font = QtGui.QFont(self.font())
            font.setBold(selected)
            painter.setFont(font)
            painter.setPen(QtGui.QColor(text_color))
            text_rect = row.adjusted(12, 0, -28, 0)
            shown = painter.fontMetrics().elidedText(item["text"], QtCore.Qt.ElideRight,
                                                     int(text_rect.width()))
            painter.drawText(text_rect, QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, shown)
            if selected and enabled:
                painter.setPen(QtGui.QPen(QtGui.QColor(color("accent")), 1.8,
                                          QtCore.Qt.SolidLine, QtCore.Qt.RoundCap, QtCore.Qt.RoundJoin))
                painter.setBrush(QtCore.Qt.NoBrush)
                cx, cy = row.right() - 14, row.center().y()
                path = QtGui.QPainterPath()
                path.moveTo(cx - 5, cy)
                path.lineTo(cx - 1, cy + 4)
                path.lineTo(cx + 5, cy - 4)
                painter.drawPath(path)

    def mouseMoveEvent(self, event):
        idx = self._row_at(int(event.pos().y()))
        if idx >= 0 and idx != self._hover:
            self._hover = idx
            self.update()
        tip = self._items[idx].get("tooltip", "") if 0 <= idx < len(self._items) else ""
        if tip:
            QtWidgets.QToolTip.showText(event.globalPos(), tip, self)
        else:
            QtWidgets.QToolTip.hideText()
        super().mouseMoveEvent(event)

    def leaveEvent(self, event):
        QtWidgets.QToolTip.hideText()
        super().leaveEvent(event)

    def mouseReleaseEvent(self, event):
        if event.button() == QtCore.Qt.LeftButton:
            idx = self._row_at(int(event.pos().y()))
            if 0 <= idx < len(self._items) and self._items[idx]["enabled"]:
                self.picked.emit(idx)
                self.close()
                return
        super().mouseReleaseEvent(event)

    def keyPressEvent(self, event):
        key = event.key()
        if key in (QtCore.Qt.Key_Escape, QtCore.Qt.Key_Tab, QtCore.Qt.Key_Backtab):
            self.close()
            event.accept()
            return
        if key in (QtCore.Qt.Key_Down, QtCore.Qt.Key_Up):
            step = 1 if key == QtCore.Qt.Key_Down else -1
            nxt = self._next_enabled(self._hover + step, step)
            if nxt >= 0:
                self._hover = nxt
                self.update()
            event.accept()
            return
        if key in (QtCore.Qt.Key_Return, QtCore.Qt.Key_Enter, QtCore.Qt.Key_Space):
            if 0 <= self._hover < len(self._items) and self._items[self._hover]["enabled"]:
                self.picked.emit(self._hover)
            self.close()
            event.accept()
            return
        super().keyPressEvent(event)

    def closeEvent(self, event):
        QtWidgets.QToolTip.hideText()
        if getattr(self._owner, "_popup", None) is self:
            self._owner._popup = None
            self._owner.setFocus(QtCore.Qt.PopupFocusReason)
            self._owner.update()
        super().closeEvent(event)


class SelectBox(QtWidgets.QWidget):
    """自绘单选下拉框：统一圆角/主题配色，支持禁用项与说明提示（替代 QComboBox 原生样式）。"""

    currentIndexChanged = QtCore.pyqtSignal(int)

    def __init__(self, parent=None):
        super().__init__(parent)
        self._items = []
        self._current = -1
        self._popup = None
        self._hover = False
        self.setCursor(QtCore.Qt.PointingHandCursor)
        self.setFocusPolicy(QtCore.Qt.StrongFocus)
        self.setMouseTracking(True)
        self.setFixedHeight(34)
        self.setSizePolicy(QtWidgets.QSizePolicy.Fixed, QtWidgets.QSizePolicy.Fixed)
        self.setFixedWidth(196)

    def clear(self):
        self._close_popup()
        self._items = []
        self._current = -1
        self._sync_width()
        self.update()

    def addItem(self, text, data=None, enabled=True, tooltip=""):
        self._items.append({"text": str(text), "data": data, "enabled": bool(enabled),
                            "tooltip": tooltip or ""})
        if self._current < 0 and self._items:
            self._current = 0
        self._sync_width()
        self.update()

    def count(self):
        return len(self._items)

    def itemText(self, idx):
        return self._items[idx]["text"] if 0 <= idx < len(self._items) else ""

    def itemData(self, idx):
        return self._items[idx]["data"] if 0 <= idx < len(self._items) else None

    def itemEnabled(self, idx):
        return bool(self._items[idx]["enabled"]) if 0 <= idx < len(self._items) else False

    def itemTooltip(self, idx):
        return self._items[idx]["tooltip"] if 0 <= idx < len(self._items) else ""

    def currentIndex(self):
        return self._current

    def setCurrentIndex(self, idx):
        if idx < -1 or idx >= len(self._items):
            idx = -1
        if idx == self._current:
            self.update()
            return
        self._current = idx
        self.update()
        if not self.signalsBlocked():
            self.currentIndexChanged.emit(idx)

    def _sync_width(self):
        fm = self.fontMetrics()
        widths = [fm.horizontalAdvance(it["text"]) for it in self._items] or [120]
        self.setFixedWidth(min(max(max(widths) + 52, 196), 360))

    def setEnabled(self, on):
        super().setEnabled(on)
        if not on:
            self._close_popup()
        self.update()

    def _open_popup(self):
        if not self.isEnabled() or not self._items:
            return
        self._close_popup()
        popup = _SelectPopup(self)
        popup.picked.connect(self._on_picked)
        self._popup = popup
        gpos = self.mapToGlobal(QtCore.QPoint(0, self.height() + 4))
        app = QtWidgets.QApplication.instance()
        screen = app.screenAt(gpos) if app is not None else None
        if screen is not None:
            avail = screen.availableGeometry()
            x = min(max(gpos.x(), avail.left()), avail.right() - popup.width())
            y = gpos.y()
            if y + popup.height() > avail.bottom():
                y = self.mapToGlobal(QtCore.QPoint(0, 0)).y() - popup.height() - 4
            popup.move(x, y)
        else:
            popup.move(gpos)
        popup.show()
        popup.setFocus(QtCore.Qt.PopupFocusReason)
        self.update()

    def _close_popup(self):
        if self._popup is not None:
            p = self._popup
            self._popup = None
            p.close()
        self.update()

    def _on_picked(self, idx):
        if 0 <= idx < len(self._items) and self._items[idx]["enabled"]:
            if idx != self._current:
                self._current = idx
                self.update()
                if not self.signalsBlocked():
                    self.currentIndexChanged.emit(idx)
            else:
                self.update()
        self._popup = None
        self.update()

    def paintEvent(self, event):
        painter = QtGui.QPainter(self)
        painter.setRenderHint(QtGui.QPainter.Antialiasing, True)
        rect = QtCore.QRectF(self.rect()).adjusted(0.5, 0.5, -0.5, -0.5)
        enabled = self.isEnabled()
        active = self.hasFocus() or self._popup is not None
        if not enabled:
            bg, border = color("control_disabled_bg"), color("control_disabled_border")
        else:
            bg = color("control_focus_bg") if active else color("control_bg")
            border = color("accent") if (active or self._hover) else color("control_border")
        painter.setPen(QtGui.QPen(QtGui.QColor(border), 1.0))
        painter.setBrush(QtGui.QColor(bg))
        painter.drawRoundedRect(rect, 8, 8)
        text_color = color("input_disabled_text") if not enabled else color("text")
        painter.setPen(QtGui.QColor(text_color))
        fm = painter.fontMetrics()
        txt = self.itemText(self._current) if self._current >= 0 else ""
        if self._current >= 0 and not self.itemEnabled(self._current):
            painter.setPen(QtGui.QColor(color("input_disabled_text")))
        text_rect = rect.adjusted(11, 0, -34, 0)
        shown = fm.elidedText(txt, QtCore.Qt.ElideRight, int(text_rect.width()))
        painter.drawText(text_rect, QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, shown)
        arrow_color = color("input_disabled_text") if not enabled else color("text_muted")
        pen = QtGui.QPen(QtGui.QColor(arrow_color), 1.7, QtCore.Qt.SolidLine,
                         QtCore.Qt.RoundCap, QtCore.Qt.RoundJoin)
        painter.setPen(pen)
        painter.setBrush(QtCore.Qt.NoBrush)
        cx = rect.right() - 16
        cy = rect.center().y()
        path = QtGui.QPainterPath()
        if self._popup is not None:
            path.moveTo(cx - 4.5, cy + 2.5)
            path.lineTo(cx, cy - 2)
            path.lineTo(cx + 4.5, cy + 2.5)
        else:
            path.moveTo(cx - 4.5, cy - 2)
            path.lineTo(cx, cy + 2.5)
            path.lineTo(cx + 4.5, cy - 2)
        painter.drawPath(path)

    def enterEvent(self, event):
        self._hover = True
        self.update()
        super().enterEvent(event)

    def leaveEvent(self, event):
        self._hover = False
        self.update()
        super().leaveEvent(event)

    def focusInEvent(self, event):
        self.update()
        super().focusInEvent(event)

    def focusOutEvent(self, event):
        self.update()
        super().focusOutEvent(event)

    def mousePressEvent(self, event):
        if event.button() == QtCore.Qt.LeftButton and self.isEnabled():
            if self._popup is not None:
                self._close_popup()
            else:
                self._open_popup()
            event.accept()
            return
        super().mousePressEvent(event)

    def keyPressEvent(self, event):
        key = event.key()
        if self.isEnabled() and key in (QtCore.Qt.Key_Return, QtCore.Qt.Key_Enter,
                                       QtCore.Qt.Key_Space, QtCore.Qt.Key_Down):
            self._open_popup()
            event.accept()
            return
        if self.isEnabled() and key in (QtCore.Qt.Key_Up,):
            for idx in range(self._current - 1, -1, -1):
                if self.itemEnabled(idx):
                    self.setCurrentIndex(idx)
                    break
            event.accept()
            return
        super().keyPressEvent(event)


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
        btns.addStretch(1)
        btns.addWidget(self.btn_clear)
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
             ("phrases", "常用语"), ("stats", "统计"), ("assist", "智能助手"),
             ("advanced", "高级"), ("about", "关于")]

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
#shortcutTag { font-size: 11px; color: @{text_muted}; background: @{seg_bg}; border-radius: 5px; padding: 2px 7px; }
#status { font-size: 12px; color: @{accent_text}; background: @{status_bg}; border: 1px solid @{status_border};
          border-radius: 8px; padding: 5px 12px; }
QLineEdit { background: @{control_bg}; border: 1px solid @{control_border}; border-radius: 8px;
            padding: 7px 10px; font-size: 13px; color: @{text}; selection-background-color: @{accent};
            selection-color: @{accent_on}; }
QLineEdit:focus { border: 1px solid @{accent}; background: @{control_focus_bg}; }
QPushButton#primary { background: @{accent}; color: @{accent_on}; border: none; border-radius: 8px;
                      padding: 6px 16px; font-size: 13px; font-weight: 600; }
QPushButton#primary:hover { background: @{accent_hover}; }
QPushButton#primary:pressed { background: @{accent_pressed}; }
QPushButton#ghost { background: @{secondary_bg}; color: @{ghost_text}; border: 1px solid @{control_border};
                    border-radius: 8px; padding: 6px 13px; font-size: 13px; }
QPushButton#ghost:hover { background: @{ghost_hover_bg}; }
QPushButton#ghost:disabled, QPushButton#danger:disabled { color: @{text_disabled}; background: @{control_disabled_bg}; border-color: @{control_disabled_border}; }
QLineEdit:disabled { color: @{input_disabled_text}; background: @{control_disabled_bg}; border-color: @{control_disabled_border}; }
QPushButton#danger { background: @{secondary_bg}; color: @{danger}; border: 1px solid @{danger_border};
                     border-radius: 8px; padding: 6px 13px; font-size: 13px; }
QPushButton#danger:hover { background: @{danger_hover_bg}; }
QPushButton[seg="true"] { background: @{seg_bg}; color: @{seg_text}; border: none;
                          border-radius: 8px; padding: 7px 16px; font-size: 13px; }
QPushButton[seg="true"]:hover { background: @{seg_hover_bg}; }
QPushButton[seg="true"]:checked { background: @{accent}; color: @{accent_on}; font-weight: 600; }
QPushButton[seg="true"]:disabled { color: @{text_disabled}; background: @{control_disabled_bg}; }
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
QPushButton#rowIconBtn, QPushButton#rowIconDanger { background: transparent; border: none;
    border-radius: 7px; padding: 0; min-width: 28px; max-width: 28px; min-height: 28px; max-height: 28px; }
QPushButton#rowIconBtn:hover { background: @{seg_hover_bg}; }
QPushButton#rowIconBtn:checked { background: @{accent_soft}; }
QPushButton#rowIconDanger:hover { background: @{danger_hover_bg}; }
QPushButton#rowIconBtn:disabled, QPushButton#rowIconDanger:disabled { background: transparent; }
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
QListWidget#lexList, QListWidget#fileList { background: transparent; border: none; outline: none; }
QListWidget#lexList::item, QListWidget#fileList::item { border: none; background: transparent; }
QListWidget#lexList QScrollBar:vertical, QListWidget#fileList QScrollBar:vertical { background: transparent; width: 6px; margin: 2px 0; }
QListWidget#lexList QScrollBar::handle:vertical, QListWidget#fileList QScrollBar::handle:vertical { background: @{scrollbar}; border-radius: 3px; min-height: 28px; }
QListWidget#lexList QScrollBar::add-line:vertical, QListWidget#lexList QScrollBar::sub-line:vertical,
QListWidget#fileList QScrollBar::add-line:vertical, QListWidget#fileList QScrollBar::sub-line:vertical { height: 0; }
QListWidget#lexList QScrollBar::add-page:vertical, QListWidget#lexList QScrollBar::sub-page:vertical,
QListWidget#fileList QScrollBar::add-page:vertical, QListWidget#fileList QScrollBar::sub-page:vertical { background: transparent; }
#errorText { color: @{danger}; font-size: 12px; }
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


class ElidedLabel(QtWidgets.QLabel):
    """单行省略标签：保留完整文本（工具提示/测试/复制），绘制时按可用宽度省略。"""

    def __init__(self, text="", parent=None):
        super().__init__(parent)
        self._full = str(text)
        self.setSizePolicy(QtWidgets.QSizePolicy.Expanding, QtWidgets.QSizePolicy.Fixed)
        self.setMinimumWidth(0)
        self.setToolTip(self._full)

    def full_text(self):
        return self._full

    def setText(self, text):
        self._full = str(text)
        self.setToolTip(self._full)
        self.updateGeometry()
        self.update()

    def text(self):
        return self._full

    def sizeHint(self):
        fm = self.fontMetrics()
        return QtCore.QSize(min(fm.horizontalAdvance(self._full) + 6, 260), fm.height() + 6)

    def paintEvent(self, _event):
        painter = QtGui.QPainter(self)
        painter.setRenderHint(QtGui.QPainter.TextAntialiasing, True)
        painter.setPen(self.palette().color(self.foregroundRole()))
        fm = self.fontMetrics()
        elided = fm.elidedText(self._full, QtCore.Qt.ElideRight, max(0, self.width() - 2))
        painter.drawText(self.rect(), QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, elided)


class RowIconButton(QtWidgets.QPushButton):
    """列表行内的纯图标按钮（置顶 / 删除）：自绘矢量图标，跟随主题与禁用态。"""

    def __init__(self, icon_kind, tooltip, slot=None, parent=None, danger=False, checkable=False):
        super().__init__(parent)
        self._icon_kind = icon_kind
        self.setFixedSize(28, 28)
        self.setCursor(QtCore.Qt.PointingHandCursor)
        self.setFocusPolicy(QtCore.Qt.NoFocus)
        self.setObjectName("rowIconDanger" if danger else "rowIconBtn")
        self.setCheckable(bool(checkable))
        self.setToolTip(tooltip)
        self.setAccessibleName(tooltip)
        if slot is not None:
            self.clicked.connect(slot)

    def paintEvent(self, event):
        super().paintEvent(event)
        if not self.isEnabled():
            ink = color("text_disabled")
        elif self.objectName() == "rowIconDanger":
            ink = color("danger")
        elif self.isChecked():
            ink = color("accent_text")
        else:
            ink = color("text") if self.underMouse() else color("text_muted")
        painter = QtGui.QPainter(self)
        painter.setRenderHint(QtGui.QPainter.Antialiasing, True)
        pen = QtGui.QPen(QtGui.QColor(ink), 1.6)
        pen.setCapStyle(QtCore.Qt.RoundCap)
        pen.setJoinStyle(QtCore.Qt.RoundJoin)
        painter.setPen(pen)
        painter.setBrush(QtCore.Qt.NoBrush)
        painter.translate((self.width() - 16) / 2.0, (self.height() - 16) / 2.0)
        if self._icon_kind == "pin":
            # 置顶：顶部横线 + 向上箭头（勾选态用强调色表示已置顶）
            painter.drawLine(QtCore.QPointF(2.5, 2.5), QtCore.QPointF(13.5, 2.5))
            painter.drawLine(QtCore.QPointF(8.0, 13.5), QtCore.QPointF(8.0, 4.5))
            painter.drawPolyline(QtCore.QPointF(4.8, 7.7), QtCore.QPointF(8.0, 4.5),
                                 QtCore.QPointF(11.2, 7.7))
        else:
            # 删除：垃圾桶
            painter.drawLine(QtCore.QPointF(2.5, 4.6), QtCore.QPointF(13.5, 4.6))
            painter.drawPolyline(QtCore.QPointF(5.6, 4.6), QtCore.QPointF(5.6, 2.4),
                                 QtCore.QPointF(10.4, 2.4), QtCore.QPointF(10.4, 4.6))
            painter.drawPolyline(QtCore.QPointF(3.9, 4.6), QtCore.QPointF(4.7, 13.6),
                                 QtCore.QPointF(11.3, 13.6), QtCore.QPointF(12.1, 4.6))
            painter.drawLine(QtCore.QPointF(6.6, 7.2), QtCore.QPointF(6.6, 11.0))
            painter.drawLine(QtCore.QPointF(9.4, 7.2), QtCore.QPointF(9.4, 11.0))


class HoverRow(QtWidgets.QFrame):
    """列表行：鼠标悬浮到行内时显示操作按钮（已置顶的图钉按钮常显）。"""

    def __init__(self, parent=None):
        super().__init__(parent)
        self.setObjectName("phraseRow")
        self.setAttribute(QtCore.Qt.WA_Hover, True)
        self._hover_buttons = []
        self._always_buttons = set()
        self._hovered = False

    def add_hover_button(self, btn, always=False):
        self._hover_buttons.append(btn)
        if always:
            self._always_buttons.add(btn)
        btn.setVisible(bool(always))

    def set_hovered(self, hovered):
        self._hovered = bool(hovered)
        for btn in self._hover_buttons:
            btn.setVisible(self._hovered or btn in self._always_buttons)

    def enterEvent(self, event):
        super().enterEvent(event)
        self.set_hovered(True)

    def leaveEvent(self, event):
        super().leaveEvent(event)
        QtCore.QTimer.singleShot(0, self._sync_hover_from_cursor)

    def _sync_hover_from_cursor(self):
        if not self.isVisible():
            return
        local = self.mapFromGlobal(QtGui.QCursor.pos())
        self.set_hovered(self.rect().contains(local))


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
        btns.addStretch(1)
        btns.addWidget(self.btn_copy)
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


class FileListDelegate(QtWidgets.QStyledItemDelegate):
    """自绘文件列表行：目录/文件双色文字、右侧附加信息，悬浮与选中使用主题底色。"""

    def sizeHint(self, option, index):
        return QtCore.QSize(120, 34)

    def paint(self, painter, option, index):
        data = index.data(QtCore.Qt.UserRole) or {}
        painter.save()
        painter.setRenderHint(QtGui.QPainter.Antialiasing, True)
        rect = QtCore.QRectF(option.rect).adjusted(2, 2, -2, -2)
        selected = bool(option.state & QtWidgets.QStyle.State_Selected)
        hover = bool(option.state & QtWidgets.QStyle.State_MouseOver)
        if selected or hover:
            painter.setPen(QtCore.Qt.NoPen)
            painter.setBrush(QtGui.QColor(color("accent_soft") if selected else color("phrase_hover_bg")))
            painter.drawRoundedRect(rect, 7, 7)
        is_dir = bool(data.get("is_dir"))
        name = str(data.get("name", ""))
        fm = painter.fontMetrics()
        right_txt = "文件夹" if is_dir else _format_size(data.get("size", 0))
        right_w = fm.horizontalAdvance(right_txt) if right_txt else 0
        text_rect = rect.adjusted(12, 0, -(right_w + 22), 0)
        shown = fm.elidedText(name, QtCore.Qt.ElideMiddle, int(text_rect.width()))
        painter.setPen(QtGui.QColor(color("accent_text") if is_dir else color("text")))
        painter.drawText(text_rect, QtCore.Qt.AlignVCenter | QtCore.Qt.AlignLeft, shown)
        if right_txt:
            painter.setPen(QtGui.QColor(color("text_muted")))
            rbox = rect.adjusted(0, 0, -12, 0)
            painter.drawText(rbox, QtCore.Qt.AlignVCenter | QtCore.Qt.AlignRight, right_txt)
        painter.restore()


def _format_size(size):
    try:
        n = float(size)
    except (TypeError, ValueError):
        return ""
    if n < 1024:
        return f"{int(n)} B"
    if n < 1024 * 1024:
        return f"{n / 1024:.1f} KB"
    return f"{n / (1024 * 1024):.1f} MB"


class FilePickerDialog(FramedDialog):
    """统一风格自绘文件选择弹窗（打开 / 保存），不使用框架原生文件对话框。"""

    def __init__(self, parent, title, mode, start_path):
        super().__init__(parent, title=title, object_name="resultDialog", spacing=10)
        self.mode = mode
        self.selected_path = ""
        self._dir = Path.home()
        self._refresh_guard = False
        self.resize(580, 480)
        self.setMinimumSize(460, 360)
        self._build_ui(title)
        start = Path(os.path.expanduser(str(start_path or "~")))
        if start.is_dir():
            self._navigate(start, initial=True)
        else:
            self._filename.setText(start.name)
            self._navigate(start.parent if str(start.parent) else Path.home(), initial=True)
        self._update_round_mask()

    def _build_ui(self, title):
        lay = self.root_layout
        self.add_header(title, self.reject)
        path_row = QtWidgets.QHBoxLayout()
        path_row.setSpacing(8)
        self.btn_up = make_button("上级目录", "ghost", self._go_up)
        self.btn_home = make_button("主目录", "ghost", lambda: self._navigate(Path.home()))
        self.edit_path = QtWidgets.QLineEdit()
        self.edit_path.setPlaceholderText("输入或粘贴目录路径后按回车")
        self.edit_path.returnPressed.connect(self._on_path_entered)
        path_row.addWidget(self.btn_up)
        path_row.addWidget(self.btn_home)
        path_row.addWidget(self.edit_path, 1)
        lay.addLayout(path_row)

        card, cl = make_card(self, margins=(8, 8, 8, 8), spacing=0)
        self.file_list = QtWidgets.QListWidget()
        self.file_list.setObjectName("fileList")
        self.file_list.setFrameShape(QtWidgets.QFrame.NoFrame)
        self.file_list.setMouseTracking(True)
        self.file_list.setAttribute(QtCore.Qt.WA_Hover, True)
        self.file_list.setSelectionMode(QtWidgets.QAbstractItemView.SingleSelection)
        self.file_list.setHorizontalScrollBarPolicy(QtCore.Qt.ScrollBarAlwaysOff)
        self.file_list.setItemDelegate(FileListDelegate(self.file_list))
        self.file_list.itemSelectionChanged.connect(self._on_item_selected)
        self.file_list.itemDoubleClicked.connect(self._on_item_activated)
        cl.addWidget(self.file_list, 1)
        lay.addWidget(card, 1)

        self.lbl_error = QtWidgets.QLabel("")
        self.lbl_error.setObjectName("errorText")
        self.lbl_error.setWordWrap(True)
        self.lbl_error.hide()
        lay.addWidget(self.lbl_error)

        self._name_row = QtWidgets.QWidget()
        name_row = QtWidgets.QHBoxLayout(self._name_row)
        name_row.setContentsMargins(0, 0, 0, 0)
        name_row.setSpacing(10)
        lbl = QtWidgets.QLabel("文件名")
        lbl.setObjectName("rowTitle")
        name_row.addWidget(lbl)
        self._filename = QtWidgets.QLineEdit()
        self._filename.setPlaceholderText("输入文件名")
        self._filename.returnPressed.connect(self._confirm)
        name_row.addWidget(self._filename, 1)
        if self.mode == "dir":
            self._name_row.hide()
        lay.addWidget(self._name_row)

        btns = QtWidgets.QHBoxLayout()
        btns.setSpacing(10)
        btns.addStretch(1)
        btns.addWidget(make_button("取消", "ghost", self.reject))
        confirm_label = "保存" if self.mode == "save" else ("选择当前目录" if self.mode == "dir" else "打开")
        btns.addWidget(make_button(confirm_label, "primary", self._confirm))
        lay.addLayout(btns)

    def _set_error(self, msg):
        self.lbl_error.setText(msg or "")
        self.lbl_error.setVisible(bool(msg))

    def _navigate(self, path, initial=False):
        try:
            target = Path(path).expanduser().resolve()
        except OSError as exc:
            self._set_error(f"路径无效：{exc}")
            return
        if not target.is_dir():
            self._set_error(f"不是有效目录：{target}")
            return
        self._dir = target
        self.edit_path.setText(str(target))
        self._set_error("")
        self._refresh_entries()
        if initial:
            self._update_round_mask()

    def _refresh_entries(self):
        self._refresh_guard = True
        self.file_list.clear()
        entries = []
        try:
            with os.scandir(self._dir) as it:
                for entry in it:
                    if entry.name.startswith("."):
                        continue
                    try:
                        is_dir = entry.is_dir()
                        size = 0 if is_dir else entry.stat().st_size
                    except OSError:
                        continue
                    entries.append({"name": entry.name, "is_dir": is_dir, "size": size,
                                    "path": str(self._dir / entry.name)})
        except OSError as exc:
            self._set_error(f"无法读取目录：{exc}")
        entries.sort(key=lambda e: (not e["is_dir"], e["name"].lower()))
        for item_data in entries:
            item = QtWidgets.QListWidgetItem(item_data["name"])
            item.setData(QtCore.Qt.UserRole, item_data)
            item.setToolTip(item_data["path"])
            self.file_list.addItem(item)
        self._refresh_guard = False
        if not entries:
            self._set_error("此目录为空，可直接选择当前目录" if self.mode == "dir"
                            else "此目录为空，可切换到其他目录或直接输入文件路径")

    def _go_up(self):
        parent = self._dir.parent
        if str(parent) and parent != self._dir:
            self._navigate(parent)

    def _on_path_entered(self):
        raw = self.edit_path.text().strip()
        if raw:
            self._navigate(raw)

    def _on_item_selected(self):
        if self._refresh_guard or self.mode == "dir":
            return
        items = self.file_list.selectedItems()
        if items:
            data = items[0].data(QtCore.Qt.UserRole) or {}
            if not data.get("is_dir"):
                self._filename.setText(data.get("name", ""))

    def _on_item_activated(self, item):
        data = item.data(QtCore.Qt.UserRole) or {}
        if data.get("is_dir"):
            self._navigate(data.get("path", ""))
        elif self.mode != "dir":
            self._filename.setText(data.get("name", ""))
            self._confirm()

    def _confirm(self):
        if self.mode == "dir":
            if not self._dir.is_dir():
                self._set_error(f"不是有效目录：{self._dir}")
                return
            self.selected_path = str(self._dir)
            self.accept()
            return
        name = self._filename.text().strip()
        if not name:
            self._set_error("请输入文件名")
            return
        raw = Path(name).expanduser()
        path = raw if raw.is_absolute() else self._dir / raw
        if self.mode == "open":
            if not path.is_file():
                self._set_error(f"文件不存在：{path}")
                return
        else:
            if path.is_dir():
                self._set_error("文件名不能与已有目录同名")
                return
            if path.exists():
                if not ConfirmDialog.ask(
                    self, "覆盖文件", f"文件已存在：\n{path}\n\n确定覆盖？", confirm_label="覆盖"):
                    return
            if not path.parent.is_dir():
                self._set_error(f"目录不存在：{path.parent}")
                return
        self.selected_path = str(path)
        self.accept()

    @staticmethod
    def get_save_file_name(parent, title, start_path):
        dlg = FilePickerDialog(parent, title, "save", start_path)
        accepted = dlg.exec_() == QtWidgets.QDialog.Accepted
        return (dlg.selected_path if accepted else ""), ""

    @staticmethod
    def get_open_file_name(parent, title, start_path):
        dlg = FilePickerDialog(parent, title, "open", start_path)
        accepted = dlg.exec_() == QtWidgets.QDialog.Accepted
        return (dlg.selected_path if accepted else ""), ""

    @staticmethod
    def get_existing_directory(parent, title, start_path):
        dlg = FilePickerDialog(parent, title, "dir", start_path)
        accepted = dlg.exec_() == QtWidgets.QDialog.Accepted
        return (dlg.selected_path if accepted else ""), ""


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
        self._refresh_stats()
        self._refresh_env_status()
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
        if hasattr(self, "heatmap"):
            self.heatmap.update()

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
        self.pages.addWidget(self._build_stats_page())
        self.pages.addWidget(self._build_assist_page())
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
    def _add_check_row(self, cl, key, title, desc, sep=True):
        """统一开关行：复选框登记到 feature_checks，整行点击说明可读。"""
        cb = QtWidgets.QCheckBox()
        cb.setCursor(QtCore.Qt.PointingHandCursor)
        cb.setAccessibleName(title)
        cb.stateChanged.connect(lambda state, k=key: self._on_toggle_flag(k, state))
        self.feature_checks[key] = cb
        self._add_row(cl, title, desc, cb)
        if sep:
            self._add_separator(cl)
        return cb

    def _build_input_page(self):
        page = QtWidgets.QWidget()
        outer = QtWidgets.QVBoxLayout(page)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)
        header, _hl = self._page_header("输入", "输入方案、显示方式与辅助功能；快捷键开关见「快捷键」")
        outer.addWidget(header)
        outer.addSpacing(10)
        self.seg_input_tab = Segmented(["基础", "输入方式", "辅助功能", "词库"])
        outer.addWidget(self.seg_input_tab)
        outer.addSpacing(10)
        self.input_stack = QtWidgets.QStackedWidget()
        outer.addWidget(self.input_stack, 1)
        self.seg_input_tab.changed.connect(self.input_stack.setCurrentIndex)
        self.feature_checks = {}

        def make_tab():
            scroll = HiddenScrollArea()
            scroll.setWidgetResizable(True)
            inner = QtWidgets.QWidget()
            inner.setObjectName("scrollHost")
            tlay = QtWidgets.QVBoxLayout(inner)
            tlay.setContentsMargins(0, 0, 6, 4)
            tlay.setSpacing(12)
            scroll.setWidget(inner)
            self.input_stack.addWidget(scroll)
            return tlay

        # 基础：输入方案分类 + 标点样式（Shift / u / v 等按键设置已统一集中到「快捷键」页）
        tlay = make_tab()
        cl = self._new_card(tlay, "输入方案")
        self.seg_scheme_kind = Segmented(["全拼", "双拼", "五笔"])
        self.seg_scheme_kind.changed.connect(self._on_scheme_kind_changed)
        self._add_row(cl, "方案类型", "全拼 / 双拼 / 五笔分类选择，避免混排；切换即时生效，各方案使用独立用户词频", self.seg_scheme_kind)
        self._add_separator(cl)
        self.combo_shuangpin = SelectBox()
        self.combo_shuangpin.currentIndexChanged.connect(self._on_scheme_changed)
        self._add_row(cl, "双拼方案", "仅选择「双拼」类型时可选（7 套内置双拼键位）；数据缺失或损坏的项置灰并回退全拼", self.combo_shuangpin)
        self.combo_wubi = SelectBox()
        self.combo_wubi.currentIndexChanged.connect(self._on_wubi_scheme_changed)
        self._add_row(cl, "五笔方案", "仅选择「五笔」类型时可选（五笔 86 / 五笔 98）；各自使用独立用户词频，数据缺失或损坏的项置灰并回退全拼", self.combo_wubi)
        self.lbl_scheme_note = QtWidgets.QLabel("")
        self.lbl_scheme_note.setObjectName("hint")
        self.lbl_scheme_note.setWordWrap(True)
        self.lbl_scheme_note.hide()
        cl.addWidget(self.lbl_scheme_note)

        cl = self._new_card(tlay, "标点与编辑")
        self.seg_punct = Segmented(["全角标点", "半角标点"])
        self.seg_punct.changed.connect(self._on_punctuation_style)
        self._add_row(cl, "中文标点样式", "", self.seg_punct)
        tlay.addStretch(1)

        # 输入方式：分音节显示与自动空格（u 模式 / v 工具栏 / 计算器 / 分号选词等开关在「快捷键」页）
        tlay = make_tab()
        cl = self._new_card(tlay, "显示与输入方式")
        self._add_check_row(cl, "PreSegment", "分音节显示",
                            "编辑区拼音按音节分隔显示（如 ni'hao，默认开启），上屏时不带分隔符")
        self.seg_sep = Segmented(["撇号分隔 '", "空格分隔"])
        self.seg_sep.changed.connect(self._on_syllable_separator)
        self._add_row(cl, "分音节分隔符", "仅“分音节显示”开启时生效", self.seg_sep)
        self._add_separator(cl)
        self._add_check_row(cl, "AutoSpaceCJKAlpha", "汉字与字母间自动空格",
                            "汉字与英文字母相邻上屏时自动补一个半角空格，默认关闭")
        self._add_check_row(cl, "AutoSpaceCJKDigit", "汉字与数字间自动空格",
                            "汉字与阿拉伯数字相邻上屏时自动补一个半角空格，默认关闭", sep=False)
        tlay.addStretch(1)

        # 辅助功能：输入增强与五笔选项（状态栏、剪贴板历史与联想/光标等开关已迁到对应页面）
        tlay = make_tab()
        cl = self._new_card(tlay, "辅助功能")
        self._add_check_row(cl, "TypoCorrection", "错键还原",
                            "自动纠正相邻键误按或字母顺序颠倒，在候选中补充正确词")
        self._add_check_row(cl, "EmojiSuggest", "表情推荐",
                            "输入与表情相关的词时在候选中推荐对应表情")
        self._add_check_row(cl, "DateTime", "日期时间",
                            "输入日期、时间关键词（如 rq、sj）时给出当前日期与时间候选")
        self._add_check_row(cl, "WubiAutoCommit", "五笔四码自动上屏",
                            "五笔方案（86 / 98）下输入满四码且首选唯一时自动上屏")
        self._add_check_row(cl, "WubiShowRemaining", "五笔候选显示余码",
                            "五笔方案（86 / 98）下在候选旁显示剩余编码", sep=False)
        tlay.addStretch(1)

        # 词库：模糊音与用户词频学习
        tlay = make_tab()
        cl = self._new_card(tlay, "模糊音")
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

        cl = self._new_card(tlay, "用户词频学习")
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
        tlay.addStretch(1)

        return page

    # ---------------- 快捷键页 ----------------
    def _shortcut_check(self, key, title):
        cb = QtWidgets.QCheckBox()
        cb.setCursor(QtCore.Qt.PointingHandCursor)
        cb.setAccessibleName(title)
        cb.stateChanged.connect(lambda state, k=key: self._on_toggle_flag(k, state))
        self.feature_checks[key] = cb
        return cb

    def _shortcut_keybox(self, keys):
        box = self._make_keycaps(keys)
        box.setMinimumWidth(176)
        if box.layout() is not None:
            box.layout().setAlignment(QtCore.Qt.AlignRight | QtCore.Qt.AlignVCenter)
        return box

    def _shortcut_row(self, title, desc, keys=None, checkbox=None, extra=None, tag=None):
        row = QtWidgets.QWidget()
        rl = QtWidgets.QHBoxLayout(row)
        rl.setContentsMargins(0, 0, 0, 0)
        rl.setSpacing(12)
        if checkbox is not None:
            rl.addWidget(checkbox, 0, QtCore.Qt.AlignTop)
        left = QtWidgets.QVBoxLayout()
        left.setSpacing(3)
        t = QtWidgets.QLabel(title)
        t.setObjectName("rowTitle")
        left.addWidget(t)
        if desc:
            d = QtWidgets.QLabel(desc)
            d.setObjectName("rowDesc")
            d.setWordWrap(True)
            left.addWidget(d)
        rl.addLayout(left, 1)
        if extra is not None:
            rl.addWidget(extra, 0, QtCore.Qt.AlignVCenter)
        elif keys:
            rl.addWidget(self._shortcut_keybox(keys), 0, QtCore.Qt.AlignVCenter)
        if tag:
            tg = QtWidgets.QLabel(tag)
            tg.setObjectName("shortcutTag")
            rl.addWidget(tg, 0, QtCore.Qt.AlignVCenter)
        return row

    def _shortcut_hay(self, title, desc, keys=None, keywords="", tag=""):
        parts = [title, desc, keywords, tag]
        if keys:
            parts.extend("+".join(combo) for combo in keys)
        return " ".join(parts).lower()

    def _build_shortcuts_page(self):
        page, lay = self._scroll_page(
            "快捷键", "快捷功能开关、键位说明与修改入口；带开关或下拉控件的项可直接打开/关闭或修改，标注「固定」的键位暂不支持自定义")
        bar = QtWidgets.QHBoxLayout()
        bar.setSpacing(10)
        self.edit_shortcut_search = QtWidgets.QLineEdit()
        self.edit_shortcut_search.setPlaceholderText("搜索快捷键或功能，例如：Shift、u 模式、翻页、剪贴板")
        self.edit_shortcut_search.setClearButtonEnabled(True)
        self.edit_shortcut_search.textChanged.connect(self._filter_shortcuts)
        bar.addWidget(self.edit_shortcut_search, 1)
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

        self._shortcut_rows = []
        self._shortcut_cards = []

        def add_group(title, entries):
            card, cl = make_card(margins=(20, 14, 20, 14), spacing=9)
            ct = QtWidgets.QLabel(title)
            ct.setObjectName("cardTitle")
            cl.addWidget(ct)
            rows = []
            for i, (row, hay) in enumerate(entries):
                cl.addWidget(row)
                if i < len(entries) - 1:
                    self._add_separator(cl)
                self._shortcut_rows.append((row, card, hay))
                rows.append(row)
            self.shortcut_layout.addWidget(card)
            self._shortcut_cards.append((card, rows))

        def toggle_entry(key, title, desc, keys=None, tag=None, keywords=""):
            cb = self._shortcut_check(key, title)
            row = self._shortcut_row(title, desc, keys=keys, checkbox=cb, tag=tag)
            return row, self._shortcut_hay(title, desc, keys, keywords, tag or "")

        def fixed_entry(title, desc, keys=None, tag="固定", keywords=""):
            cb = QtWidgets.QCheckBox()
            cb.setChecked(True)
            cb.setEnabled(False)
            cb.setToolTip("固定键位，暂不支持关闭或修改")
            row = self._shortcut_row(title, desc, keys=keys, checkbox=cb, tag=tag)
            return row, self._shortcut_hay(title, desc, keys, keywords, tag)

        # 1) 状态切换
        self.combo_shift = SelectBox()
        for label, _data in [("开启", "Both"), ("关闭", "Off")]:
            self.combo_shift.addItem(label, _data)
        self.combo_shift.currentIndexChanged.connect(self._on_shift_toggle)
        shift_desc = "短按 Shift（左右均可）切换中英文，可开启或关闭（组合中单按 Shift 先上屏已输入字母）"
        shift_row = self._shortcut_row("中英文切换", shift_desc, extra=self.combo_shift)
        shift_hay = self._shortcut_hay("中英文切换", shift_desc, keywords="shift 中英 中英文 切换 开关 关闭", tag="可修改")
        add_group("状态切换", [
            (shift_row, shift_hay),
            toggle_entry("TraditionalOutput", "繁体输出", "输入简体拼音，候选与上屏统一显示为繁体", tag="状态栏", keywords="繁体 简体 输出"),
            fixed_entry("全角 / 半角切换", "未组合时按 Shift+Space 切换全角 / 半角字符模式", keys=[["Shift", "Space"]], keywords="全半角 字符 切换"),
            fixed_entry("中文标点切换", "通过状态栏或托盘菜单切换全角 / 半角标点", tag="状态栏", keywords="标点 全角 半角 状态栏"),
        ])

        # 2) 快捷使用
        add_group("快捷使用", [
            toggle_entry("UmodeEnabled", "u 模式（笔画 / 拆字）",
                         "全拼单打 u，双拼 / 五笔下按 Shift+U 进入；笔画 h横 s竖 p撇 n点 z折，或输入部件拼音（riyue → 明）找生僻字",
                         keys=[["u"], ["Shift", "U"]], keywords="u模式 笔画 拆字 部件 生僻字"),
            toggle_entry("Toolbar", "v 工具栏",
                         "打开 v 工具栏：1 计算 / 2 剪贴板 / 3 常用语 / 4 表情 / 5 符号；双拼 / 五笔下按 Shift+V",
                         keys=[["v"], ["Shift", "V"]], keywords="v工具栏 计算 剪贴板 常用语 表情 符号 面板"),
            toggle_entry("Calculator", "计算器",
                         "在 v 工具栏直接输入算式（如 v=1+2）并上屏结果；双拼 / 五笔先按 Shift+V",
                         keys=[["v", "1"], ["v", "="]], keywords="计算器 算式 v= 计算"),
            toggle_entry("Associate", "联想后续词",
                         "上屏后按 Tab 显示后续联想词，再用数字或方向键选择",
                         keys=[["Tab"]], keywords="联想 tab 后续词 推荐"),
            fixed_entry("表情与符号快捷入口", "直接打开表情面板或 v 工具栏对应面板",
                        keys=[["Super", "."], ["v", "4"]], keywords="表情 符号 面板 super"),
        ])

        # 3) 翻页找字
        add_group("翻页找字", [
            fixed_entry("翻页", "减号 / 等号翻页，或使用 PgUp / PgDn 与鼠标滚轮",
                        keys=[["-"], ["="]], keywords="翻页 减号 等号 上一页 下一页"),
            fixed_entry("展开 / 收起候选网格", "未展开按 ↓ 或点击候选条右侧向下箭头展开 6 列网格；选中第一行按 ↑ 收起",
                        keys=[["↑"], ["↓"]], keywords="展开 收起 网格 候选 上下 方向键"),
            fixed_entry("Tab / Shift+Tab 翻页", "组合中 Tab / Shift+Tab 翻页；上屏后 Tab 用于联想后续词",
                        keys=[["Tab"], ["Shift", "Tab"]], keywords="tab shift 翻页"),
            fixed_entry("以词定字", "取当前候选的首字 / 尾字上屏（[ 首字，] 尾字）",
                        keys=[["["], ["]"]], keywords="以词定字 首字 尾字 方括号"),
            toggle_entry("CursorMoveMode", "光标移动模式",
                         "组合中用 ← / → 在未完成拼音内移动光标；翻页改用 PgUp / PgDn",
                         keys=[["←"], ["→"]], keywords="光标 移动 方向键 左右"),
        ])

        # 4) 候选词选择
        add_group("候选词选择", [
            toggle_entry("SemicolonSelect", "分号 / 引号选词",
                         "候选足够时按 ; 上屏第 2 候选、按 ' 上屏第 3 候选；候选不足时按标点或隔音符处理",
                         keys=[[";"], ["'"]], keywords="分号 引号 选词 第2 第3 候选"),
            fixed_entry("数字键选择", "数字 1–9 直接选择当前页对应候选", keys=[["1"], ["2"], ["…"], ["9"]], keywords="数字 选择 候选 序号"),
            fixed_entry("空格 / 回车上屏首选", "空格或回车提交当前首选；无候选时回车原样上屏",
                        keys=[["Space"], ["Enter"]], keywords="空格 回车 首选 上屏"),
        ])

        # 5) 剪贴板面板
        add_group("剪贴板面板", [
            fixed_entry("置顶 / 取消置顶", "剪贴板面板中置顶或取消置顶当前条目",
                        keys=[["Ctrl", "P"]], keywords="剪贴板 置顶 取消 ctrl p"),
            fixed_entry("删除当前条目", "剪贴板面板中删除当前条目", keys=[["Delete"]], keywords="剪贴板 删除 delete"),
            fixed_entry("清空全部历史", "剪贴板面板中清空全部剪贴板历史",
                        keys=[["Shift", "Delete"]], keywords="剪贴板 清空 全部 历史"),
        ])

        # 6) 状态栏与托盘
        add_group("状态栏与托盘", [
            toggle_entry("ShowStatusBar", "状态栏快捷入口",
                         "在状态栏与托盘菜单显示中 / 英、标点、繁体与输入法环境切换入口",
                         tag="状态栏", keywords="状态栏 托盘 菜单 中英 标点 繁体"),
            fixed_entry("托盘图标与切换提示", "切换中英文时托盘图标同步显示「中」/「英」，并在输入框弹出当前模式提示",
                        tag="固定", keywords="托盘 图标 中英文 提示 切换"),
        ])

        lay.addStretch(1)
        self._sync_shortcuts_controls()
        self._filter_shortcuts()
        return page

    def _sync_shortcuts_controls(self):
        if hasattr(self, "combo_shift"):
            # 不区分左右 Shift：旧配置 Left/Right 均视为开启
            shift_map = {"Both": 0, "Left": 0, "Right": 0, "Off": 1}
            self.combo_shift.blockSignals(True)
            self.combo_shift.setCurrentIndex(shift_map.get(self.cfg.get("ShiftToggle", "Both"), 0))
            self.combo_shift.blockSignals(False)

    def _refresh_shortcuts(self):
        if not hasattr(self, "shortcut_layout"):
            return
        self.cfg = load_settings()
        self._sync_shortcuts_controls()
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

    def _make_keycaps(self, keys):
        box = QtWidgets.QWidget()
        lay = QtWidgets.QHBoxLayout(box)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(4)
        lay.setAlignment(QtCore.Qt.AlignRight | QtCore.Qt.AlignVCenter)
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

    # ---------------- 常用语和剪贴板页 ----------------
    def _build_phrases_page(self):
        page, lay = self._new_page(
            "常用语和剪贴板", "常用语与剪贴板历史集中管理；剪贴板仅保存在本机，悬停条目可置顶或删除")
        self.seg_snippet_tab = Segmented(["常用语", "剪贴板"])
        self.seg_snippet_tab.changed.connect(self._on_snippet_tab)
        lay.addWidget(self.seg_snippet_tab)
        lay.addSpacing(4)
        self.snippet_stack = QtWidgets.QStackedWidget()
        lay.addWidget(self.snippet_stack, 1)

        def make_tab():
            scroll = HiddenScrollArea()
            scroll.setWidgetResizable(True)
            inner = QtWidgets.QWidget()
            inner.setObjectName("scrollHost")
            tlay = QtWidgets.QVBoxLayout(inner)
            tlay.setContentsMargins(0, 0, 6, 4)
            tlay.setSpacing(12)
            scroll.setWidget(inner)
            self.snippet_stack.addWidget(scroll)
            return tlay

        # 常用语：外层页面滚动，不嵌套滚动条
        tlay = make_tab()
        cl = self._new_card(tlay, "添加常用语")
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
        head = QtWidgets.QHBoxLayout()
        t = QtWidgets.QLabel("我的常用语")
        t.setObjectName("cardTitle")
        self.lbl_phrase_count = QtWidgets.QLabel("")
        self.lbl_phrase_count.setObjectName("hint")
        head.addWidget(t)
        head.addStretch(1)
        head.addWidget(self.lbl_phrase_count)
        cl.addLayout(head)

        self.phrase_host = QtWidgets.QWidget()
        self.phrase_host.setObjectName("listHost")
        self.phrase_layout = QtWidgets.QVBoxLayout(self.phrase_host)
        self.phrase_layout.setContentsMargins(0, 0, 4, 0)
        self.phrase_layout.setSpacing(6)
        self.phrase_layout.addStretch(1)
        cl.addWidget(self.phrase_host)
        tlay.addWidget(card)
        tlay.addStretch(1)

        # 剪贴板
        tlay = make_tab()
        cl = self._new_card(tlay, "剪贴板设置")
        self.chk_clipboard_history = self._add_check_row(
            cl, "ClipboardHistory", "剪贴板历史",
            "记录最近复制的文本与图片，可从 v 工具栏（2 剪贴板）打开面板；最多保留 50 条", sep=False)
        self._add_separator(cl)
        self.stepper_clip_days = Stepper(1, 90, 7)
        self.stepper_clip_days.changed.connect(self._on_clipboard_retention)
        self._add_row(cl, "剪贴板保留天数", "超过天数的未置顶条目自动清理；置顶条目不自动清理（1–90 天）", self.stepper_clip_days)

        card, cl = make_card()
        head = QtWidgets.QHBoxLayout()
        head.setSpacing(8)
        t = QtWidgets.QLabel("剪贴板历史")
        t.setObjectName("cardTitle")
        self.lbl_clip_count = QtWidgets.QLabel("")
        self.lbl_clip_count.setObjectName("hint")
        self.btn_clip_refresh = make_button("刷新", "ghost", self._refresh_clipboard_list)
        self.btn_clear_clip = make_button("清空全部", "danger", self._on_clear_clipboard)
        head.addWidget(t)
        head.addWidget(self.lbl_clip_count)
        head.addStretch(1)
        head.addWidget(self.btn_clip_refresh)
        head.addWidget(self.btn_clear_clip)
        cl.addLayout(head)

        self.lbl_clip_note = QtWidgets.QLabel("")
        self.lbl_clip_note.setObjectName("hint")
        self.lbl_clip_note.setWordWrap(True)
        self.lbl_clip_note.hide()
        cl.addWidget(self.lbl_clip_note)

        self.clip_host = QtWidgets.QWidget()
        self.clip_host.setObjectName("listHost")
        self.clip_layout = QtWidgets.QVBoxLayout(self.clip_host)
        self.clip_layout.setContentsMargins(0, 0, 4, 0)
        self.clip_layout.setSpacing(6)
        self.clip_layout.addStretch(1)
        cl.addWidget(self.clip_host)
        tlay.addWidget(card)
        tlay.addStretch(1)
        self._clip_entries = []
        self._clip_via_service = False
        return page

    # ---------------- 高级页 ----------------
    # ---------------- 统计页 ----------------
    def _build_stats_page(self):
        page, lay = self._scroll_page("统计", "仅本机按天计数，不保存输入内容")

        cl = self._new_card(lay, "统计开关")
        self.chk_stats = QtWidgets.QCheckBox("启用打字统计（默认关闭）")
        self.chk_stats.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_stats.stateChanged.connect(lambda state: self._on_toggle_flag("StatsEnabled", state))
        self.feature_checks["StatsEnabled"] = self.chk_stats
        cl.addWidget(self.chk_stats)
        note = QtWidgets.QLabel(
            "只保存每天的总按键数、上屏字数、活跃时长与各键次数，不保存输入文本、候选、应用名或按键顺序；"
            "文件位于 ~/.local/share/rstype/stats/YYYY-MM-DD.json，可直接审计。"
        )
        note.setObjectName("hint")
        note.setWordWrap(True)
        cl.addWidget(note)
        self._add_separator(cl)
        self.stepper_stats_days = Stepper(1, 365, 90)
        self.stepper_stats_days.changed.connect(self._on_stats_retention)
        self._add_row(cl, "统计保留天数", "超过保留期的按天文件自动清理（1–365 天）", self.stepper_stats_days)

        cl = self._new_card(lay, "今日摘要")
        grid = QtWidgets.QGridLayout()
        grid.setHorizontalSpacing(28)
        grid.setVerticalSpacing(10)
        for col in range(3):
            grid.setColumnStretch(col, 1)
        self.stats_values = {}
        items = [
            ("keys", "今日按键"),
            ("chars", "今日上屏字数"),
            ("active", "今日活跃时长"),
            ("cpm", "输入速度（字/分）"),
            ("streak", "连续使用（天）"),
            ("days", "已记录天数"),
        ]
        for i, (key, label) in enumerate(items):
            cell = QtWidgets.QWidget()
            cl_lay = QtWidgets.QVBoxLayout(cell)
            cl_lay.setContentsMargins(0, 0, 0, 0)
            cl_lay.setSpacing(2)
            k = QtWidgets.QLabel(label)
            k.setObjectName("kvKey")
            v = QtWidgets.QLabel("-")
            v.setObjectName("kvVal")
            v.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
            cl_lay.addWidget(k)
            cl_lay.addWidget(v)
            self.stats_values[key] = v
            grid.addWidget(cell, i // 3, i % 3)
        cl.addLayout(grid)
        self.lbl_stats_today = QtWidgets.QLabel("今日暂无统计数据（开启统计并打字后显示）")
        self.lbl_stats_today.setObjectName("rowDesc")
        self.lbl_stats_today.setWordWrap(True)
        cl.addWidget(self.lbl_stats_today)
        row_ref = QtWidgets.QHBoxLayout()
        row_ref.setSpacing(10)
        row_ref.addWidget(make_button("刷新", "ghost", self._on_refresh_stats))
        row_ref.addStretch(1)
        cl.addLayout(row_ref)

        cl = self._new_card(lay, "按键热力图")
        self._heatmap_scope = 0
        self.seg_heatmap_scope = Segmented(["今日", "近 7 天", "近 30 天", "全部"], 0)
        self.seg_heatmap_scope.changed.connect(self._on_heatmap_scope)
        self._add_row(cl, "统计范围", "按天汇总各键次数，不含输入内容或按键顺序", self.seg_heatmap_scope)
        self._add_separator(cl)
        self.heatmap = KeyHeatmapWidget()
        cl.addWidget(self.heatmap)
        self.lbl_heatmap_summary = QtWidgets.QLabel("暂无按键统计（开启统计并打字后显示）")
        self.lbl_heatmap_summary.setObjectName("hint")
        self.lbl_heatmap_summary.setWordWrap(True)
        self.lbl_heatmap_summary.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
        cl.addWidget(self.lbl_heatmap_summary)

        cl = self._new_card(lay, "最近记录")
        self.lbl_stats_recent = QtWidgets.QLabel("暂无统计记录")
        self.lbl_stats_recent.setObjectName("hint")
        self.lbl_stats_recent.setWordWrap(True)
        self.lbl_stats_recent.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
        cl.addWidget(self.lbl_stats_recent)

        cl = self._new_card(lay, "数据管理")
        row_clr = QtWidgets.QHBoxLayout()
        row_clr.setSpacing(10)
        row_clr.addWidget(make_button("清空统计记录", "danger", self._on_clear_stats))
        row_clr.addStretch(1)
        cl.addLayout(row_clr)
        hint = QtWidgets.QLabel("清空会删除本机全部按天统计文件（不可恢复），并同步重置运行中的统计累计。")
        hint.setObjectName("hint")
        hint.setWordWrap(True)
        cl.addWidget(hint)

        lay.addStretch(1)
        return page

    def _build_env_card(self, lay):
        cl = self._new_card(lay, "输入法环境（仅当前用户）")
        self._env_mode = "rstype"
        self.lbl_env_status = QtWidgets.QLabel("正在读取环境切换状态…")
        self.lbl_env_status.setObjectName("rowDesc")
        self.lbl_env_status.setWordWrap(True)
        self.lbl_env_status.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
        cl.addWidget(self.lbl_env_status)
        self._add_separator(cl)
        row_env = QtWidgets.QHBoxLayout()
        row_env.setSpacing(10)
        self.btn_env_swap = make_button("切换到系统输入法", "ghost", self._on_env_swap)
        self.btn_env_redetect = make_button("重新探测快照", "ghost", self._on_env_redetect)
        row_env.addWidget(self.btn_env_swap)
        row_env.addWidget(self.btn_env_redetect)
        row_env.addStretch(1)
        cl.addLayout(row_env)
        env_hint = QtWidgets.QLabel("仅修改当前用户配置，不改系统配置；切回 RsType 无需重启应用，切到系统输入法后重开应用或注销生效。")
        env_hint.setObjectName("hint")
        env_hint.setWordWrap(True)
        cl.addWidget(env_hint)

    # ---------------- 智能助手页 ----------------
    def _build_assist_page(self):
        page, lay = self._scroll_page(
            "智能助手",
            "内置官方模块（默认全部关闭）：翻译在输入框/候选条内的「译」模式中进行；AI 润色仅用于语音转文字后的整理（去口水话、补标点等）；不做 AI 问答或聊天。")

        # 语音转文字（AM-02：本地离线识别器 + 离线导入模型）
        cl = self._new_card(lay, "语音转文字（本地离线）")
        self.chk_assist_voice = QtWidgets.QCheckBox("启用语音转文字（默认关闭）")
        self.chk_assist_voice.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_assist_voice.stateChanged.connect(
            lambda st: self._on_toggle_assist_module("voice", st))
        cl.addWidget(self.chk_assist_voice)
        lbl_voice = QtWidgets.QLabel(
            "默认关闭、仅本机离线识别：识别器程序读取本地模型，录音只写入临时文件并在识别后删除，不上传。"
            "需先配置本地识别器路径与模型目录（模型可用 rstype-assist voice import-model <目录> --name <名字> 离线导入并做 SHA256 校验，已导入模型可在下方列表查看/删除）；"
            "语音键默认 Alt（左右均可，可点击切换预设或填写自定义键如 F9 / Control_R），短按或组合键不会触发。"
            "打开「AI 润色」后，每次识别完成都会自动整理转写文本（去口水话/补标点），结果在编辑区/候选条预览确认。")
        lbl_voice.setObjectName("rowDesc")
        lbl_voice.setWordWrap(True)
        cl.addWidget(lbl_voice)
        vform = QtWidgets.QGridLayout()
        vform.setHorizontalSpacing(12)
        vform.setVerticalSpacing(8)
        vform.setColumnStretch(1, 1)
        self.edit_voice_recognizer = QtWidgets.QLineEdit()
        self.edit_voice_recognizer.setPlaceholderText("/path/to/本地识别器可执行文件（参数：<模型目录> <wav>）")
        self.edit_voice_model_dir = QtWidgets.QLineEdit()
        self.edit_voice_model_dir.setPlaceholderText("/path/to/模型目录（如 ~/.local/share/rstype/models/voice/demo）")
        self.edit_voice_timeout = QtWidgets.QLineEdit("60")
        self.edit_voice_timeout.setFixedWidth(72)
        self._voice_key_value = "alt"
        self.btn_voice_key = make_button("语音键：Alt（左 / 右均可）", "ghost", self._cycle_voice_key)
        self.edit_voice_key = QtWidgets.QLineEdit()
        self.edit_voice_key.setPlaceholderText("自定义键（如 F9 / Control_R / 0xffc6）")
        self.edit_voice_key.setFixedWidth(220)
        key_box = QtWidgets.QWidget()
        key_lay = QtWidgets.QHBoxLayout(key_box)
        key_lay.setContentsMargins(0, 0, 0, 0)
        key_lay.setSpacing(8)
        key_lay.addWidget(self.btn_voice_key)
        key_lay.addWidget(self.edit_voice_key)
        key_lay.addStretch(1)
        self.chk_voice_copy_result = QtWidgets.QCheckBox("上屏时同时复制结果到剪贴板（不写入剪贴板历史）")
        self.chk_voice_copy_result.setCursor(QtCore.Qt.PointingHandCursor)
        for row, (label, widget) in enumerate([
            ("识别器", self.edit_voice_recognizer),
            ("模型目录", self.edit_voice_model_dir),
            ("超时(秒)", self.edit_voice_timeout),
            ("语音键", key_box),
            ("复制结果", self.chk_voice_copy_result),
        ]):
            lb = QtWidgets.QLabel(label)
            lb.setObjectName("rowTitle")
            vform.addWidget(lb, row, 0)
            vform.addWidget(widget, row, 1)
        cl.addLayout(vform)
        vrow = QtWidgets.QHBoxLayout()
        vrow.setSpacing(10)
        self.btn_voice_save = make_button("保存语音配置", "primary", self._on_save_voice_config)
        vrow.addWidget(self.btn_voice_save)
        vrow.addStretch(1)
        cl.addLayout(vrow)
        self.lbl_assist_voice_status = QtWidgets.QLabel("")
        self.lbl_assist_voice_status.setObjectName("hint")
        self.lbl_assist_voice_status.setWordWrap(True)
        cl.addWidget(self.lbl_assist_voice_status)

        # 已导入模型列表与删除管理（仅本机数据目录；使用中的模型拒绝删除）
        self._add_separator(cl)
        mhead = QtWidgets.QHBoxLayout()
        mhead.setSpacing(8)
        mt = QtWidgets.QLabel("已导入模型")
        mt.setObjectName("rowTitle")
        self.lbl_voice_models_count = QtWidgets.QLabel("")
        self.lbl_voice_models_count.setObjectName("hint")
        self.btn_voice_models_refresh = make_button("刷新", "ghost", self._refresh_voice_models)
        mhead.addWidget(mt)
        mhead.addWidget(self.lbl_voice_models_count)
        mhead.addStretch(1)
        mhead.addWidget(self.btn_voice_models_refresh)
        cl.addLayout(mhead)
        mnote = QtWidgets.QLabel(
            "模型保存于本机数据目录 models/voice/<名字>（含 SHA256 校验清单）；可在下方直接下载（tar 归档，"
            "支持断点续传）或离线导入，也可用命令行 voice import-model / voice download-model。"
            "删除会移除整个模型目录且不可恢复，正在被语音配置使用的模型拒绝删除（请先切换模型目录或清除语音配置）。")
        mnote.setObjectName("hint")
        mnote.setWordWrap(True)
        cl.addWidget(mnote)
        self.voice_models_host = QtWidgets.QWidget()
        self.voice_models_host.setObjectName("listHost")
        self.voice_models_layout = QtWidgets.QVBoxLayout(self.voice_models_host)
        self.voice_models_layout.setContentsMargins(0, 0, 4, 0)
        self.voice_models_layout.setSpacing(6)
        self.voice_models_layout.addStretch(1)
        cl.addWidget(self.voice_models_host)
        self._voice_models = []
        self._voice_model_delete_btns = {}

        # 添加模型：在线下载 / 离线导入，完成后自动配置模型目录并启用语音（仅显式点击触发）
        self._add_separator(cl)
        at = QtWidgets.QLabel("添加模型（完成后自动配置并启用语音）")
        at.setObjectName("rowTitle")
        cl.addWidget(at)
        anote = QtWidgets.QLabel(
            "下载仅支持 http(s):// 的 tar 归档并必须填写预期 SHA256 校验值（支持断点续传与取消）；"
            "离线导入以所选目录名作为模型名并生成 SHA256 清单。开始前需在上方填写可执行的识别器绝对路径；"
            "完成后自动保存到所选模型目录并启用语音转文字（本地离线识别，录音不上传；首次录音时仍会请求麦克风权限）。")
        anote.setObjectName("hint")
        anote.setWordWrap(True)
        cl.addWidget(anote)
        aform = QtWidgets.QGridLayout()
        aform.setHorizontalSpacing(12)
        aform.setVerticalSpacing(8)
        aform.setColumnStretch(1, 1)
        self.edit_model_url = QtWidgets.QLineEdit()
        self.edit_model_url.setPlaceholderText("https://…/model.tar.gz（tar / tar.gz / tar.xz 等，支持断点续传）")
        self.edit_model_sha = QtWidgets.QLineEdit()
        self.edit_model_sha.setPlaceholderText("64 位十六进制 SHA256 校验值（必填，不符会拒绝导入）")
        self.edit_model_name = QtWidgets.QLineEdit()
        self.edit_model_name.setPlaceholderText("模型名（下载必填；离线导入取目录名）")
        for row, (label, widget) in enumerate([
            ("下载地址", self.edit_model_url),
            ("SHA256", self.edit_model_sha),
            ("模型名", self.edit_model_name),
        ]):
            lb = QtWidgets.QLabel(label)
            lb.setObjectName("rowTitle")
            aform.addWidget(lb, row, 0)
            aform.addWidget(widget, row, 1)
        cl.addLayout(aform)
        arow = QtWidgets.QHBoxLayout()
        arow.setSpacing(10)
        self.btn_model_download = make_button(
            "下载并导入（下载后将启用语音）", "primary", self._on_download_model)
        self.btn_model_import = make_button(
            "离线导入目录…（导入后将启用语音）", "ghost", self._on_import_model_dir)
        arow.addWidget(self.btn_model_download)
        arow.addWidget(self.btn_model_import)
        arow.addStretch(1)
        cl.addLayout(arow)
        trow = QtWidgets.QHBoxLayout()
        trow.setSpacing(10)
        self.lbl_voice_model_progress = QtWidgets.QLabel("")
        self.lbl_voice_model_progress.setObjectName("hint")
        self.lbl_voice_model_progress.setWordWrap(True)
        self.lbl_voice_model_progress.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
        self.lbl_voice_model_progress.hide()
        self.btn_voice_model_cancel = make_button("取消", "ghost", self._on_cancel_model_task)
        self.btn_voice_model_cancel.hide()
        trow.addWidget(self.lbl_voice_model_progress, 1)
        trow.addWidget(self.btn_voice_model_cancel, 0, QtCore.Qt.AlignTop)
        cl.addLayout(trow)
        self._model_task = None
        self._model_task_timer = QtCore.QTimer(self)
        self._model_task_timer.setInterval(120)
        self._model_task_timer.timeout.connect(self._on_model_task_tick)

        # 内置模型清单（catalog）：一键下载安装清单条目（含内置运行时）
        self._add_separator(cl)
        vch = QtWidgets.QHBoxLayout()
        vch.setSpacing(8)
        vct = QtWidgets.QLabel("内置模型清单")
        vct.setObjectName("rowTitle")
        self.lbl_voice_catalog_count = QtWidgets.QLabel("")
        self.lbl_voice_catalog_count.setObjectName("hint")
        self.btn_voice_catalog_refresh = make_button("刷新", "ghost", self._refresh_voice_catalog)
        vch.addWidget(vct)
        vch.addWidget(self.lbl_voice_catalog_count)
        vch.addStretch(1)
        vch.addWidget(self.btn_voice_catalog_refresh)
        cl.addLayout(vch)
        vcnote = QtWidgets.QLabel(
            "清单来自内置/发行版/用户的 model-catalog.json（不内置第三方下载源）；点击「下载并安装」会下载 tar 归档、"
            "校验 SHA256 并导入模型；条目若带内置运行时（语音运行时描述符），完成后自动配置并启用语音；"
            "未带运行时的条目仅下载模型，需自行配置识别器。仅显式点击时联网。")
        vcnote.setObjectName("hint")
        vcnote.setWordWrap(True)
        cl.addWidget(vcnote)
        self.voice_catalog_host = QtWidgets.QWidget()
        self.voice_catalog_host.setObjectName("listHost")
        self.voice_catalog_layout = QtWidgets.QVBoxLayout(self.voice_catalog_host)
        self.voice_catalog_layout.setContentsMargins(0, 0, 4, 0)
        self.voice_catalog_layout.setSpacing(6)
        self.voice_catalog_layout.addStretch(1)
        cl.addWidget(self.voice_catalog_host)
        self._voice_catalog = []

        # BYOK（翻译与 AI 润色共用）
        cl = self._new_card(lay, "BYOK 接口（翻译与语音整理共用）")
        lbl_byok = QtWidgets.QLabel(
            "OpenAI 兼容接口，请求发往 <端点>/chat/completions；配置保存在本机 "
            f"{assist_byok_path()}（权限 0600）。密钥字段不回显、不写入日志；不内置任何密钥或自建服务。")
        lbl_byok.setObjectName("rowDesc")
        lbl_byok.setWordWrap(True)
        cl.addWidget(lbl_byok)
        form = QtWidgets.QGridLayout()
        form.setHorizontalSpacing(12)
        form.setVerticalSpacing(8)
        form.setColumnStretch(1, 1)
        self.edit_byok_url = QtWidgets.QLineEdit()
        self.edit_byok_url.setPlaceholderText("https://api.example.com/v1")
        self.edit_byok_model = QtWidgets.QLineEdit()
        self.edit_byok_model.setPlaceholderText("模型名，例如 gpt-4o-mini")
        self.edit_byok_key = QtWidgets.QLineEdit()
        self.edit_byok_key.setEchoMode(QtWidgets.QLineEdit.Password)
        self.edit_byok_key.setPlaceholderText("API 密钥（已保存时可留空保持原密钥）")
        self.edit_byok_timeout = QtWidgets.QLineEdit("30")
        self.edit_byok_timeout.setFixedWidth(72)
        for row, (label, widget) in enumerate([
            ("端点", self.edit_byok_url), ("模型", self.edit_byok_model),
            ("密钥", self.edit_byok_key), ("超时(秒)", self.edit_byok_timeout),
        ]):
            lb = QtWidgets.QLabel(label)
            lb.setObjectName("rowTitle")
            form.addWidget(lb, row, 0)
            form.addWidget(widget, row, 1)
        cl.addLayout(form)
        row_byok = QtWidgets.QHBoxLayout()
        row_byok.setSpacing(10)
        self.btn_byok_save = make_button("保存 BYOK", "primary", self._on_save_byok)
        self.btn_byok_clear = make_button("清除 BYOK", "danger", self._on_clear_byok)
        row_byok.addWidget(self.btn_byok_save)
        row_byok.addWidget(self.btn_byok_clear)
        row_byok.addStretch(1)
        cl.addLayout(row_byok)
        self.lbl_byok_status = QtWidgets.QLabel("")
        self.lbl_byok_status.setObjectName("hint")
        self.lbl_byok_status.setWordWrap(True)
        cl.addWidget(self.lbl_byok_status)

        # 翻译
        cl = self._new_card(lay, "翻译（互译）")
        self.chk_assist_translate = QtWidgets.QCheckBox("启用翻译（默认关闭）")
        self.chk_assist_translate.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_assist_translate.stateChanged.connect(
            lambda st: self._on_toggle_assist_module("translate", st))
        cl.addWidget(self.chk_assist_translate)
        lbl_tr = QtWidgets.QLabel(
            "中文 ↔ 英文互译。默认使用 BYOK（也可在下方切换为本地翻译器并配置路径与模型目录），开启时确认同意；启用后默认单按 Shift 在 中→英→译→中 循环"
            "（也可在下方改为自定义互译键或关闭单按 Shift 进入互译）："
            "「译」模式照常拼音选词（按 Tab 可在拼音选词与外文直录之间切换，外文直录直接键入外文→中文），"
            "原文攒在光标/候选区不上屏，停顿约 0.5 秒或句末自动翻译，"
            "译文在输入框/候选条预览；回车/空格上屏译文、Shift+回车上屏原文、Esc 清空；密码框不翻译、不记录正文。")
        lbl_tr.setObjectName("rowDesc")
        lbl_tr.setWordWrap(True)
        cl.addWidget(lbl_tr)
        self.seg_translate_target = Segmented(
            ["自动（中↔英）", "译成英文", "译成简体中文"], 0)
        self.seg_translate_target.changed.connect(self._on_translate_options_changed)
        self._add_row(
            cl, "目标语言",
            "自动：中文→英文、非中文→简体中文；也可强制译为英文或简体中文（仅改变发送给翻译后端的翻译指令）",
            self.seg_translate_target)
        self._add_separator(cl)
        self.seg_translate_backend = Segmented(["BYOK 接口（默认）", "本地翻译器"], 0)
        self.seg_translate_backend.changed.connect(self._on_translate_backend_changed)
        self._add_row(
            cl, "翻译后端",
            "BYOK：向「BYOK 接口」页保存的接口发送原文（需联网，默认）；本地翻译器：本机离线翻译，不联网、不读取 BYOK，需配置本地翻译器与模型目录",
            self.seg_translate_backend)
        self._add_separator(cl)
        tr_local_form = QtWidgets.QGridLayout()
        tr_local_form.setHorizontalSpacing(12)
        tr_local_form.setVerticalSpacing(8)
        tr_local_form.setColumnStretch(1, 1)
        self.edit_translate_local_translator = QtWidgets.QLineEdit()
        self.edit_translate_local_translator.setPlaceholderText(
            "/path/to/本地翻译器可执行文件（参数：<模型目录> --target en|zh --tone natural|formal；原文经 stdin 传入）")
        self.edit_translate_local_model_dir = QtWidgets.QLineEdit()
        self.edit_translate_local_model_dir.setPlaceholderText("/path/to/本地翻译模型目录")
        self.edit_translate_local_timeout = QtWidgets.QLineEdit("60")
        self.edit_translate_local_timeout.setFixedWidth(72)
        for row, (label, widget) in enumerate([
            ("本地翻译器", self.edit_translate_local_translator),
            ("翻译模型目录", self.edit_translate_local_model_dir),
            ("超时(秒)", self.edit_translate_local_timeout),
        ]):
            lb = QtWidgets.QLabel(label)
            lb.setObjectName("rowTitle")
            tr_local_form.addWidget(lb, row, 0)
            tr_local_form.addWidget(widget, row, 1)
        cl.addLayout(tr_local_form)
        tr_local_row = QtWidgets.QHBoxLayout()
        tr_local_row.setSpacing(10)
        self.btn_translate_local_save = make_button(
            "保存本地翻译配置", "ghost", self._on_save_translate_local)
        tr_local_row.addWidget(self.btn_translate_local_save)
        tr_local_row.addStretch(1)
        cl.addLayout(tr_local_row)
        self.lbl_translate_local_status = QtWidgets.QLabel("")
        self.lbl_translate_local_status.setObjectName("hint")
        self.lbl_translate_local_status.setWordWrap(True)
        cl.addWidget(self.lbl_translate_local_status)

        # 已导入本地翻译模型列表与删除管理（模型位于 models/translate；使用中的模型拒绝删除）
        self._add_separator(cl)
        tmhead = QtWidgets.QHBoxLayout()
        tmhead.setSpacing(8)
        tmt = QtWidgets.QLabel("已导入翻译模型")
        tmt.setObjectName("rowTitle")
        self.lbl_translate_models_count = QtWidgets.QLabel("")
        self.lbl_translate_models_count.setObjectName("hint")
        self.btn_translate_models_refresh = make_button("刷新", "ghost", self._refresh_translate_models)
        tmhead.addWidget(tmt)
        tmhead.addWidget(self.lbl_translate_models_count)
        tmhead.addStretch(1)
        tmhead.addWidget(self.btn_translate_models_refresh)
        cl.addLayout(tmhead)
        tmnote = QtWidgets.QLabel(
            "模型保存于本机数据目录 models/translate/<名字>（含 SHA256 校验清单）；可在下方离线导入或显式下载"
            "（tar 归档，支持断点续传），也可用命令行 translate-local import-model / download-model。"
            "删除会移除整个模型目录且不可恢复，正在被本地翻译配置使用的模型拒绝删除（请先切换模型目录或清除本地翻译配置）。")
        tmnote.setObjectName("hint")
        tmnote.setWordWrap(True)
        cl.addWidget(tmnote)
        self.translate_models_host = QtWidgets.QWidget()
        self.translate_models_host.setObjectName("listHost")
        self.translate_models_layout = QtWidgets.QVBoxLayout(self.translate_models_host)
        self.translate_models_layout.setContentsMargins(0, 0, 4, 0)
        self.translate_models_layout.setSpacing(6)
        self.translate_models_layout.addStretch(1)
        cl.addWidget(self.translate_models_host)
        self._translate_models = []
        self._translate_model_delete_btns = {}

        # 添加本地翻译模型：导入/下载后仅填入模型目录，不改本地翻译器配置
        self._add_separator(cl)
        tat = QtWidgets.QLabel("添加翻译模型（导入后填入模型目录，保存本地翻译配置后生效）")
        tat.setObjectName("rowTitle")
        cl.addWidget(tat)
        tanote = QtWidgets.QLabel(
            "下载仅支持 http(s):// 的 tar 归档并必须填写预期 SHA256 校验值（支持断点续传与取消）；"
            "离线导入以所选目录名作为模型名并生成 SHA256 清单。导入完成后会把模型目录填入上表，"
            "确认本地翻译器路径后点击「保存本地翻译配置」即可用于「译」模式（本机离线翻译，不联网）。")
        tanote.setObjectName("hint")
        tanote.setWordWrap(True)
        cl.addWidget(tanote)
        taform = QtWidgets.QGridLayout()
        taform.setHorizontalSpacing(12)
        taform.setVerticalSpacing(8)
        taform.setColumnStretch(1, 1)
        self.edit_tr_model_url = QtWidgets.QLineEdit()
        self.edit_tr_model_url.setPlaceholderText("https://…/model.tar.gz（tar / tar.gz / tar.xz 等，支持断点续传）")
        self.edit_tr_model_sha = QtWidgets.QLineEdit()
        self.edit_tr_model_sha.setPlaceholderText("64 位十六进制 SHA256 校验值（必填，不符会拒绝导入）")
        self.edit_tr_model_name = QtWidgets.QLineEdit()
        self.edit_tr_model_name.setPlaceholderText("模型名（下载必填；离线导入取目录名）")
        for row, (label, widget) in enumerate([
            ("下载地址", self.edit_tr_model_url),
            ("SHA256", self.edit_tr_model_sha),
            ("模型名", self.edit_tr_model_name),
        ]):
            lb = QtWidgets.QLabel(label)
            lb.setObjectName("rowTitle")
            taform.addWidget(lb, row, 0)
            taform.addWidget(widget, row, 1)
        cl.addLayout(taform)
        tarow = QtWidgets.QHBoxLayout()
        tarow.setSpacing(10)
        self.btn_translate_model_download = make_button(
            "下载并导入翻译模型", "primary", self._on_translate_download_model)
        self.btn_translate_model_import = make_button(
            "离线导入目录…", "ghost", self._on_translate_import_model_dir)
        tarow.addWidget(self.btn_translate_model_download)
        tarow.addWidget(self.btn_translate_model_import)
        tarow.addStretch(1)
        cl.addLayout(tarow)
        tmrow = QtWidgets.QHBoxLayout()
        tmrow.setSpacing(10)
        self.lbl_translate_model_progress = QtWidgets.QLabel("")
        self.lbl_translate_model_progress.setObjectName("hint")
        self.lbl_translate_model_progress.setWordWrap(True)
        self.lbl_translate_model_progress.setTextInteractionFlags(QtCore.Qt.TextSelectableByMouse)
        self.lbl_translate_model_progress.hide()
        self.btn_translate_model_cancel = make_button(
            "取消", "ghost", self._on_cancel_translate_model_task)
        self.btn_translate_model_cancel.hide()
        tmrow.addWidget(self.lbl_translate_model_progress, 1)
        tmrow.addWidget(self.btn_translate_model_cancel, 0, QtCore.Qt.AlignTop)
        cl.addLayout(tmrow)
        self._translate_model_task = None
        self._translate_model_task_timer = QtCore.QTimer(self)
        self._translate_model_task_timer.setInterval(120)
        self._translate_model_task_timer.timeout.connect(self._on_translate_model_task_tick)

        # 内置翻译模型清单（catalog）
        self._add_separator(cl)
        tch = QtWidgets.QHBoxLayout()
        tch.setSpacing(8)
        tct = QtWidgets.QLabel("内置模型清单")
        tct.setObjectName("rowTitle")
        self.lbl_translate_catalog_count = QtWidgets.QLabel("")
        self.lbl_translate_catalog_count.setObjectName("hint")
        self.btn_translate_catalog_refresh = make_button(
            "刷新", "ghost", self._refresh_translate_catalog)
        tch.addWidget(tct)
        tch.addWidget(self.lbl_translate_catalog_count)
        tch.addStretch(1)
        tch.addWidget(self.btn_translate_catalog_refresh)
        cl.addLayout(tch)
        tcnote = QtWidgets.QLabel(
            "清单来自内置/发行版/用户的 model-catalog.json（不内置第三方下载源）；点击「下载并安装」会下载 tar 归档、"
            "校验 SHA256 并导入翻译模型；带内置翻译运行时的条目完成后自动写入本地翻译配置并把后端切到本地翻译器"
            "（启用互译仍需在上方勾选）；未带运行时的条目仅下载模型。仅显式点击时联网。")
        tcnote.setObjectName("hint")
        tcnote.setWordWrap(True)
        cl.addWidget(tcnote)
        self.translate_catalog_host = QtWidgets.QWidget()
        self.translate_catalog_host.setObjectName("listHost")
        self.translate_catalog_layout = QtWidgets.QVBoxLayout(self.translate_catalog_host)
        self.translate_catalog_layout.setContentsMargins(0, 0, 4, 0)
        self.translate_catalog_layout.setSpacing(6)
        self.translate_catalog_layout.addStretch(1)
        cl.addWidget(self.translate_catalog_host)
        self._translate_catalog = []

        self._add_separator(cl)
        self.chk_translate_formal = QtWidgets.QCheckBox("正式语气（书面、得体；默认自然口语）")
        self.chk_translate_formal.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_translate_formal.stateChanged.connect(lambda _s: self._on_translate_options_changed())
        self._add_row(
            cl, "正式语气",
            "开启后要求译文使用正式、得体的书面语气；关闭保持自然、流畅语气；仅改提示词，不改变发送范围与隐私边界",
            self.chk_translate_formal)
        self._add_separator(cl)
        self._translate_key_value = "Shift"
        self._translate_key_loaded = "Shift"
        self.btn_translate_key = make_button(
            "互译键：单按 Shift（点击切换）", "ghost", self._cycle_translate_key)
        self.edit_translate_key = QtWidgets.QLineEdit()
        self.edit_translate_key.setPlaceholderText("自定义互译键（如 F9 / Control_R / 0xffc6）")
        self.edit_translate_key.setFixedWidth(220)
        self.edit_translate_key.returnPressed.connect(self._on_apply_translate_key)
        self.btn_translate_key_apply = make_button(
            "应用互译键", "ghost", self._on_apply_translate_key)
        tr_key_box = QtWidgets.QWidget()
        tr_key_lay = QtWidgets.QHBoxLayout(tr_key_box)
        tr_key_lay.setContentsMargins(0, 0, 0, 0)
        tr_key_lay.setSpacing(8)
        tr_key_lay.addWidget(self.btn_translate_key)
        tr_key_lay.addWidget(self.edit_translate_key)
        tr_key_lay.addWidget(self.btn_translate_key_apply)
        tr_key_lay.addStretch(1)
        self._add_row(
            cl, "互译快捷键",
            "默认单按 Shift（左右均可）在 中→英→译→中 循环；可关闭单按 Shift（仅中↔英），或改为 F1–F24、Control/Alt/Super 等不参与文字输入的按键直接进入/离开「译」模式；自定义键仅在互译可用时生效，密码框不触发",
            tr_key_box)
        self.lbl_assist_translate_status = QtWidgets.QLabel("")
        self.lbl_assist_translate_status.setObjectName("hint")
        self.lbl_assist_translate_status.setWordWrap(True)
        cl.addWidget(self.lbl_assist_translate_status)

        # AI 润色（仅语音转文字整理）
        cl = self._new_card(lay, "AI 润色（语音整理）")
        self.chk_assist_polish = QtWidgets.QCheckBox("启用 AI 润色（默认关闭）")
        self.chk_assist_polish.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_assist_polish.stateChanged.connect(
            lambda st: self._on_toggle_assist_module("polish", st))
        cl.addWidget(self.chk_assist_polish)
        lbl_pl = QtWidgets.QLabel(
            "仅用于语音转文字后的自动整理：打开开关后，每次语音识别完成都会自动去除口水话、语气词与重复，补标点与分段，保留原意；"
            "结果在编辑区/候选条预览确认。不是键入文字时的选中文本润色，不做 AI 问答、聊天或长文生成。"
            "与翻译共用 BYOK 配置但独立开关，开启需确认同意；不记录内容。语音转文字识别完成后自动生效。")
        lbl_pl.setObjectName("rowDesc")
        lbl_pl.setWordWrap(True)
        cl.addWidget(lbl_pl)
        self.lbl_assist_polish_status = QtWidgets.QLabel("")
        self.lbl_assist_polish_status.setObjectName("hint")
        self.lbl_assist_polish_status.setWordWrap(True)
        cl.addWidget(self.lbl_assist_polish_status)

        # 隐私与边界
        cl = self._new_card(lay, "隐私与边界")
        lbl_privacy = QtWidgets.QLabel(
            "默认全部关闭；未启用时不联网、不启动后台进程。仅在显式开启并主动调用时联网，"
            "请求只发往你配置的 BYOK 端点；不记录正文或历史，不上传、不参与同步与诊断导出；"
            "不提供 AI 问答/聊天/知识库/长文生成。")
        lbl_privacy.setObjectName("rowDesc")
        lbl_privacy.setWordWrap(True)
        cl.addWidget(lbl_privacy)

        lay.addStretch(1)
        self._refresh_assist()
        return page

    def _build_advanced_page(self):
        page, lay = self._scroll_page("高级", "输入法环境、配置备份、自动更新与维护工具")

        self._build_env_card(lay)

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
        self.lbl_update_status = QtWidgets.QLabel("")
        self.lbl_update_status.setObjectName("hint")
        self.lbl_update_status.setWordWrap(True)
        row_upd.addWidget(self.lbl_update_status, 1)
        cl.addLayout(row_upd)

        # 开发者模式（N-06，默认关；上屏事件仅本机 0600 JSONL）
        cl = self._new_card(lay, "开发者模式")
        self.chk_developer_mode = QtWidgets.QCheckBox("启用开发者模式（默认关闭，仅本机记录上屏事件）")
        self.chk_developer_mode.setCursor(QtCore.Qt.PointingHandCursor)
        self.chk_developer_mode.setChecked(str(self.cfg.get("DeveloperMode", "False")).strip() == "True")
        self.chk_developer_mode.stateChanged.connect(self._on_toggle_developer_mode)
        cl.addWidget(self.chk_developer_mode)
        lbl_dev_desc = QtWidgets.QLabel(
            "开启后仅把上屏事件明文写入本机 devlog.jsonl（权限 0600），用于排序调试与生成评测用例；"
            "不记录未上屏按键与剪贴板内容，密码框不记录（终端 sudo / 自绘密码框无法识别），"
            "不上传、不参与诊断日志导出。关闭时不建文件、零开销。")
        lbl_dev_desc.setObjectName("rowDesc")
        lbl_dev_desc.setWordWrap(True)
        cl.addWidget(lbl_dev_desc)
        self._add_separator(cl)
        row_dev = QtWidgets.QHBoxLayout()
        row_dev.setSpacing(10)
        self.lbl_devlog_status = QtWidgets.QLabel("")
        self.lbl_devlog_status.setObjectName("hint")
        self.lbl_devlog_status.setWordWrap(True)
        self.btn_export_devlog = make_button("导出开发者记录…", "ghost", self._on_export_devlog)
        self.btn_clear_devlog = make_button("清空开发者记录", "danger", self._on_clear_devlog)
        row_dev.addWidget(self.lbl_devlog_status, 1)
        row_dev.addWidget(self.btn_export_devlog)
        row_dev.addWidget(self.btn_clear_devlog)
        cl.addLayout(row_dev)
        self._refresh_devlog()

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
        kv.addWidget(self._kv("引擎 ABI", "v8"))
        kv.addStretch(1)
        cl.addLayout(kv)

        cl = self._new_card(lay, "文件与状态")
        self.about_rows = {}
        for key, label in [("config", "配置文件"), ("lexicon", "词库快照"),
                           ("phrases", "常用语文件"), ("user", "用户词频"),
                           ("schemes", "方案数据"), ("trad", "简繁映射"),
                           ("glyph", "u 模式字库"), ("stats", "统计目录")]:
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
        priv = QtWidgets.QLabel(
            "输入内容只在本机处理，不上传、不需要账号；输入法环境快照只保存原框架/自启动/环境变量等配置与路径，不含输入内容；打字统计默认关闭，仅在本机按天聚合计数、"
            "不记录输入文本、候选、应用名或按键顺序；只有「自动更新」会联网检查并下载新版本，"
            "可在「高级 → 自动更新」关闭。"
        )
        priv.setObjectName("hint")
        priv.setWordWrap(True)
        cl.addWidget(priv)

        cl = self._new_card(lay, "开源与致谢")
        lic = QtWidgets.QLabel(
            "代码以 MIT OR Apache-2.0 双许可发布；词库基于 rime-ice（GPL-3.0，语料本身不随程序分发）；"
            "双拼键位表由公开键位表整理，五笔 86/98 码表来自 rime-wubi 与 wubi98（LGPL-3.0）；"
            "简繁映射来自 OpenCC（Apache-2.0）；u 模式字库来自 togscc（MIT）、"
            "chinese-character-strokes（ISC）、Conway Stroke Data（CC-BY-4.0 / CC0-1.0）与 hanzi_chaizi（Apache-2.0）。\n"
            "数据来源与完整许可文本见安装目录中的 THIRD_PARTY_NOTICES.md 与版权文件。"
        )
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
            self._refresh_snippet_page()
        elif idx == 4:
            self._refresh_stats()
        elif idx == 5:
            self._refresh_assist()
        elif idx == 6:
            self._refresh_advanced()
        elif idx == 7:
            self._refresh_about()
        if idx in (0, 6):
            self._refresh_env_status()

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
        self._refresh_scheme_combo()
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
        if hasattr(self, "chk_developer_mode"):
            self.chk_developer_mode.blockSignals(True)
            self.chk_developer_mode.setChecked(str(self.cfg.get("DeveloperMode", "False")).strip() == "True")
            self.chk_developer_mode.blockSignals(False)
        # 数据缺失时置灰对应开关（核心/FFI 已自动回退：u 模式关闭、繁体回退简体）
        if "UmodeEnabled" in self.feature_checks:
            cb = self.feature_checks["UmodeEnabled"]
            ok = glyph_available()
            cb.setEnabled(ok)
            cb.setToolTip("" if ok else "glyph.bin 字库缺失或损坏，u 模式已禁用，全拼不受影响")
        if "TraditionalOutput" in self.feature_checks:
            cb = self.feature_checks["TraditionalOutput"]
            ok = trad_available()
            cb.setEnabled(ok)
            cb.setToolTip("" if ok else "trad.bin 映射表缺失或损坏，繁体输出将自动回退简体")
        if hasattr(self, "seg_sep"):
            pre_on = self.feature_checks.get("PreSegment") is not None and self.feature_checks["PreSegment"].isChecked()
            self.seg_sep.setEnabled(pre_on)
            self.seg_sep.set_current(1 if self.cfg.get("SyllableSeparator", "Apostrophe") == "Space" else 0)
        if hasattr(self, "stepper_stats_days"):
            try:
                sdays = int(self.cfg.get("StatsRetentionDays", "90"))
            except ValueError:
                sdays = 90
            sdays = max(1, min(365, sdays))
            self.stepper_stats_days._value = sdays
            self.stepper_stats_days.lbl.setText(str(sdays))
            self.stepper_stats_days._update_buttons()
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
        if hasattr(self, "seg_translate_target"):
            self._sync_translate_options_ui()

    def _sync_translate_options_ui(self):
        if hasattr(self, "seg_translate_target"):
            tgt = str(self.cfg.get("AssistTranslateTarget", "Auto")).strip()
            self.seg_translate_target.set_current(
                {"Auto": 0, "English": 1, "Chinese": 2}.get(tgt, 0))
        if hasattr(self, "chk_translate_formal"):
            self.chk_translate_formal.blockSignals(True)
            self.chk_translate_formal.setChecked(
                str(self.cfg.get("AssistTranslateFormal", "False")).strip() == "True")
            self.chk_translate_formal.blockSignals(False)
        if hasattr(self, "seg_translate_backend"):
            backend = str(self.cfg.get("AssistTranslateBackend", "Byok")).strip().lower()
            self.seg_translate_backend.set_current(1 if backend in ("local", "offline") else 0)
        if hasattr(self, "btn_translate_key"):
            key = str(self.cfg.get("AssistTranslateKey", "Shift")).strip() or "Shift"
            if key not in ("Shift", "off"):
                ok, norm = normalize_translate_key(key)
                key = norm if ok else "Shift"
            self._set_translate_key_ui(key)
            if hasattr(self, "edit_translate_key") and not self.edit_translate_key.hasFocus():
                prev_key = getattr(self, "_translate_key_loaded", "")
                cur_key = self.edit_translate_key.text().strip()
                if key in ("Shift", "off"):
                    if cur_key == prev_key:
                        self.edit_translate_key.clear()
                elif not cur_key or cur_key == prev_key:
                    self.edit_translate_key.setText(key)
            self._translate_key_loaded = key

    def _on_translate_options_changed(self, *_):
        if not hasattr(self, "seg_translate_target") or not hasattr(self, "chk_translate_formal"):
            return
        idx = self.seg_translate_target.current()
        target = {0: "Auto", 1: "English", 2: "Chinese"}.get(idx, "Auto")
        formal = "True" if self.chk_translate_formal.isChecked() else "False"
        self.cfg = load_settings()
        self.cfg["AssistTranslateTarget"] = target
        self.cfg["AssistTranslateFormal"] = formal
        write_ini_keys(rstype_conf_path(), {
            "AssistTranslateTarget": target,
            "AssistTranslateFormal": formal,
        })
        reload_addon("rstype")
        self._toast("已保存翻译目标/语气选项（下一句翻译生效）")

    def _on_translate_backend_changed(self, *_):
        if not hasattr(self, "seg_translate_backend"):
            return
        backend = "Local" if self.seg_translate_backend.current() == 1 else "Byok"
        write_ini_keys(rstype_conf_path(), {"AssistTranslateBackend": backend})
        self.cfg = load_settings()
        reload_addon("rstype")
        self._refresh_assist()
        self._toast("已切换翻译后端：" + ("本地翻译器（离线）" if backend == "Local" else "BYOK 接口"))

    def _on_save_translate_local(self, *_):
        tr = self.edit_translate_local_translator.text().strip()
        md = self.edit_translate_local_model_dir.text().strip()
        timeout_text = self.edit_translate_local_timeout.text().strip() or "60"
        if not md:
            self.lbl_translate_local_status.setText(
                "请填写本地翻译器路径与模型目录（均需绝对路径）。")
            self._toast("本地翻译配置不完整")
            return
        try:
            timeout = int(timeout_text)
        except ValueError:
            self.lbl_translate_local_status.setText("超时应为 5–300 的整数秒。")
            self._toast("本地翻译超时无效")
            return
        args = ["translate-local", "configure"]
        if tr:
            args += ["--translator", tr]
        args += ["--model-dir", md, "--timeout", str(timeout)]
        ok, out, err = self._run_assist_cmd(args)
        if not ok:
            msg = (err or out or "保存失败").strip()
            self.lbl_translate_local_status.setText(f"保存本地翻译配置失败：{msg[:200]}")
            self._toast("本地翻译配置保存失败")
            return
        self._refresh_assist()
        self._toast("已保存本地翻译配置（0600）")

    TRANSLATE_KEY_LABELS = {"Shift": "单按 Shift", "off": "关闭"}

    def _set_translate_key_ui(self, key):
        key = str(key or "Shift")
        if key in self.TRANSLATE_KEY_LABELS:
            self._translate_key_value = key
            if hasattr(self, "btn_translate_key"):
                self.btn_translate_key.setText(
                    f"互译键：{self.TRANSLATE_KEY_LABELS[key]}（点击切换）")
        elif hasattr(self, "btn_translate_key"):
            self.btn_translate_key.setText(f"互译键：{key}（自定义，点击切回预设）")

    def _cycle_translate_key(self):
        if hasattr(self, "edit_translate_key") and self.edit_translate_key.text().strip():
            self.edit_translate_key.clear()
            self._set_translate_key_ui("Shift")
        else:
            cur = getattr(self, "_translate_key_value", "Shift")
            self._set_translate_key_ui("off" if cur == "Shift" else "Shift")
        self._on_apply_translate_key()

    def _on_apply_translate_key(self, *_):
        raw = self.edit_translate_key.text().strip() if hasattr(self, "edit_translate_key") else ""
        if raw:
            ok, val = normalize_translate_key(raw)
            if not ok:
                self._toast("互译快捷键无效，未保存")
                if hasattr(self, "lbl_assist_translate_status"):
                    self.lbl_assist_translate_status.setText(f"互译快捷键无效：{val}")
                return
            key = val
            if key in ("Shift", "off"):
                self._translate_key_value = key
        else:
            key = getattr(self, "_translate_key_value", "Shift")
        write_ini_keys(rstype_conf_path(), {"AssistTranslateKey": key})
        self.cfg = load_settings()
        self._translate_key_loaded = key
        self._set_translate_key_ui(key)
        if hasattr(self, "edit_translate_key"):
            if key in self.TRANSLATE_KEY_LABELS:
                self.edit_translate_key.clear()
            else:
                self.edit_translate_key.setText(key)
        reload_addon("rstype")
        self._toast(f"已保存互译快捷键：{self.TRANSLATE_KEY_LABELS.get(key, key)}")

    def _refresh_scheme_combo(self):
        if not hasattr(self, "combo_shuangpin") or not hasattr(self, "combo_wubi"):
            return
        valid_keys = {k for k, _ in SCHEME_CHOICES}
        configured = str(self.cfg.get("Scheme", "full")).strip().lower()
        if configured not in valid_keys:
            configured = "full"
        sp_choices = list(SHUANGPIN_CHOICES)
        wubi_choices = list(WUBI_CHOICES)
        sp_status = {key: scheme_status(key) for key, _ in sp_choices}
        wubi_status = {key: scheme_status(key) for key, _ in wubi_choices}
        fallback_reason = ""
        effective = configured
        if effective != "full":
            ok, reason = scheme_status(effective)
            if not ok:
                fallback_reason = reason
                effective = "full"
        kind = 0 if effective == "full" else (2 if effective in WUBI_SCHEME_IDS else 1)

        def fill_combo(combo, choices, status, wanted, active_kind):
            keys = [k for k, _ in choices]
            selected = 0
            if wanted in keys:
                selected = keys.index(wanted)
            else:
                for i, key in enumerate(keys):
                    if status[key][0]:
                        selected = i
                        break
            combo.blockSignals(True)
            combo.clear()
            for key, label in choices:
                ok, reason = status[key]
                combo.addItem(label if ok else f"{label}（数据不可用）", key, enabled=ok,
                              tooltip=f"不可用：{reason}；将回退全拼" if not ok else "")
            combo.setCurrentIndex(selected if combo.count() else -1)
            combo.blockSignals(False)
            combo.setEnabled(kind == active_kind)

        wanted = effective if effective != "full" else configured
        fill_combo(self.combo_shuangpin, sp_choices, sp_status,
                   wanted if wanted not in WUBI_SCHEME_IDS else "", 1)
        fill_combo(self.combo_wubi, wubi_choices, wubi_status,
                   wanted if wanted in WUBI_SCHEME_IDS else "", 2)
        if kind == 1:
            self.combo_shuangpin.setToolTip("各双拼方案使用独立的用户词频文件，切换即时生效；数据缺失或损坏时该项置灰并回退全拼")
        else:
            self.combo_shuangpin.setToolTip("选择「双拼」类型后可修改具体双拼方案")
        if kind == 2:
            self.combo_wubi.setToolTip("五笔 86 / 98 各自使用独立用户词频文件，切换即时生效；数据缺失或损坏时该项置灰并回退全拼")
        else:
            self.combo_wubi.setToolTip("选择「五笔」类型后可修改具体五笔方案")
        self.seg_scheme_kind.set_current(kind)
        any_sp_ok = any(ok for ok, _ in sp_status.values())
        any_wubi_ok = any(ok for ok, _ in wubi_status.values())
        self.seg_scheme_kind.set_item_enabled(1, any_sp_ok)
        self.seg_scheme_kind.set_item_enabled(2, any_wubi_ok)
        btns = self.seg_scheme_kind._buttons
        btns[1].setToolTip("" if any_sp_ok else "双拼方案数据缺失或损坏，暂不可用")
        btns[2].setToolTip("" if any_wubi_ok else "五笔方案数据缺失或损坏，暂不可用")
        note = ""
        if fallback_reason:
            label = dict(SCHEME_CHOICES).get(configured, configured)
            note = f"当前配置的方案「{label}」不可用（{fallback_reason}），已按全拼显示。"
        self.lbl_scheme_note.setText(note)
        self.lbl_scheme_note.setVisible(bool(note))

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
            w = item.widget()
            if w is not None:
                w.hide()
                w.setParent(None)
                w.deleteLater()
            elif item.layout() is not None:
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
            w = it.widget()
            if w is not None:
                w.hide()
                w.setParent(None)
                w.deleteLater()
            elif it.layout() is not None:
                self._clear_layout(it.layout())

    def _phrase_row(self, idx, code, text, weight):
        row = HoverRow()
        lay = QtWidgets.QHBoxLayout(row)
        lay.setContentsMargins(12, 7, 8, 7)
        lay.setSpacing(8)
        pill = QtWidgets.QLabel(code)
        pill.setObjectName("codePill")
        pill.setMaximumWidth(170)
        pill.setToolTip(code)
        txt = ElidedLabel(text)
        txt.setObjectName("rowTitle")
        acts = QtWidgets.QWidget(row)
        acts.setFixedWidth(28)
        act_lay = QtWidgets.QHBoxLayout(acts)
        act_lay.setContentsMargins(0, 0, 0, 0)
        act_lay.setSpacing(0)
        del_btn = RowIconButton("trash", "删除常用语",
                                lambda _c=False, i=idx: self._on_delete_phrase(i), row, danger=True)
        act_lay.addWidget(del_btn, 0, QtCore.Qt.AlignCenter)
        lay.addWidget(pill, 0, QtCore.Qt.AlignVCenter)
        lay.addWidget(txt, 1, QtCore.Qt.AlignVCenter)
        lay.addWidget(acts, 0, QtCore.Qt.AlignVCenter)
        row.add_hover_button(del_btn, always=False)
        for w in [row] + row.findChildren(QtWidgets.QWidget):
            w.setContextMenuPolicy(QtCore.Qt.NoContextMenu)
        return row

    def _on_snippet_tab(self, idx):
        if hasattr(self, "seg_snippet_tab"):
            self.seg_snippet_tab.set_current(idx)
        if hasattr(self, "snippet_stack"):
            self.snippet_stack.setCurrentIndex(idx)
        if idx == 1:
            self._refresh_clipboard_list()
        else:
            self._refresh_phrase_list()

    def _refresh_snippet_page(self):
        if not hasattr(self, "seg_snippet_tab"):
            return
        if self.seg_snippet_tab.current() == 1:
            self._refresh_clipboard_list()
        else:
            self._refresh_phrase_list()

    def _refresh_clipboard_list(self):
        if not hasattr(self, "clip_layout"):
            return
        while self.clip_layout.count():
            it = self.clip_layout.takeAt(0)
            w = it.widget()
            if w is not None:
                w.hide()
                w.setParent(None)
                w.deleteLater()
            elif it.layout() is not None:
                self._clear_layout(it.layout())
        entries, via_service = load_clipboard_entries()
        self._clip_entries = entries
        self._clip_via_service = via_service
        self.lbl_clip_count.setText(f"共 {len(entries)} 条" if entries else "")
        if via_service:
            self.lbl_clip_note.hide()
        else:
            self.lbl_clip_note.setText(
                "剪贴板服务未运行或不可达，以下为本地 clipboard.tsv 的只读记录；"
                "启动 RsType 接管后可置顶、删除或清空。")
            self.lbl_clip_note.show()
        if not entries:
            empty = QtWidgets.QLabel("暂无剪贴板内容：复制文字或图片后会自动记录（需开启「剪贴板历史」）。")
            empty.setObjectName("emptyHint")
            empty.setAlignment(QtCore.Qt.AlignCenter)
            empty.setWordWrap(True)
            self.clip_layout.addWidget(empty)
        else:
            for idx, entry in enumerate(entries):
                self.clip_layout.addWidget(self._clip_row(idx, entry, via_service))
        self.clip_layout.addStretch(1)

    def _clip_row(self, idx, entry, editable):
        row = HoverRow()
        lay = QtWidgets.QHBoxLayout(row)
        lay.setContentsMargins(12, 7, 8, 7)
        lay.setSpacing(8)
        kind = QtWidgets.QLabel("图片" if entry.get("is_image") else "文本")
        kind.setObjectName("codePill")
        kind.setAlignment(QtCore.Qt.AlignCenter)
        kind.setMinimumWidth(38)
        text = str(entry.get("text", ""))
        if entry.get("is_image"):
            # 左侧已有「图片」标签，右侧只显示文件名，避免重复的「图片 · 」
            shown = Path(text).name or "图片"
            tip = text
        else:
            shown = text.replace("\r", " ").replace("\n", " ").strip()
            tip = text
        preview = ElidedLabel(shown)
        preview.setObjectName("rowTitle")
        preview.setToolTip(tip)
        pinned = bool(entry.get("pinned"))
        acts = QtWidgets.QWidget(row)
        acts.setFixedWidth(60)
        act_lay = QtWidgets.QHBoxLayout(acts)
        act_lay.setContentsMargins(0, 0, 0, 0)
        act_lay.setSpacing(4)
        pin_btn = RowIconButton("pin", "取消置顶" if pinned else "置顶",
                                lambda _c=False, i=idx: self._on_toggle_clip_pin(i), row,
                                checkable=True)
        pin_btn.setChecked(pinned)
        del_btn = RowIconButton("trash", "删除剪贴板条目",
                                lambda _c=False, i=idx: self._on_delete_clip(i), row, danger=True)
        for b in (pin_btn, del_btn):
            if not editable:
                b.setEnabled(False)
                b.setToolTip("剪贴板服务未运行，只读展示")
        act_lay.addWidget(pin_btn, 0, QtCore.Qt.AlignCenter)
        act_lay.addWidget(del_btn, 0, QtCore.Qt.AlignCenter)
        lay.addWidget(kind, 0, QtCore.Qt.AlignVCenter)
        lay.addWidget(preview, 1, QtCore.Qt.AlignVCenter)
        lay.addWidget(acts, 0, QtCore.Qt.AlignVCenter)
        # 已置顶常显图钉（强调色表示置顶态），其余按钮仅在鼠标悬浮到该行时出现
        row.add_hover_button(pin_btn, always=pinned)
        row.add_hover_button(del_btn, always=False)
        # 列表项不提供右键菜单（避免 QLabel 可选文本弹出复制/全选等默认菜单）
        for w in [row] + row.findChildren(QtWidgets.QWidget):
            w.setContextMenuPolicy(QtCore.Qt.NoContextMenu)
        return row

    def _clipboard_service_action(self, payload, ok_msg):
        resp = clipboardd_request(payload)
        if resp is None:
            self._toast("剪贴板服务未运行，无法修改剪贴板历史")
            self._refresh_clipboard_list()
            return False
        if resp.startswith("ERR\t"):
            err = "操作失败"
            try:
                err = bytes.fromhex(resp.split("\t", 1)[1]).decode("utf-8", "replace") or err
            except (ValueError, IndexError, UnicodeDecodeError):
                pass
            self._toast(f"操作失败：{err}")
            return False
        self._refresh_clipboard_list()
        self._toast(ok_msg)
        return True

    def _on_toggle_clip_pin(self, idx):
        entries = getattr(self, "_clip_entries", [])
        if not (0 <= idx < len(entries)):
            return
        entry = entries[idx]
        payload = "TOGGLE_PIN\t" + str(entry.get("text", "")).encode("utf-8").hex()
        self._clipboard_service_action(payload, "已取消置顶" if entry.get("pinned") else "已置顶")

    def _on_delete_clip(self, idx):
        entries = getattr(self, "_clip_entries", [])
        if not (0 <= idx < len(entries)):
            return
        payload = "DELETE\t" + str(entries[idx].get("text", "")).encode("utf-8").hex()
        self._clipboard_service_action(payload, "已删除剪贴板条目")

    # ----- 回调 -----
    def _scheme_label(self, key):
        return dict(SCHEME_CHOICES).get(key, key)

    def _apply_scheme_choice(self, key):
        self.cfg["Scheme"] = key
        write_ini_keys(rstype_conf_path(), {"Scheme": key})
        reload_addon("rstype")
        self._refresh_scheme_combo()
        self._toast(f"输入方案已切换为 {self._scheme_label(key)}")

    def _pick_available_scheme(self, kind, current):
        if kind == 1:
            choices = SHUANGPIN_CHOICES
            combo = getattr(self, "combo_shuangpin", None)
            empty_msg = "没有可用的双拼方案（数据缺失或损坏）"
        else:
            choices = WUBI_CHOICES
            combo = getattr(self, "combo_wubi", None)
            empty_msg = "没有可用的五笔方案（数据缺失或损坏）"
        keys = [k for k, _ in choices]
        for candidate in (current, self._combo_data(combo)):
            if candidate in keys and scheme_status(candidate)[0]:
                return candidate
        for key in keys:
            if scheme_status(key)[0]:
                return key
        self._toast(empty_msg)
        self._refresh_scheme_combo()
        return ""

    @staticmethod
    def _combo_data(combo):
        if combo is None:
            return ""
        idx = combo.currentIndex()
        return combo.itemData(idx) if idx >= 0 else ""

    def _on_scheme_kind_changed(self, idx):
        if not hasattr(self, "seg_scheme_kind"):
            return
        current = str(self.cfg.get("Scheme", "full")).strip().lower()
        if current not in {k for k, _ in SCHEME_CHOICES}:
            current = "full"
        if idx == 0:
            new = "full"
        elif idx == 1:
            new = self._pick_available_scheme(1, current)
            if not new:
                return
        else:
            new = self._pick_available_scheme(2, current)
            if not new:
                return
        if new == current:
            self._refresh_scheme_combo()
            return
        self._apply_scheme_choice(new)

    def _on_scheme_changed(self, idx):
        if idx < 0 or not self.combo_shuangpin.isEnabled() or not self.combo_shuangpin.itemEnabled(idx):
            return
        key = self.combo_shuangpin.itemData(idx)
        if key not in {k for k, _ in SHUANGPIN_CHOICES}:
            return
        self._apply_scheme_choice(key)

    def _on_wubi_scheme_changed(self, idx):
        if not hasattr(self, "combo_wubi") or idx < 0 or not self.combo_wubi.isEnabled():
            return
        if not self.combo_wubi.itemEnabled(idx):
            return
        key = self.combo_wubi.itemData(idx)
        if key not in WUBI_SCHEME_IDS:
            return
        self._apply_scheme_choice(key)

    def _on_shift_toggle(self, idx):
        val = "Off" if idx == 1 else "Both"
        self.cfg["ShiftToggle"] = val
        write_ini_keys(rstype_conf_path(), {"ShiftToggle": val})
        reload_addon("rstype")
        if hasattr(self, "combo_shift"):
            self._toast(f"中英文切换已更新为 {self.combo_shift.itemText(idx)}")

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
        if key == "PreSegment" and hasattr(self, "seg_sep"):
            self.seg_sep.setEnabled(val == "True")
        if key == "StatsEnabled":
            self._refresh_stats()


    def _on_clipboard_retention(self, value):
        self.cfg["ClipboardRetentionDays"] = str(value)
        write_ini_keys(rstype_conf_path(), {"ClipboardRetentionDays": str(value)})
        reload_addon("rstype")

    def _refresh_env_status(self):
        if not hasattr(self, "lbl_env_status"):
            return
        ok, out, err = self._run_config_cmd(["env", "status", "--json"], timeout=20)
        if not ok:
            self.lbl_env_status.setText(
                "无法读取输入法环境状态" + (f"：{err}" if err else "（找不到 rstype-config）")
            )
            self.lbl_env_status.setToolTip("")
            return
        try:
            data = json.loads(out)
        except Exception:
            self.lbl_env_status.setText("环境状态输出无法解析（可运行 rstype-config env status 查看）")
            self.lbl_env_status.setToolTip("")
            return
        mode = data.get("mode", "rstype")
        framework = data.get("framework", "unknown")
        baseline_ok = bool(data.get("baseline_found"))
        snap_ok = bool(data.get("snapshot_exists"))
        perms = data.get("snapshot_permissions", "")
        mode_txt = "RsType 接管输入法（rstype）" if mode == "rstype" else "系统输入法（system）"
        fw_names = {
            "fcitx4": "fcitx4",
            "fcitx5": "系统 fcitx5",
            "ibus": "ibus",
            "none": "无/其他",
            "unknown": "未知（系统基准缺失）",
        }
        fw_txt = fw_names.get(framework, framework)
        if not snap_ok:
            snap_txt = "尚未生成"
        else:
            snap_txt = f"已生成（权限 {perms or '?'}）"
        if data.get("snapshot_error"):
            snap_txt += f"，错误：{data['snapshot_error']}"
        self._env_mode = "system" if mode == "system" else "rstype"
        if hasattr(self, "btn_env_swap"):
            if self._env_mode == "system":
                self.btn_env_swap.setText("切换回 RsType")
                kind = "primary"
            else:
                self.btn_env_swap.setText("切换到系统输入法")
                kind = "ghost"
            if self.btn_env_swap.objectName() != kind:
                self.btn_env_swap.setObjectName(kind)
                self.btn_env_swap.style().unpolish(self.btn_env_swap)
                self.btn_env_swap.style().polish(self.btn_env_swap)
            self.btn_env_swap.setEnabled(True)
        self.lbl_env_status.setText(
            f"当前模式：{mode_txt} · 原框架：{fw_txt}\n"
            f"用户快照：{snap_txt} · 系统基准：{'可用' if baseline_ok else '缺失或无效'}"
        )
        self.lbl_env_status.setToolTip(
            f"快照文件：{data.get('snapshot_file', '')}（仅配置与路径，不含输入内容）\n"
            f"模式文件：{data.get('mode_file', '')}"
        )

    def _on_env_swap(self):
        if getattr(self, "_env_mode", "rstype") == "system":
            self._on_env_use_rstype()
        else:
            self._on_env_use_system()

    def _on_env_use_system(self):
        ok = ConfirmDialog.ask(
            self,
            "切换到系统输入法",
            "将停用 RsType 并恢复原系统输入法（仅当前用户，不改系统配置）。\n\n"
            "切换后请重开应用或注销重新登录才彻底生效。确定继续？",
            confirm_label="切换",
        )
        if not ok:
            return
        ok, out, err = self._run_config_cmd(["env", "use-system"], timeout=40)
        self._refresh_env_status()
        if not ok:
            self._toast("切换失败")
            ConfirmDialog.alert(self, "切换失败", err or out or "rstype-config env use-system 失败")
            return
        msg = "已切换到系统输入法，请重开应用或注销生效；如需回到 RsType，可在本窗口点击「切换回 RsType」。"
        self.lbl_env_status.setToolTip((out or "")[:600])
        self._toast("已切换到系统输入法，请重开应用或注销重登")
        ConfirmDialog.alert(self, "已切换到系统输入法", msg)

    def _on_env_use_rstype(self):
        ok = ConfirmDialog.ask(
            self,
            "切换回 RsType",
            "将恢复 RsType 自启动并停用原系统输入法（仅当前用户，不改系统配置）。\n\n"
            "切回 RsType 会预热新实例并原子交接输入法，已打开的应用无需重启即可继续输入。确定继续？",
            confirm_label="切换",
        )
        if not ok:
            return
        ok, out, err = self._run_config_cmd(["env", "use-rstype"], timeout=40)
        self._refresh_env_status()
        if not ok:
            self._toast("切换失败")
            ConfirmDialog.alert(self, "切换失败", err or out or "rstype-config env use-rstype 失败")
            return
        msg = "已切换回 RsType，已打开的应用无需重启即可继续输入；如个别应用仍异常，重开该应用即可。"
        self.lbl_env_status.setToolTip((out or "")[:600])
        self._toast("已切换回 RsType，已打开应用无需重启")
        ConfirmDialog.alert(self, "已切换回 RsType", msg)

    def _on_env_redetect(self):
        ok = ConfirmDialog.ask(
            self,
            "重新探测环境快照",
            "将依据系统基准重新生成当前用户环境快照并应用自启动与用户环境变量（不改系统配置）。确定继续？",
            confirm_label="重新探测",
        )
        if not ok:
            return
        ok, out, err = self._run_config_cmd(["env", "redetect"], timeout=40)
        self._refresh_env_status()
        if not ok:
            self._toast("重新探测失败")
            ConfirmDialog.alert(self, "重新探测失败", err or out or "rstype-config env redetect 失败")
            return
        self.lbl_env_status.setToolTip((out or "")[:600])
        self._toast("已重新探测并重建环境快照")

    def _on_syllable_separator(self, idx):
        val = "Space" if idx == 1 else "Apostrophe"
        self.cfg["SyllableSeparator"] = val
        write_ini_keys(rstype_conf_path(), {"SyllableSeparator": val})
        reload_addon("rstype")
        self._toast(f"分音节分隔符已切换为{'空格' if val == 'Space' else '撇号'}")

    def _on_stats_retention(self, value):
        self.cfg["StatsRetentionDays"] = str(value)
        write_ini_keys(rstype_conf_path(), {"StatsRetentionDays": str(value)})
        reload_addon("rstype")
        self._refresh_stats()
        self._toast(f"统计保留天数已设为 {value} 天")

    def _on_clear_stats(self):
        s = stats_summary()
        if s["tracked_days"] == 0:
            self._toast("没有统计记录需要清空")
            return
        ok = ConfirmDialog.ask(
            self, "清空统计记录",
            f"将删除本机全部 {s['tracked_days']} 天的打字统计记录（不可恢复）。确定继续？",
            confirm_label="清空",
        )
        if not ok:
            return
        prev_enabled = self.cfg.get("StatsEnabled", "False") == "True"
        removed = 0
        try:
            if prev_enabled:
                # 先让运行中的输入法落盘并停止累计（内存清空）再删文件，避免清空后又被写回
                write_ini_keys(rstype_conf_path(), {"StatsEnabled": "False"})
                reload_addon("rstype")
                self.cfg["StatsEnabled"] = "False"
            d = stats_dir()
            if d.exists():
                for p in d.iterdir():
                    if p.is_file() and p.suffix == ".json" and re.fullmatch(r"\d{4}-\d{2}-\d{2}", p.stem):
                        try:
                            p.unlink()
                            removed += 1
                        except OSError:
                            pass
        except OSError as e:
            self._toast(f"清空失败：{e}")
            return
        finally:
            if prev_enabled:
                try:
                    write_ini_keys(rstype_conf_path(), {"StatsEnabled": "True"})
                    reload_addon("rstype")
                    self.cfg["StatsEnabled"] = "True"
                except OSError:
                    pass
        cb = self.feature_checks.get("StatsEnabled")
        if cb is not None:
            cb.blockSignals(True)
            cb.setChecked(self.cfg.get("StatsEnabled", "False") != "False")
            cb.blockSignals(False)
        self._refresh_stats()
        self._toast(f"已清空 {removed} 天统计记录")

    def _on_heatmap_scope(self, idx):
        self._heatmap_scope = max(0, min(len(HEATMAP_SCOPES) - 1, int(idx)))
        self._refresh_stats()

    def _on_refresh_stats(self):
        # 运行中的统计每 30 秒才落盘一次；先重载 addon 触发立即落盘，再读取磁盘数据
        if self.cfg.get("StatsEnabled", "False") == "True":
            reload_addon("rstype")
        self._refresh_stats()
        self._toast("统计已刷新")

    def _refresh_stats(self):
        if not hasattr(self, "stats_values"):
            return
        try:
            s = stats_summary()
        except Exception:
            self.lbl_stats_today.setText("读取统计失败，请检查统计目录权限")
            return
        if hasattr(self, "stepper_stats_days"):
            try:
                days = int(self.cfg.get("StatsRetentionDays", "90"))
            except ValueError:
                days = 90
            days = max(1, min(365, days))
            self.stepper_stats_days._value = days
            self.stepper_stats_days.lbl.setText(str(days))
            self.stepper_stats_days._update_buttons()

        def fmt_dur(sec):
            sec = int(sec)
            if sec < 60:
                return f"{sec} 秒"
            if sec < 3600:
                return f"{sec // 60} 分 {sec % 60} 秒"
            return f"{sec // 3600} 小时 {(sec % 3600) // 60} 分"

        today = s["today"]
        vals = {
            "keys": str(today["total_keys"]),
            "chars": str(today["committed_chars"]),
            "active": fmt_dur(today["active_seconds"]),
            "cpm": str(s["today_cpm"]),
            "streak": str(s["streak_days"]),
            "days": str(s["tracked_days"]),
        }
        for k, v in vals.items():
            if k in self.stats_values:
                self.stats_values[k].setText(v)
        enabled = self.cfg.get("StatsEnabled", "False") == "True"
        if today["total_keys"] == 0 and today["committed_chars"] == 0 and today["active_seconds"] == 0:
            self.lbl_stats_today.setText(
                "今日暂无统计数据（开启统计并打字后显示；关闭时不会累计新数据）"
            )
        else:
            self.lbl_stats_today.setText(
                f"今日 {today['date']}；全部记录累计按键 {s['total_keys']} 次、上屏 {s['committed_chars']} 字、"
                f"活跃 {fmt_dur(s['active_seconds'])}（{'统计已开启' if enabled else '统计已关闭'}，保留 {self.cfg.get('StatsRetentionDays', '90')} 天）"
            )
        recent = s["recent"]
        if recent:
            lines = []
            for day in reversed(recent):
                lines.append(
                    f"{day['date']}  按键 {day['total_keys']} · 上屏 {day['committed_chars']} 字 · 活跃 {fmt_dur(day['active_seconds'])}"
                )
            self.lbl_stats_recent.setText("\n".join(lines))
        else:
            self.lbl_stats_recent.setText("暂无统计记录")
        if hasattr(self, "heatmap"):
            scope_idx = max(0, min(len(HEATMAP_SCOPES) - 1, getattr(self, "_heatmap_scope", 0)))
            counts = stats_key_counts(scope=HEATMAP_SCOPES[scope_idx])
            self.heatmap.set_counts(counts)
            total = sum(counts.values())
            if total == 0:
                self.lbl_heatmap_summary.setText("暂无按键统计（开启统计并打字后显示）")
            else:
                top = sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))[:5]

                def _key_name(k):
                    return HEATMAP_KEY_NAMES.get(k, k.upper() if len(k) == 1 else k)

                top_txt = " · ".join(f"{_key_name(k)} {v} 次" for k, v in top)
                scope_name = ("今日", "近 7 天", "近 30 天", "全部记录")[scope_idx]
                self.lbl_heatmap_summary.setText(
                    f"{scope_name}共 {total} 次按键；最常用：{top_txt}（「其他」含功能键、导航键、小键盘等未单列按键）")

    def _on_clear_clipboard(self):
        resp = clipboardd_request("CLEAR")
        if resp is not None and resp.startswith("ERR\t"):
            err = "操作失败"
            try:
                err = bytes.fromhex(resp.split("\t", 1)[1]).decode("utf-8", "replace") or err
            except (ValueError, IndexError, UnicodeDecodeError):
                pass
            self._toast(f"清空失败：{err}")
            return
        if resp is None:
            # 服务未运行：回退清理本地历史文件与图片目录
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
        if hasattr(self, "clip_layout"):
            self._refresh_clipboard_list()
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

    # ---------------- 智能助手（v0.4） ----------------
    def _run_assist_cmd(self, args, timeout=20, stdin_text=None):
        exe = rstype_assist_bin()
        if exe is None:
            return False, "", "找不到 rstype-assist 命令"
        try:
            out = subprocess.run([str(exe)] + list(args), input=stdin_text,
                                 capture_output=True, text=True, timeout=timeout)
            return out.returncode == 0, out.stdout.strip(), out.stderr.strip()
        except Exception as e:
            return False, "", str(e)

    def _query_assist_status(self):
        exe = rstype_assist_bin()
        if exe is None:
            return None, "找不到 rstype-assist 命令"
        try:
            out = subprocess.run([str(exe), "status", "--json"], capture_output=True,
                                 text=True, timeout=10)
        except Exception as e:
            return None, str(e)
        if out.returncode != 0:
            return None, (out.stderr or out.stdout or "读取状态失败").strip()[:200]
        try:
            lines = [l for l in out.stdout.splitlines() if l.strip()]
            data = json.loads(lines[-1])
            if isinstance(data, dict):
                return data, None
        except Exception as e:
            return None, f"状态输出无法解析：{e}"
        return None, "状态输出无法解析"

    def _query_voice_status(self):
        exe = rstype_assist_bin()
        if exe is None:
            return None, "找不到 rstype-assist 命令"
        try:
            out = subprocess.run([str(exe), "voice", "status", "--json"], capture_output=True,
                                 text=True, timeout=10)
        except Exception as e:
            return None, str(e)
        if out.returncode != 0:
            return None, (out.stderr or out.stdout or "读取语音状态失败").strip()[:200]
        try:
            lines = [l for l in out.stdout.splitlines() if l.strip()]
            data = json.loads(lines[-1])
            if isinstance(data, dict):
                return data, None
        except Exception as e:
            return None, f"语音状态输出无法解析：{e}"
        return None, "语音状态输出无法解析"

    def _query_translate_local_status(self):
        exe = rstype_assist_bin()
        if exe is None:
            return None, "找不到 rstype-assist 命令"
        try:
            out = subprocess.run([str(exe), "translate-local", "status", "--json"],
                                 capture_output=True, text=True, timeout=10)
        except Exception as e:
            return None, str(e)
        if out.returncode != 0:
            return None, (out.stderr or out.stdout or "读取本地翻译状态失败").strip()[:200]
        try:
            lines = [l for l in out.stdout.splitlines() if l.strip()]
            data = json.loads(lines[-1])
            if isinstance(data, dict):
                return data, None
        except Exception as e:
            return None, f"本地翻译状态输出无法解析：{e}"
        return None, "本地翻译状态输出无法解析"

    def _update_translate_local_ui(self, tl, tl_err):
        if not hasattr(self, "lbl_translate_local_status"):
            return
        tl = tl or {}
        if tl_err and not tl:
            self.lbl_translate_local_status.setText(f"无法读取本地翻译状态：{tl_err}")
        elif tl.get("error"):
            self.lbl_translate_local_status.setText(f"本地翻译配置无效：{tl.get('error')}")
        elif tl.get("configured"):
            usable = bool(tl.get("usable"))
            if tl.get("runtime") and not tl.get("translator"):
                t_who = f"内置运行时 {tl.get('runtime_label', '')}"
            else:
                t_who = str(tl.get("translator") or "")
            self.lbl_translate_local_status.setText(
                f"已配置（0600）：本地翻译器 {t_who} · 模型目录 {tl.get('model_dir', '')}"
                f" · 超时 {tl.get('timeout_secs', 60)} 秒 · "
                + ("可用（本机离线翻译，不联网）" if usable else
                   "配置不可用，请检查本地翻译器是否可执行与模型目录是否非空"))
            if tl.get("runtime"):
                if not self.edit_translate_local_translator.hasFocus():
                    self.edit_translate_local_translator.clear()
            elif not self.edit_translate_local_translator.text().strip() and tl.get("translator"):
                self.edit_translate_local_translator.setText(str(tl.get("translator")))
            if not self.edit_translate_local_model_dir.text().strip() and tl.get("model_dir"):
                self.edit_translate_local_model_dir.setText(str(tl.get("model_dir")))
            if tl.get("timeout_secs") and not self.edit_translate_local_timeout.hasFocus():
                self.edit_translate_local_timeout.setText(str(tl.get("timeout_secs")))
        else:
            root = str(tl.get("models_root") or "")
            suffix = f"；模型可离线导入到 {root}（translate-local import-model <目录> --name <名字>）" if root else ""
            self.lbl_translate_local_status.setText(
                "尚未配置本地翻译器：填写可执行的本地翻译器绝对路径与模型目录后保存"
                "（协议：<模型目录> --target en|zh --tone natural|formal，原文经 stdin 传入，不进入命令行参数）。" + suffix)

    def _query_voice_models(self):
        exe = rstype_assist_bin()
        if exe is None:
            return None, "找不到 rstype-assist 命令"
        try:
            out = subprocess.run([str(exe), "voice", "models", "--json"], capture_output=True,
                                 text=True, timeout=10)
        except Exception as e:
            return None, str(e)
        if out.returncode != 0:
            return None, (out.stderr or out.stdout or "读取模型列表失败").strip()[:200]
        try:
            lines = [l for l in out.stdout.splitlines() if l.strip()]
            data = json.loads(lines[-1])
            if isinstance(data, dict) and isinstance(data.get("models"), list):
                return data, None
        except Exception as e:
            return None, f"模型列表输出无法解析：{e}"
        return None, "模型列表输出无法解析"

    @staticmethod
    def _fmt_voice_bytes(n):
        try:
            n = int(n)
        except (TypeError, ValueError):
            n = 0
        units = ["B", "KiB", "MiB", "GiB"]
        v = float(n)
        i = 0
        while v >= 1024.0 and i + 1 < len(units):
            v /= 1024.0
            i += 1
        return f"{n} B" if i == 0 else f"{v:.1f} {units[i]}"

    def _refresh_voice_models(self):
        if not hasattr(self, "voice_models_layout"):
            return
        while self.voice_models_layout.count():
            item = self.voice_models_layout.takeAt(0)
            w = item.widget()
            if w is not None:
                w.hide()
                w.setParent(None)
                w.deleteLater()
            elif item.layout() is not None:
                self._clear_layout(item.layout())
        data, err = self._query_voice_models()
        models = []
        if isinstance(data, dict) and isinstance(data.get("models"), list):
            models = [m for m in data["models"] if isinstance(m, dict) and m.get("name")]
        self._voice_models = models
        self._voice_model_delete_btns = {}
        self.lbl_voice_models_count.setText(f"共 {len(models)} 个" if models else "")
        if err and not models:
            hint = QtWidgets.QLabel(f"无法读取已导入模型：{err}")
            hint.setObjectName("hint")
            hint.setWordWrap(True)
            self.voice_models_layout.addWidget(hint)
        elif not models:
            empty = QtWidgets.QLabel(
                "尚未导入语音模型：在终端运行 rstype-assist voice import-model <模型目录> --name <名字> "
                "离线导入（复制到本机模型目录并生成 SHA256 校验清单）。")
            empty.setObjectName("emptyHint")
            empty.setAlignment(QtCore.Qt.AlignCenter)
            empty.setWordWrap(True)
            self.voice_models_layout.addWidget(empty)
        else:
            for m in models:
                self.voice_models_layout.addWidget(self._voice_model_row(m))
        self.voice_models_layout.addStretch(1)

    def _voice_model_row(self, m):
        name = str(m.get("name", ""))
        active = bool(m.get("active"))
        size = self._fmt_voice_bytes(m.get("size_bytes", 0))
        try:
            files = int(m.get("files", 0))
        except (TypeError, ValueError):
            files = 0
        state = "SHA256 清单正常" if m.get("manifest") else "缺少 SHA256 清单"
        meta_txt = (("使用中 · " if active else "") + f"{size} · {files} 个文件 · {state}")
        row = HoverRow()
        lay = QtWidgets.QHBoxLayout(row)
        lay.setContentsMargins(12, 7, 8, 7)
        lay.setSpacing(8)
        pill = QtWidgets.QLabel(name)
        pill.setObjectName("codePill")
        pill.setMaximumWidth(170)
        pill.setToolTip(str(m.get("path", name)))
        meta = ElidedLabel(meta_txt)
        meta.setObjectName("hint")
        acts = QtWidgets.QWidget(row)
        acts.setFixedWidth(28)
        act_lay = QtWidgets.QHBoxLayout(acts)
        act_lay.setContentsMargins(0, 0, 0, 0)
        act_lay.setSpacing(0)
        del_btn = RowIconButton(
            "trash", "删除语音模型",
            lambda _c=False, n=name: self._on_remove_voice_model(n), row, danger=True)
        if active:
            del_btn.setEnabled(False)
            del_btn.setToolTip("模型正在被语音配置使用：先在语音配置中切换模型目录或清除配置后再删除")
            row.add_hover_button(del_btn, always=True)
        else:
            row.add_hover_button(del_btn, always=False)
        act_lay.addWidget(del_btn, 0, QtCore.Qt.AlignCenter)
        lay.addWidget(pill, 0, QtCore.Qt.AlignVCenter)
        lay.addWidget(meta, 1, QtCore.Qt.AlignVCenter)
        lay.addWidget(acts, 0, QtCore.Qt.AlignVCenter)
        self._voice_model_delete_btns[name] = del_btn
        for w in [row] + row.findChildren(QtWidgets.QWidget):
            w.setContextMenuPolicy(QtCore.Qt.NoContextMenu)
        return row

    def _on_remove_voice_model(self, name):
        for m in getattr(self, "_voice_models", []):
            if m.get("name") == name and m.get("active"):
                self._toast(f"模型「{name}」正在使用中：请先在语音配置中切换模型目录或清除配置后再删除")
                return
        ok = ConfirmDialog.ask(
            self, "删除语音模型",
            f"将删除本机已导入模型「{name}」的整个模型目录与 SHA256 校验清单（不可恢复）。"
            "若语音配置正在引用该目录将拒绝删除。确定删除？",
            confirm_label="删除")
        if not ok:
            return
        ok2, out, err = self._run_assist_cmd(["voice", "remove-model", name])
        if not ok2:
            msg = (err or out or "删除失败").strip()
            self.lbl_assist_voice_status.setText(f"删除模型失败：{msg[:200]}")
            self._toast("删除语音模型失败")
            self._refresh_voice_models()
            return
        self._refresh_assist()
        self._toast(f"已删除语音模型「{name}」")

    def _query_translate_models(self):
        exe = rstype_assist_bin()
        if exe is None:
            return None, "找不到 rstype-assist 命令"
        try:
            out = subprocess.run([str(exe), "translate-local", "models", "--json"],
                                 capture_output=True, text=True, timeout=10)
        except Exception as e:
            return None, str(e)
        if out.returncode != 0:
            return None, (out.stderr or out.stdout or "读取翻译模型列表失败").strip()[:200]
        try:
            lines = [l for l in out.stdout.splitlines() if l.strip()]
            data = json.loads(lines[-1])
            if isinstance(data, dict) and isinstance(data.get("models"), list):
                return data, None
        except Exception as e:
            return None, f"翻译模型列表输出无法解析：{e}"
        return None, "翻译模型列表输出无法解析"

    def _refresh_translate_models(self):
        if not hasattr(self, "translate_models_layout"):
            return
        while self.translate_models_layout.count():
            item = self.translate_models_layout.takeAt(0)
            w = item.widget()
            if w is not None:
                w.hide()
                w.setParent(None)
                w.deleteLater()
            elif item.layout() is not None:
                self._clear_layout(item.layout())
        data, err = self._query_translate_models()
        models = []
        if isinstance(data, dict) and isinstance(data.get("models"), list):
            models = [m for m in data["models"] if isinstance(m, dict) and m.get("name")]
        self._translate_models = models
        self._translate_model_delete_btns = {}
        self.lbl_translate_models_count.setText(f"共 {len(models)} 个" if models else "")
        if err and not models:
            hint = QtWidgets.QLabel(f"无法读取已导入翻译模型：{err}")
            hint.setObjectName("hint")
            hint.setWordWrap(True)
            self.translate_models_layout.addWidget(hint)
        elif not models:
            empty = QtWidgets.QLabel(
                "尚未导入翻译模型：可在下方下载/离线导入到 models/translate，"
                "或运行 rstype-assist translate-local import-model <模型目录> --name <名字>。")
            empty.setObjectName("emptyHint")
            empty.setAlignment(QtCore.Qt.AlignCenter)
            empty.setWordWrap(True)
            self.translate_models_layout.addWidget(empty)
        else:
            for m in models:
                self.translate_models_layout.addWidget(self._translate_model_row(m))
        self.translate_models_layout.addStretch(1)

    def _translate_model_row(self, m):
        name = str(m.get("name", ""))
        active = bool(m.get("active"))
        size = self._fmt_voice_bytes(m.get("size_bytes", 0))
        try:
            files = int(m.get("files", 0))
        except (TypeError, ValueError):
            files = 0
        state = "SHA256 清单正常" if m.get("manifest") else "缺少 SHA256 清单"
        meta_txt = (("使用中 · " if active else "") + f"{size} · {files} 个文件 · {state}")
        row = HoverRow()
        lay = QtWidgets.QHBoxLayout(row)
        lay.setContentsMargins(12, 7, 8, 7)
        lay.setSpacing(8)
        pill = QtWidgets.QLabel(name)
        pill.setObjectName("codePill")
        pill.setMaximumWidth(170)
        pill.setToolTip(str(m.get("path", name)))
        meta = ElidedLabel(meta_txt)
        meta.setObjectName("hint")
        acts = QtWidgets.QWidget(row)
        acts.setFixedWidth(28)
        act_lay = QtWidgets.QHBoxLayout(acts)
        act_lay.setContentsMargins(0, 0, 0, 0)
        act_lay.setSpacing(0)
        del_btn = RowIconButton(
            "trash", "删除翻译模型",
            lambda _c=False, n=name: self._on_remove_translate_model(n), row, danger=True)
        if active:
            del_btn.setEnabled(False)
            del_btn.setToolTip("模型正在被本地翻译配置使用：先在本地翻译配置中切换模型目录或清除配置后再删除")
            row.add_hover_button(del_btn, always=True)
        else:
            row.add_hover_button(del_btn, always=False)
        act_lay.addWidget(del_btn, 0, QtCore.Qt.AlignCenter)
        lay.addWidget(pill, 0, QtCore.Qt.AlignVCenter)
        lay.addWidget(meta, 1, QtCore.Qt.AlignVCenter)
        lay.addWidget(acts, 0, QtCore.Qt.AlignVCenter)
        self._translate_model_delete_btns[name] = del_btn
        for w in [row] + row.findChildren(QtWidgets.QWidget):
            w.setContextMenuPolicy(QtCore.Qt.NoContextMenu)
        return row

    def _on_remove_translate_model(self, name):
        for m in getattr(self, "_translate_models", []):
            if m.get("name") == name and m.get("active"):
                self._toast(f"模型「{name}」正在使用中：请先在本地翻译配置中切换模型目录或清除配置后再删除")
                return
        ok = ConfirmDialog.ask(
            self, "删除翻译模型",
            f"将删除本机已导入翻译模型「{name}」的整个模型目录与 SHA256 校验清单（不可恢复）。"
            "若本地翻译配置正在引用该目录将拒绝删除。确定删除？",
            confirm_label="删除")
        if not ok:
            return
        ok2, out, err = self._run_assist_cmd(["translate-local", "remove-model", name])
        if not ok2:
            msg = (err or out or "删除失败").strip()
            self.lbl_translate_local_status.setText(f"删除翻译模型失败：{msg[:200]}")
            self._toast("删除翻译模型失败")
            self._refresh_translate_models()
            return
        self._refresh_assist()
        self._toast(f"已删除翻译模型「{name}」")

    def _query_voice_catalog(self):
        exe = rstype_assist_bin()
        if exe is None:
            return None, "找不到 rstype-assist 命令"
        try:
            out = subprocess.run([str(exe), "voice", "catalog", "--json"],
                                 capture_output=True, text=True, timeout=10)
        except Exception as e:
            return None, str(e)
        if out.returncode != 0:
            return None, (out.stderr or out.stdout or "读取语音模型清单失败").strip()[:200]
        try:
            lines = [l for l in out.stdout.splitlines() if l.strip()]
            data = json.loads(lines[-1])
            if isinstance(data, dict) and isinstance(data.get("entries"), list):
                return data, None
        except Exception as e:
            return None, f"语音模型清单输出无法解析：{e}"
        return None, "语音模型清单输出无法解析"

    def _refresh_voice_catalog(self):
        if not hasattr(self, "voice_catalog_layout"):
            return
        self._clear_catalog_layout(self.voice_catalog_layout)
        data, err = self._query_voice_catalog()
        entries = []
        if isinstance(data, dict) and isinstance(data.get("entries"), list):
            entries = [e for e in data["entries"] if isinstance(e, dict) and e.get("id")]
        self._voice_catalog = entries
        self.lbl_voice_catalog_count.setText(f"共 {len(entries)} 个" if entries else "")
        if err and not entries:
            hint = QtWidgets.QLabel(f"无法读取语音模型清单：{err}")
            hint.setObjectName("hint")
            hint.setWordWrap(True)
            self.voice_catalog_layout.addWidget(hint)
        elif not entries:
            empty = QtWidgets.QLabel(
                "暂无语音模型清单条目（可由发行版或用户在 model-catalog.json 提供；"
                "不内置第三方下载源）。")
            empty.setObjectName("emptyHint")
            empty.setAlignment(QtCore.Qt.AlignCenter)
            empty.setWordWrap(True)
            self.voice_catalog_layout.addWidget(empty)
        else:
            for e in entries:
                self.voice_catalog_layout.addWidget(self._catalog_row(e, "voice"))
        self.voice_catalog_layout.addStretch(1)

    def _query_translate_catalog(self):
        exe = rstype_assist_bin()
        if exe is None:
            return None, "找不到 rstype-assist 命令"
        try:
            out = subprocess.run([str(exe), "translate-local", "catalog", "--json"],
                                 capture_output=True, text=True, timeout=10)
        except Exception as e:
            return None, str(e)
        if out.returncode != 0:
            return None, (out.stderr or out.stdout or "读取翻译模型清单失败").strip()[:200]
        try:
            lines = [l for l in out.stdout.splitlines() if l.strip()]
            data = json.loads(lines[-1])
            if isinstance(data, dict) and isinstance(data.get("entries"), list):
                return data, None
        except Exception as e:
            return None, f"翻译模型清单输出无法解析：{e}"
        return None, "翻译模型清单输出无法解析"

    def _refresh_translate_catalog(self):
        if not hasattr(self, "translate_catalog_layout"):
            return
        self._clear_catalog_layout(self.translate_catalog_layout)
        data, err = self._query_translate_catalog()
        entries = []
        if isinstance(data, dict) and isinstance(data.get("entries"), list):
            entries = [e for e in data["entries"] if isinstance(e, dict) and e.get("id")]
        self._translate_catalog = entries
        self.lbl_translate_catalog_count.setText(f"共 {len(entries)} 个" if entries else "")
        if err and not entries:
            hint = QtWidgets.QLabel(f"无法读取翻译模型清单：{err}")
            hint.setObjectName("hint")
            hint.setWordWrap(True)
            self.translate_catalog_layout.addWidget(hint)
        elif not entries:
            empty = QtWidgets.QLabel(
                "暂无翻译模型清单条目（可由发行版或用户在 model-catalog.json 提供；"
                "不内置第三方下载源）。")
            empty.setObjectName("emptyHint")
            empty.setAlignment(QtCore.Qt.AlignCenter)
            empty.setWordWrap(True)
            self.translate_catalog_layout.addWidget(empty)
        else:
            for e in entries:
                self.translate_catalog_layout.addWidget(self._catalog_row(e, "translate"))
        self.translate_catalog_layout.addStretch(1)

    def _clear_catalog_layout(self, layout):
        while layout.count():
            item = layout.takeAt(0)
            w = item.widget()
            if w is not None:
                w.hide()
                w.setParent(None)
                w.deleteLater()
            elif item.layout() is not None:
                self._clear_layout(item.layout())

    def _catalog_row(self, e, module):
        entry_id = str(e.get("id", ""))
        name = str(e.get("name", entry_id))
        size = self._fmt_voice_bytes(e.get("size_bytes", 0))
        lic = str(e.get("license", ""))
        desc = str(e.get("description", ""))
        rt = bool(e.get("runtime"))
        meta_txt = f"{size} · 许可 {lic} · {'内置运行时' if rt else '需配置运行时'}"
        if desc:
            meta_txt += f" · {desc}"
        row = HoverRow()
        lay = QtWidgets.QHBoxLayout(row)
        lay.setContentsMargins(12, 7, 8, 7)
        lay.setSpacing(8)
        pill = QtWidgets.QLabel(entry_id)
        pill.setObjectName("codePill")
        pill.setMaximumWidth(150)
        pill.setToolTip(f"{entry_id} → {name}\n{e.get('url', '')}")
        meta = ElidedLabel(meta_txt)
        meta.setObjectName("hint")
        meta.setToolTip(meta_txt)
        if module == "voice":
            btn = make_button(
                "下载并安装", "ghost",
                lambda _c=False, i=entry_id: self._on_install_voice_catalog(i))
        else:
            btn = make_button(
                "下载并安装", "ghost",
                lambda _c=False, i=entry_id: self._on_install_translate_catalog(i))
        btn.setFocusPolicy(QtCore.Qt.NoFocus)
        acts = QtWidgets.QWidget(row)
        act_lay = QtWidgets.QHBoxLayout(acts)
        act_lay.setContentsMargins(0, 0, 0, 0)
        act_lay.setSpacing(0)
        act_lay.addWidget(btn, 0, QtCore.Qt.AlignCenter)
        lay.addWidget(pill, 0, QtCore.Qt.AlignVCenter)
        lay.addWidget(meta, 1, QtCore.Qt.AlignVCenter)
        lay.addWidget(acts, 0, QtCore.Qt.AlignVCenter)
        for w in [row] + row.findChildren(QtWidgets.QWidget):
            w.setContextMenuPolicy(QtCore.Qt.NoContextMenu)
        return row

    def _on_install_voice_catalog(self, entry_id):
        if getattr(self, "_model_task", None):
            return
        entry = next((e for e in getattr(self, "_voice_catalog", []) if e.get("id") == entry_id), None)
        if not entry:
            return
        has_rt = bool(entry.get("runtime"))
        args = ["voice", "install-catalog", entry_id]
        if has_rt:
            if not self._confirm_model_auto_enable("catalog"):
                return
            args.append("--consent")
        name = str(entry.get("name") or entry_id)
        self._start_model_task(
            "catalog", name, voice_models_dir() / name, args,
            "", "", "", "", runtime=has_rt)

    def _on_install_translate_catalog(self, entry_id):
        if getattr(self, "_translate_model_task", None):
            return
        entry = next((e for e in getattr(self, "_translate_catalog", []) if e.get("id") == entry_id), None)
        if not entry:
            return
        has_rt = bool(entry.get("runtime"))
        name = str(entry.get("name") or entry_id)
        self._start_translate_model_task(
            "catalog", name, translate_models_dir() / name,
            ["translate-local", "install-catalog", entry_id], runtime=has_rt)

    def _tr_model_progress_msg(self, text, toast=None):
        if hasattr(self, "lbl_translate_model_progress"):
            self.lbl_translate_model_progress.setText(str(text))
            self.lbl_translate_model_progress.show()
        if toast:
            self._toast(toast)

    @staticmethod
    def _valid_model_name(name):
        return (bool(name) and len(name) <= 64 and name not in (".", "..")
                and not any(c in name for c in ("/", "\\"))
                and not any(ord(c) < 32 for c in name))

    def _on_translate_download_model(self):
        if getattr(self, "_translate_model_task", None):
            return
        url = self.edit_tr_model_url.text().strip()
        sha = self.edit_tr_model_sha.text().strip().lower()
        name = self.edit_tr_model_name.text().strip()
        if not (url.startswith("http://") or url.startswith("https://")) or \
                any(c.isspace() or ord(c) < 32 for c in url):
            self._tr_model_progress_msg("下载地址需为 http:// 或 https:// 开头且不含空白。", "请填写有效的下载地址")
            return
        if len(sha) != 64 or any(c not in "0123456789abcdef" for c in sha):
            self._tr_model_progress_msg("SHA256 需为 64 位十六进制校验值（必填，用于校验下载完整性）。", "请填写有效的 SHA256")
            return
        if not self._valid_model_name(name):
            self._tr_model_progress_msg("模型名长度应为 1–64 个字符，且不能包含路径分隔符或控制字符。", "请填写有效的模型名")
            return
        dest = translate_models_dir() / name
        if dest.exists():
            self._tr_model_progress_msg(f"模型「{name}」已存在：如需替换请先在下方列表删除旧模型。", "同名模型已存在")
            return
        self._start_translate_model_task(
            "download", name, dest,
            ["translate-local", "download-model", url, "--name", name, "--sha256", sha])

    def _on_translate_import_model_dir(self):
        if getattr(self, "_translate_model_task", None):
            return
        src, _ = FilePickerDialog.get_existing_directory(self, "选择离线翻译模型目录", str(Path.home()))
        if not src:
            return
        src_path = Path(src)
        if not src_path.is_dir():
            self._tr_model_progress_msg(f"所选路径不是目录：{src_path}", "请选择模型目录")
            return
        name = src_path.name.strip()
        if not self._valid_model_name(name):
            self._tr_model_progress_msg("无法从目录名推断模型名（应为 1–64 个合法字符）。", "目录名不能作为模型名")
            return
        dest = translate_models_dir() / name
        if dest.exists():
            self._tr_model_progress_msg(f"模型「{name}」已存在：如需替换请先在下方列表删除旧模型。", "同名模型已存在")
            return
        self._start_translate_model_task(
            "import", name, dest, ["translate-local", "import-model", str(src_path)])

    def _start_translate_model_task(self, kind, name, model_path, args, runtime=False):
        exe = rstype_assist_bin()
        if exe is None:
            self._tr_model_progress_msg("找不到 rstype-assist 命令，无法下载/导入翻译模型。", "找不到 rstype-assist")
            return
        task = {
            "kind": kind, "name": name, "path": str(model_path), "runtime": bool(runtime),
            "cmd": [str(exe)] + list(args),
            "proc": None, "cancel": False, "done": False, "code": None, "text": "", "error": "",
        }
        self._translate_model_task = task
        self.btn_translate_model_download.setEnabled(False)
        self.btn_translate_model_import.setEnabled(False)
        self.btn_translate_model_cancel.setEnabled(True)
        self.btn_translate_model_cancel.show()
        self.lbl_translate_model_progress.setText(
            "正在下载翻译模型归档（支持断点续传与 SHA256 校验）…" if kind == "download"
            else ("正在下载并安装翻译清单模型（支持断点续传与 SHA256 校验）…" if kind == "catalog"
                  else "正在导入翻译模型目录（生成并校验 SHA256 清单）…"))
        self.lbl_translate_model_progress.show()
        threading.Thread(target=_model_proc_worker, args=(task,), daemon=True).start()
        self._translate_model_task_timer.start()

    def _set_translate_model_busy(self, busy):
        if hasattr(self, "btn_translate_model_download"):
            self.btn_translate_model_download.setEnabled(not busy)
            self.btn_translate_model_import.setEnabled(not busy)
            self.btn_translate_model_cancel.setEnabled(busy)
            self.btn_translate_model_cancel.setVisible(busy)

    def _on_cancel_translate_model_task(self):
        task = getattr(self, "_translate_model_task", None)
        if not task or task.get("cancel"):
            return
        task["cancel"] = True
        self.btn_translate_model_cancel.setEnabled(False)
        self.lbl_translate_model_progress.setText("正在取消…（下载会保留未完成文件以便续传）")
        _kill_model_proc(task.get("proc"))

    def _on_translate_model_task_tick(self):
        task = getattr(self, "_translate_model_task", None)
        if task is None:
            if hasattr(self, "_translate_model_task_timer"):
                self._translate_model_task_timer.stop()
            return
        text = str(task.get("text") or "")
        if text and not task.get("cancel"):
            last = self._model_last_line(text)
            if last:
                prefix = "下载中… " if task.get("kind") == "download" else (
                    "安装中… " if task.get("kind") == "catalog" else "导入中… ")
                self.lbl_translate_model_progress.setText((prefix + last)[:260])
        if not task.get("done"):
            return
        self._translate_model_task_timer.stop()
        self._translate_model_task = None
        self._set_translate_model_busy(False)
        kind = task.get("kind")
        what = "下载" if kind == "download" else ("安装" if kind == "catalog" else "导入")
        if task.get("cancel"):
            if kind in ("download", "catalog"):
                self.lbl_translate_model_progress.setText("已取消下载（未完成文件已保留，可重新下载续传）")
                self._toast("已取消下载翻译模型")
            else:
                self.lbl_translate_model_progress.setText("已取消导入翻译模型")
                self._toast("已取消导入翻译模型")
            if kind == "catalog":
                self._refresh_translate_catalog()
            else:
                self._refresh_translate_models()
            return
        if task.get("error") or task.get("code") != 0:
            info = self._model_last_line(text)
            if not info:
                info = str(task.get("error") or f"退出码 {task.get('code')}")
            self.lbl_translate_model_progress.setText(f"{what}失败：{info[:220]}")
            self._refresh_translate_models()
            self._refresh_translate_catalog()
            self._toast(f"翻译模型{what}失败")
            return
        self._finish_translate_model_task(task)

    def _finish_translate_model_task(self, task):
        name = str(task.get("name") or "")
        model_path = Path(str(task.get("path") or ""))
        if task.get("kind") == "catalog":
            self._refresh_assist()
            if task.get("runtime"):
                self._tr_model_progress_msg(
                    f"已下载并安装翻译模型「{name}」并自动配置内置翻译运行时（已切换本地翻译后端；勾选启用翻译后生效）",
                    f"已安装翻译模型「{name}」")
            else:
                self.edit_translate_local_model_dir.setText(str(model_path))
                self._tr_model_progress_msg(
                    f"已下载翻译模型「{name}」到 {model_path}（该清单条目未提供内置运行时，请配置本地翻译器并保存）",
                    f"已下载翻译模型「{name}」")
            return
        if not model_path.is_dir():
            self._tr_model_progress_msg(f"模型已处理但未找到模型目录：{model_path}", "翻译模型目录缺失")
            self._refresh_assist()
            return
        self.edit_translate_local_model_dir.setText(str(model_path))
        self._refresh_assist()
        self._tr_model_progress_msg(
            f"已导入翻译模型「{name}」（模型目录已填入：{model_path}），点击「保存本地翻译配置」后生效。",
            f"已导入翻译模型「{name}」")

    @staticmethod
    def _model_last_line(text):
        for part in reversed(re.split(r"[\r\n]+", str(text or ""))):
            part = part.strip()
            if part:
                return part[:240]
        return ""

    def _model_progress_msg(self, text, toast=None):
        if hasattr(self, "lbl_voice_model_progress"):
            self.lbl_voice_model_progress.setText(str(text))
            self.lbl_voice_model_progress.show()
        if toast:
            self._toast(toast)

    def _validate_model_voice_form(self):
        rec = self.edit_voice_recognizer.text().strip()
        if not rec or not os.path.isabs(rec) or not Path(rec).is_file() or not os.access(rec, os.X_OK):
            self._model_progress_msg(
                "请先在上方填写可执行的本地识别器绝对路径（下载/导入后将自动配置并启用语音）。",
                "请先填写本地识别器路径")
            return None
        timeout_text = self.edit_voice_timeout.text().strip() or "60"
        try:
            timeout = int(timeout_text)
            if not (5 <= timeout <= 300):
                raise ValueError
        except Exception:
            self._model_progress_msg("超时应为 5–300 的整数秒。", "超时配置无效")
            return None
        custom = self.edit_voice_key.text().strip() if hasattr(self, "edit_voice_key") else ""
        key = custom if custom else str(getattr(self, "_voice_key_value", "alt") or "alt")
        copy = "on" if (hasattr(self, "chk_voice_copy_result")
                        and self.chk_voice_copy_result.isChecked()) else "off"
        return rec, timeout, key, copy

    def _confirm_model_auto_enable(self, kind):
        cfg = load_settings()
        if str(cfg.get("AssistVoiceConsent", "False")).strip() == "True":
            return True
        if kind == "catalog":
            what = "下载清单模型归档并校验 SHA256"
            verb = "下载并安装"
            title = "下载并启用语音"
        elif kind == "download":
            what = "下载模型归档并校验 SHA256"
            verb = "下载并启用"
            title = "下载并启用语音"
        else:
            what = "离线导入所选模型目录并校验 SHA256"
            verb = "导入并启用"
            title = "导入并启用语音"
        return ConfirmDialog.ask(
            self, title,
            f"将{what}；完成后会自动保存模型目录并启用语音转文字（记录同意；本地离线识别，录音不上传；"
            "首次录音时仍会请求系统麦克风权限）。\n\n"
            f"确定{verb}？",
            confirm_label=verb)

    def _on_download_model(self):
        if getattr(self, "_model_task", None):
            return
        form = self._validate_model_voice_form()
        if form is None:
            return
        url = self.edit_model_url.text().strip()
        sha = self.edit_model_sha.text().strip().lower()
        name = self.edit_model_name.text().strip()
        if not (url.startswith("http://") or url.startswith("https://")) or \
                any(c.isspace() or ord(c) < 32 for c in url):
            self._model_progress_msg("下载地址需为 http:// 或 https:// 开头且不含空白。", "请填写有效的下载地址")
            return
        if len(sha) != 64 or any(c not in "0123456789abcdef" for c in sha):
            self._model_progress_msg("SHA256 需为 64 位十六进制校验值（必填，用于校验下载完整性）。", "请填写有效的 SHA256")
            return
        if (not name or len(name) > 64 or name in (".", "..")
                or any(c in name for c in ("/", "\\")) or any(ord(c) < 32 for c in name)):
            self._model_progress_msg("模型名长度应为 1–64 个字符，且不能包含路径分隔符或控制字符。", "请填写有效的模型名")
            return
        dest = voice_models_dir() / name
        if dest.exists():
            self._model_progress_msg(f"模型「{name}」已存在：如需替换请先在下方列表删除旧模型。", "同名模型已存在")
            return
        if not self._confirm_model_auto_enable("download"):
            return
        rec, timeout, key, copy = form
        self._start_model_task(
            "download", name, dest,
            ["voice", "download-model", url, "--name", name, "--sha256", sha],
            rec, timeout, key, copy)

    def _on_import_model_dir(self):
        if getattr(self, "_model_task", None):
            return
        form = self._validate_model_voice_form()
        if form is None:
            return
        src, _ = FilePickerDialog.get_existing_directory(self, "选择离线模型目录", str(Path.home()))
        if not src:
            return
        src_path = Path(src)
        if not src_path.is_dir():
            self._model_progress_msg(f"所选路径不是目录：{src_path}", "请选择模型目录")
            return
        name = src_path.name.strip()
        if (not name or len(name) > 64 or name in (".", "..")
                or any(c in name for c in ("/", "\\")) or any(ord(c) < 32 for c in name)):
            self._model_progress_msg("无法从目录名推断模型名（应为 1–64 个合法字符）。", "目录名不能作为模型名")
            return
        dest = voice_models_dir() / name
        if dest.exists():
            self._model_progress_msg(f"模型「{name}」已存在：如需替换请先在下方列表删除旧模型。", "同名模型已存在")
            return
        if not self._confirm_model_auto_enable("import"):
            return
        rec, timeout, key, copy = form
        self._start_model_task(
            "import", name, dest, ["voice", "import-model", str(src_path)],
            rec, timeout, key, copy)

    def _start_model_task(self, kind, name, model_path, args, rec, timeout, key, copy, runtime=False):
        exe = rstype_assist_bin()
        if exe is None:
            self._model_progress_msg("找不到 rstype-assist 命令，无法下载/导入模型。", "找不到 rstype-assist")
            return
        task = {
            "kind": kind, "name": name, "path": str(model_path), "runtime": bool(runtime),
            "cmd": [str(exe)] + list(args),
            "recognizer": rec, "timeout": timeout, "key": key, "copy": copy,
            "proc": None, "cancel": False, "done": False, "code": None, "text": "", "error": "",
        }
        self._model_task = task
        self.btn_model_download.setEnabled(False)
        self.btn_model_import.setEnabled(False)
        self.btn_voice_model_cancel.setEnabled(True)
        self.btn_voice_model_cancel.show()
        self.lbl_voice_model_progress.setText(
            "正在下载模型归档（支持断点续传与 SHA256 校验）…" if kind == "download"
            else ("正在下载并安装清单模型（支持断点续传与 SHA256 校验）…" if kind == "catalog"
                  else "正在导入模型目录（生成并校验 SHA256 清单）…"))
        self.lbl_voice_model_progress.show()
        threading.Thread(target=_model_proc_worker, args=(task,), daemon=True).start()
        self._model_task_timer.start()

    def _set_model_task_busy(self, busy):
        if hasattr(self, "btn_model_download"):
            self.btn_model_download.setEnabled(not busy)
            self.btn_model_import.setEnabled(not busy)
            self.btn_voice_model_cancel.setEnabled(busy)
            self.btn_voice_model_cancel.setVisible(busy)

    def _on_cancel_model_task(self):
        task = getattr(self, "_model_task", None)
        if not task or task.get("cancel"):
            return
        task["cancel"] = True
        self.btn_voice_model_cancel.setEnabled(False)
        self.lbl_voice_model_progress.setText("正在取消…（下载会保留未完成文件以便续传）")
        _kill_model_proc(task.get("proc"))

    def _on_model_task_tick(self):
        task = getattr(self, "_model_task", None)
        if task is None:
            if hasattr(self, "_model_task_timer"):
                self._model_task_timer.stop()
            return
        text = str(task.get("text") or "")
        if text and not task.get("cancel"):
            last = self._model_last_line(text)
            if last:
                prefix = "下载中… " if task.get("kind") == "download" else (
                    "安装中… " if task.get("kind") == "catalog" else "导入中… ")
                self.lbl_voice_model_progress.setText((prefix + last)[:260])
        if not task.get("done"):
            return
        self._model_task_timer.stop()
        self._model_task = None
        self._set_model_task_busy(False)
        kind = task.get("kind")
        what = "下载" if kind == "download" else ("安装" if kind == "catalog" else "导入")
        if task.get("cancel"):
            if kind in ("download", "catalog"):
                self.lbl_voice_model_progress.setText("已取消下载（未完成文件已保留，可重新下载续传）")
                self._toast("已取消下载")
            else:
                self.lbl_voice_model_progress.setText("已取消导入模型")
                self._toast("已取消导入")
            if kind == "catalog":
                self._refresh_voice_catalog()
            else:
                self._refresh_voice_models()
            return
        if task.get("error") or task.get("code") != 0:
            info = self._model_last_line(text)
            if not info:
                info = str(task.get("error") or f"退出码 {task.get('code')}")
            self.lbl_voice_model_progress.setText(f"{what}失败：{info[:220]}")
            self._refresh_voice_models()
            self._refresh_voice_catalog()
            self._toast(f"模型{what}失败")
            return
        self._finish_model_task(task)

    def _finish_model_task(self, task):
        name = str(task.get("name") or "")
        model_path = Path(str(task.get("path") or ""))
        if task.get("kind") == "catalog":
            self._refresh_assist()
            if task.get("runtime"):
                self._model_progress_msg(
                    f"已下载并安装语音模型「{name}」并自动配置启用（内置运行时）",
                    f"已安装语音模型「{name}」")
            else:
                self._model_progress_msg(
                    f"已下载语音模型「{name}」到 {model_path}（该清单条目未提供内置运行时，请配置识别器后使用）",
                    f"已下载语音模型「{name}」")
            return
        if not model_path.is_dir():
            self._model_progress_msg(f"模型已处理但未找到模型目录：{model_path}", "模型目录缺失")
            self._refresh_assist()
            return
        rec = str(task.get("recognizer") or "")
        timeout = str(task.get("timeout") or 60)
        key = str(task.get("key") or "alt")
        copy = str(task.get("copy") or "off")
        self.edit_voice_model_dir.setText(str(model_path))
        self.edit_voice_recognizer.setText(rec)
        self.edit_voice_timeout.setText(timeout)
        self._set_voice_key_ui(key)
        if hasattr(self, "edit_voice_key"):
            if key in self.VOICE_KEY_LABELS:
                self.edit_voice_key.clear()
            else:
                self.edit_voice_key.setText(key)
        if hasattr(self, "chk_voice_copy_result"):
            self.chk_voice_copy_result.setChecked(copy == "on")
        ok, out, err = self._run_assist_cmd([
            "voice", "configure", "--recognizer", rec, "--model-dir", str(model_path),
            "--timeout", timeout, "--key", key, "--copy-result", copy,
        ])
        if not ok:
            msg = (err or out or "配置失败").strip()
            self._model_progress_msg(
                f"模型已导入，但保存语音配置失败：{msg[:200]}",
                "语音配置保存失败，请检查识别器路径后重试")
            self._refresh_assist()
            return
        ok, out, err = self._run_assist_cmd(["enable", "voice", "--consent"])
        if not ok:
            msg = (err or out or "启用失败").strip()
            self._model_progress_msg(
                f"模型已导入并配置，但启用语音失败：{msg[:200]}", "启用语音失败")
            self._refresh_assist()
            return
        self._refresh_assist()
        vs = getattr(self, "_assist_voice_status", {}) or {}
        key_now = str(vs.get("key") or key)
        self._set_voice_key_ui(key_now)
        if hasattr(self, "edit_voice_key"):
            self.edit_voice_key.setText("" if key_now in self.VOICE_KEY_LABELS else key_now)
            self._voice_key_loaded = key_now
        self._model_progress_msg(
            f"已导入并启用语音「{name}」（模型目录：{model_path}）",
            f"已导入并启用语音「{name}」")

    VOICE_KEY_LABELS = {
        "alt": "Alt（左 / 右均可）",
        "left": "左 Alt",
        "right": "右 Alt",
        "off": "关闭（仅命令行）",
    }

    def _set_voice_key_ui(self, key):
        key = str(key or "alt")
        if key in self.VOICE_KEY_LABELS:
            self._voice_key_value = key
            if hasattr(self, "btn_voice_key"):
                self.btn_voice_key.setText(f"语音键：{self.VOICE_KEY_LABELS[key]}（点击切换）")
        elif hasattr(self, "btn_voice_key"):
            self.btn_voice_key.setText(f"语音键：{key}（自定义，点击切回预设）")

    def _cycle_voice_key(self):
        keys = ["alt", "left", "right", "off"]
        if hasattr(self, "edit_voice_key") and self.edit_voice_key.text().strip():
            self.edit_voice_key.clear()
            self._set_voice_key_ui("alt")
            return
        cur = getattr(self, "_voice_key_value", "alt")
        idx = keys.index(cur) if cur in keys else 0
        self._set_voice_key_ui(keys[(idx + 1) % len(keys)])

    def _on_save_voice_config(self):
        rec = self.edit_voice_recognizer.text().strip()
        mdir = self.edit_voice_model_dir.text().strip()
        timeout_text = self.edit_voice_timeout.text().strip() or "60"
        has_runtime = bool((getattr(self, "_assist_voice_status", None) or {}).get("runtime"))
        if not mdir or (not rec and not has_runtime):
            self.lbl_assist_voice_status.setText("请填写识别器路径与模型目录（均需绝对路径）。")
            return
        try:
            timeout = int(timeout_text)
        except ValueError:
            self.lbl_assist_voice_status.setText("超时应为 5–300 的整数秒。")
            return
        custom_key = self.edit_voice_key.text().strip() if hasattr(self, "edit_voice_key") else ""
        vkey = custom_key if custom_key else (self._voice_key_value if hasattr(self, "_voice_key_value") else "alt")
        copytxt = "on" if (hasattr(self, "chk_voice_copy_result")
                           and self.chk_voice_copy_result.isChecked()) else "off"
        args = ["voice", "configure"]
        if rec:
            args += ["--recognizer", rec]
        args += ["--model-dir", mdir, "--timeout", str(timeout),
                 "--key", str(vkey or "alt"), "--copy-result", copytxt]
        ok, out, err = self._run_assist_cmd(args)
        if not ok:
            msg = (err or out or "保存失败").strip()
            self.lbl_assist_voice_status.setText(f"保存语音配置失败：{msg[:200]}")
            self._toast("语音配置保存失败")
            return
        if hasattr(self, "edit_voice_key"):
            self.edit_voice_key.clear()
        self._refresh_assist()
        self._toast("已保存语音识别器配置（0600）")

    def _read_existing_byok_key(self):
        path = assist_byok_path()
        try:
            if os.stat(path).st_mode & 0o077:
                return ""
            for line in path.read_text(encoding="utf-8").splitlines():
                if line.startswith("ApiKey="):
                    return line.split("=", 1)[1].strip()
        except OSError:
            return ""
        return ""

    def _refresh_assist(self):
        if not hasattr(self, "chk_assist_translate"):
            return
        self.cfg = load_settings()
        self._sync_translate_options_ui()
        data, err = self._query_assist_status()
        self._assist_status = data or {}
        byok = self._assist_status.get("byok")
        if not isinstance(byok, dict):
            byok = {}
        byok_ok = bool(byok.get("configured"))
        mods = {}
        for m in self._assist_status.get("modules") or []:
            if isinstance(m, dict) and m.get("id"):
                mods[m["id"]] = m
        vdata, verr = self._query_voice_status()
        self._assist_voice_status = vdata or {}
        tldata, tlerr = self._query_translate_local_status()
        self._assist_translate_local_status = tldata or {}
        self._update_translate_local_ui(tldata, tlerr)
        if not hasattr(self, "chk_assist_voice"):
            pass
        if err and not data:
            self.lbl_byok_status.setText(f"无法读取智能助手状态：{err}")
        elif byok.get("error"):
            self.lbl_byok_status.setText(f"BYOK 配置无效：{byok.get('error')}")
        elif byok_ok:
            self.lbl_byok_status.setText(
                f"已保存（0600）：{byok.get('base_url', '')} · 模型 {byok.get('model', '')}"
                f" · 密钥 {byok.get('key_hint', '')} · 超时 {byok.get('timeout_secs', 30)} 秒")
            if not self.edit_byok_url.text().strip() and byok.get("base_url"):
                self.edit_byok_url.setText(str(byok.get("base_url")))
            if not self.edit_byok_model.text().strip() and byok.get("model"):
                self.edit_byok_model.setText(str(byok.get("model")))
            if byok.get("timeout_secs") and not self.edit_byok_timeout.hasFocus():
                self.edit_byok_timeout.setText(str(byok.get("timeout_secs")))
        else:
            self.lbl_byok_status.setText(
                "尚未配置 BYOK：填写端点（OpenAI 兼容）、模型与密钥后点击保存；"
                "密钥仅保存在本机 0600 文件，不写入日志。")
        # 语音模块状态与配置回填
        vs = self._assist_voice_status
        v_enabled = str(self.cfg.get("AssistVoiceEnabled", "False")).strip() == "True"
        v_mod = mods.get("voice", {})
        v_conf = bool(vs.get("configured"))
        self.chk_assist_voice.blockSignals(True)
        self.chk_assist_voice.setChecked(v_enabled)
        self.chk_assist_voice.blockSignals(False)
        if verr and not vs:
            self.lbl_assist_voice_status.setText(f"无法读取语音状态：{verr}")
        elif vs.get("error"):
            self.lbl_assist_voice_status.setText(f"语音配置无效：{vs.get('error')}")
        elif v_conf:
            key_now = str(vs.get("key") or "alt")
            v_who = str(vs.get("recognizer") or "")
            if not v_who and vs.get("runtime"):
                v_who = f"内置运行时 {vs.get('runtime_label', '')}"
            self.lbl_assist_voice_status.setText(
                f"已配置（0600）：识别器 {v_who} · 模型 {vs.get('model_dir', '')}"
                f" · 超时 {vs.get('timeout_secs', 60)} 秒 · 语音键 {vs.get('key_label', '')}"
                f" · 上屏同时复制 {'开' if vs.get('copy_result') else '关'} · "
                + ("已启用（本地离线识别）" if v_enabled and v_mod.get("available") else
                   ("已启用但配置不可用，请检查识别器/模型" if v_enabled else "未启用 · 勾选开启需确认同意")))
            if hasattr(self, "chk_voice_copy_result"):
                self.chk_voice_copy_result.blockSignals(True)
                self.chk_voice_copy_result.setChecked(bool(vs.get("copy_result")))
                self.chk_voice_copy_result.blockSignals(False)
            if not self.edit_voice_recognizer.text().strip() and vs.get("recognizer"):
                self.edit_voice_recognizer.setText(str(vs.get("recognizer")))
            if not self.edit_voice_model_dir.text().strip() and vs.get("model_dir"):
                self.edit_voice_model_dir.setText(str(vs.get("model_dir")))
            if vs.get("timeout_secs") and not self.edit_voice_timeout.hasFocus():
                self.edit_voice_timeout.setText(str(vs.get("timeout_secs")))
            if hasattr(self, "btn_voice_key"):
                self._set_voice_key_ui(key_now)
            if hasattr(self, "edit_voice_key") and not self.edit_voice_key.hasFocus():
                prev_key = getattr(self, "_voice_key_loaded", "")
                cur_key = self.edit_voice_key.text().strip()
                if key_now in self.VOICE_KEY_LABELS:
                    if cur_key == prev_key:
                        self.edit_voice_key.clear()
                elif not cur_key or cur_key == prev_key:
                    self.edit_voice_key.setText(key_now)
            self._voice_key_loaded = key_now
        else:
            self.lbl_assist_voice_status.setText(
                "尚未配置本地语音识别器与模型：填写识别器路径与模型目录后保存；"
                "模型可先用 rstype-assist voice import-model <目录> --name <名字> 离线导入。")
        for mod, chk, lbl in [
            ("translate", self.chk_assist_translate, self.lbl_assist_translate_status),
            ("polish", self.chk_assist_polish, self.lbl_assist_polish_status),
        ]:
            m = mods.get(mod, {})
            enabled_key = "AssistTranslateEnabled" if mod == "translate" else "AssistPolishEnabled"
            consent_key = "AssistTranslateConsent" if mod == "translate" else "AssistPolishConsent"
            enabled = bool(m.get("enabled")) or str(self.cfg.get(enabled_key, "False")).strip() == "True"
            consented = bool(m.get("consented")) or str(self.cfg.get(consent_key, "False")).strip() == "True"
            available = bool(m.get("available"))
            chk.blockSignals(True)
            chk.setChecked(enabled)
            chk.blockSignals(False)
            if err and not data:
                text = "无法读取状态：请确认已安装 rstype-assist"
            elif enabled and available:
                if mod == "polish":
                    text = "已启用 · 每次语音转文字识别完成后自动整理（去口水话/补标点）"
                else:
                    text = "已启用 · 在输入框/候选条内进入「译」模式并停顿时才发送"
            elif enabled and not byok_ok:
                text = "已启用但缺少有效 BYOK 配置：请在上方保存端点/模型/密钥后使用"
            elif enabled and not consented:
                text = "已启用但未记录同意：请关闭后重新开启并确认"
            elif enabled:
                text = "已启用 · 等待可用"
            elif not byok_ok:
                text = "未启用 · 请先在上方保存 BYOK 配置，再勾选开启并确认同意"
            else:
                text = "未启用 · 已保存 BYOK；勾选开启时需确认同意"
            lbl.setText(text)
            lbl.setToolTip(str(m.get("detail", "")))
        if hasattr(self, "voice_models_layout"):
            self._refresh_voice_models()
        if hasattr(self, "translate_models_layout"):
            self._refresh_translate_models()
        if hasattr(self, "voice_catalog_layout"):
            self._refresh_voice_catalog()
        if hasattr(self, "translate_catalog_layout"):
            self._refresh_translate_catalog()

    def _revert_assist_check(self, chk):
        chk.blockSignals(True)
        chk.setChecked(False)
        chk.blockSignals(False)

    def _on_toggle_assist_module(self, mod, state):
        mapping = {
            "voice": ("语音转文字", "AssistVoiceEnabled", "AssistVoiceConsent", self.chk_assist_voice),
            "translate": ("翻译", "AssistTranslateEnabled", "AssistTranslateConsent", self.chk_assist_translate),
            "polish": ("AI 润色（语音整理）", "AssistPolishEnabled", "AssistPolishConsent", self.chk_assist_polish),
        }
        name, enabled_key, consent_key, chk = mapping[mod]
        want = state == QtCore.Qt.Checked
        if want:
            if mod == "voice":
                vs = getattr(self, "_assist_voice_status", {}) or {}
                if not vs.get("configured"):
                    self._revert_assist_check(chk)
                    self._refresh_assist()
                    self._toast("请先配置本地语音识别器与模型（或先用 voice import-model 离线导入模型）")
                    return
                ok = ConfirmDialog.ask(
                    self, "启用语音转文字",
                    "启用后，使用语音输入时会访问麦克风，并在本机离线识别（录音只写入临时文件、识别后删除，不上传）。"
                    "若同时开启 AI 润色，每次识别完成后会自动把转写文本发送到你配置的 BYOK 接口整理。\n\n确定记录同意并启用？",
                    confirm_label="同意并启用")
                if not ok:
                    self._revert_assist_check(chk)
                    return
                write_ini_keys(rstype_conf_path(), {enabled_key: "True", consent_key: "True"})
                self._refresh_assist()
                self._toast(f"已启用{name}")
                return
            byok = (getattr(self, "_assist_status", {}) or {}).get("byok")
            if not isinstance(byok, dict) or not byok.get("configured"):
                self._revert_assist_check(chk)
                self._refresh_assist()
                self._toast("请先在上方保存 BYOK 配置（端点/模型/密钥）")
                return
            if mod == "polish":
                when_txt = "启用后，每次语音转文字识别完成都会自动把本次转写文本发送到你配置的 BYOK 接口整理（去口水话/补标点/分段）"
            else:
                when_txt = "启用后，在输入框/候选条内进入「译」模式并停顿翻译时，会把当前输入文本发送到你配置的 BYOK 接口"
            ok = ConfirmDialog.ask(
                self, f"启用{name}",
                f"{when_txt}（{byok.get('base_url', '')} / 模型 {byok.get('model', '')}）。"
                "仅由本机发起请求，不记录正文或历史；"
                "不做 AI 问答或聊天。\n\n确定记录同意并启用？",
                confirm_label="同意并启用")
            if not ok:
                self._revert_assist_check(chk)
                return
            write_ini_keys(rstype_conf_path(), {enabled_key: "True", consent_key: "True"})
        else:
            write_ini_keys(rstype_conf_path(), {enabled_key: "False"})
        self._refresh_assist()
        self._toast(f"已启用{name}" if want else f"已关闭{name}（保留同意记录）")

    def _on_save_byok(self):
        url = self.edit_byok_url.text().strip()
        model = self.edit_byok_model.text().strip()
        key = self.edit_byok_key.text().strip()
        timeout_text = self.edit_byok_timeout.text().strip() or "30"
        if not url or not model:
            self.lbl_byok_status.setText("请填写 BYOK 端点与模型名。")
            return
        if not key:
            key = self._read_existing_byok_key()
        if not key:
            self.lbl_byok_status.setText("请填写 BYOK 密钥（不显示、不写入日志）。")
            return
        try:
            timeout = int(timeout_text)
        except ValueError:
            self.lbl_byok_status.setText("超时应为 5–120 的整数秒。")
            return
        ok, out, err = self._run_assist_cmd(
            ["byok", "set", "--base-url", url, "--model", model,
             "--api-key-stdin", "--timeout", str(timeout)],
            stdin_text=key + "\n")
        if not ok:
            msg = err or out or "保存失败"
            if key:
                msg = msg.replace(key, "***")
            self.lbl_byok_status.setText(f"保存 BYOK 失败：{msg[:200]}")
            self._toast("BYOK 保存失败")
            return
        self.edit_byok_key.clear()
        self._refresh_assist()
        self._toast("已保存 BYOK 配置（0600）")

    def _on_clear_byok(self):
        ok = ConfirmDialog.ask(
            self, "清除 BYOK 配置",
            f"将删除本机 {assist_byok_path()}；已开启的翻译 / AI 润色（语音整理）会因缺少配置而不可用，"
            "需要重新填写后才能使用。确定清除？",
            confirm_label="清除")
        if not ok:
            return
        ok2, out, err = self._run_assist_cmd(["byok", "clear"])
        if not ok2:
            self.lbl_byok_status.setText(f"清除 BYOK 失败：{(err or out or '未知错误')[:200]}")
            return
        self.edit_byok_url.clear()
        self.edit_byok_model.clear()
        self.edit_byok_key.clear()
        self.edit_byok_timeout.setText("30")
        self._refresh_assist()
        self._toast("已清除 BYOK 配置")

    def _refresh_advanced(self):
        self.cfg = load_settings()
        if hasattr(self, "chk_developer_mode"):
            self.chk_developer_mode.blockSignals(True)
            self.chk_developer_mode.setChecked(str(self.cfg.get("DeveloperMode", "False")).strip() == "True")
            self.chk_developer_mode.blockSignals(False)
        self._refresh_devlog()
        if hasattr(self, "chk_check_update"):
            self.chk_check_update.blockSignals(True)
            self.chk_check_update.setChecked(self.cfg.get("CheckUpdate", "True") != "False")
            self.chk_check_update.blockSignals(False)
        if hasattr(self, "lbl_update_status"):
            self._show_update_state(load_valid_update_state())

    def _rstype_config_bin(self):
        env_bin = os.environ.get("RSTYPE_CONFIG_BIN", "").strip()
        if env_bin and Path(env_bin).exists():
            return Path(env_bin)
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
        path, _ = FilePickerDialog.get_save_file_name(self, "导出 RsType 配置", default)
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
        path, _ = FilePickerDialog.get_open_file_name(self, "导入 RsType 配置", str(Path.home()))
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
            self.lbl_update_status.setText(f"当前版本 v{cur} · 暂无可用更新信息")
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
            return ("当前为开发版，暂未提供可下载的更新包；正式发布后可在此检查更新。")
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

    def _refresh_devlog(self):
        if not hasattr(self, "lbl_devlog_status"):
            return
        enabled = str(self.cfg.get("DeveloperMode", "False")).strip() == "True"
        entries, total_bytes = devlog_stats()
        if not enabled:
            text = "开发者模式已关闭：不创建文件、不记录任何内容"
            if entries:
                text += f"（本机仍有历史记录 {entries} 条 / {total_bytes} 字节，可清空）"
        elif entries:
            mb = total_bytes / (1024 * 1024)
            text = f"已记录 {entries} 条 / {mb:.2f} MB · {devlog_path()}（权限 0600，超 2 MB 自动轮转 .1）"
        else:
            text = f"已开启，尚无记录 · {devlog_path()}"
        self.lbl_devlog_status.setText(text)
        self.lbl_devlog_status.setToolTip(str(devlog_path()))
        has_data = entries > 0
        if hasattr(self, "btn_export_devlog"):
            self.btn_export_devlog.setEnabled(has_data)
        if hasattr(self, "btn_clear_devlog"):
            self.btn_clear_devlog.setEnabled(has_data)

    def _on_toggle_developer_mode(self, state):
        want = state == QtCore.Qt.Checked
        if want:
            ok = ConfirmDialog.ask(
                self, "启用开发者模式",
                "启用后会把上屏文本、原始按键/全拼、当时候选与选中项以明文保存到本机 "
                f"{devlog_path()}（权限 0600），仅用于排序调试与生成评测用例。\n\n"
                "不记录未上屏按键与剪贴板内容；密码框不记录（终端 sudo / 自绘密码框无法识别）；"
                "不上传，也不随诊断日志导出。确定继续？",
                confirm_label="启用")
            if not ok:
                self.chk_developer_mode.blockSignals(True)
                self.chk_developer_mode.setChecked(False)
                self.chk_developer_mode.blockSignals(False)
                return
        val = "True" if want else "False"
        self.cfg["DeveloperMode"] = val
        write_ini_keys(rstype_conf_path(), {"DeveloperMode": val})
        reload_addon("rstype")
        self._refresh_devlog()
        self._toast("已启用开发者模式" if want else "已关闭开发者模式")

    def _on_export_devlog(self):
        entries, _b = devlog_stats()
        if entries == 0:
            self._toast("没有开发者记录可导出")
            return
        default = str(Path.home() / f"rstype-devlog-{time.strftime('%Y%m%d-%H%M')}.jsonl")
        path, _ = FilePickerDialog.get_save_file_name(self, "导出开发者记录", default)
        if not path:
            return
        try:
            parts = []
            for p in (devlog_rotated_path(), devlog_path()):
                try:
                    parts.append(p.read_text(encoding="utf-8"))
                except OSError:
                    continue
            text = "".join(parts)
            atomic_write_text(path, text)
            os.chmod(path, 0o600)
        except OSError as e:
            self._toast(f"导出失败：{e}")
            return
        self._toast(f"已导出 {entries} 条开发者记录")
        self.lbl_devlog_status.setToolTip(str(devlog_path()))

    def _on_clear_devlog(self):
        entries, _b = devlog_stats()
        if entries == 0:
            self._toast("没有开发者记录需要清空")
            return
        ok = ConfirmDialog.ask(
            self, "清空开发者记录",
            f"将删除本机 devlog.jsonl 及轮转备份（共 {entries} 条，不可恢复），不影响打字与配置。确定继续？",
            confirm_label="清空")
        if not ok:
            return
        try:
            for p in (devlog_path(), devlog_rotated_path()):
                try:
                    p.unlink()
                except FileNotFoundError:
                    pass
        except OSError as e:
            self._toast(f"清空失败：{e}")
            return
        self._refresh_devlog()
        self._toast("开发者记录已清空")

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
            "将把 RsType 的配置项恢复为默认值（主题按跟随系统重新同步；统计开关恢复为默认关闭），不会删除常用语、学习记录、统计记录和剪贴板历史。确定继续？",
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
        # 输入方案数据
        avail = 0
        total_schemes = sum(1 for k, _ in SCHEME_CHOICES if k != "full")
        for key, _label in SCHEME_CHOICES:
            if key == "full":
                continue
            ok, _reason = scheme_status(key)
            if ok:
                avail += 1
        sdir = data_dir() / "schemes"
        set_row("schemes", str(sdir),
                f"{avail}/{total_schemes} 套可用（双拼 {len(SHUANGPIN_CHOICES)} 套 + 五笔 {len(WUBI_CHOICES)} 套；缺失/损坏项自动置灰回退全拼）")
        # 简繁映射
        trad_path = None
        for cand in ([Path(os.environ["RSTYPE_TRAD"])] if os.environ.get("RSTYPE_TRAD") else [
            data_dir() / "trad.bin", Path("/usr/share/rstype/trad.bin"), Path("/usr/local/share/rstype/trad.bin")
        ]):
            if cand.exists():
                trad_path = cand
                break
        if trad_path and trad_available():
            set_row("trad", str(trad_path), f"{trad_path.stat().st_size / 1024:.0f} KB · 简→繁输出映射表（OpenCC 数据，默认关闭）")
        else:
            set_row("trad", str(trad_path) if trad_path else "未找到 trad.bin", "缺失或损坏时繁体输出自动回退简体（默认关闭）")
        # u 模式字库
        glyph_path = None
        for cand in ([Path(os.environ["RSTYPE_GLYPH"])] if os.environ.get("RSTYPE_GLYPH") else [
            data_dir() / "glyph.bin", Path("/usr/share/rstype/glyph.bin"), Path("/usr/local/share/rstype/glyph.bin")
        ]):
            if cand.exists():
                glyph_path = cand
                break
        if glyph_path and glyph_available():
            set_row("glyph", str(glyph_path), f"{glyph_path.stat().st_size / 1024:.0f} KB · u 模式笔画/拆字字库")
        else:
            set_row("glyph", str(glyph_path) if glyph_path else "未找到 glyph.bin", "缺失或损坏时 u 模式自动禁用，全拼不受影响")
        # 统计目录
        st_days = load_stats_days()
        st_dir = stats_dir()
        st_enabled = self.cfg.get("StatsEnabled", "False") == "True"
        if st_days:
            set_row("stats", str(st_dir), f"{len(st_days)} 天记录 · {'已开启' if st_enabled else '已关闭'} · 仅计数不含输入内容")
        else:
            set_row("stats", str(st_dir), f"{'已开启，暂无记录' if st_enabled else '默认关闭'} · 仅在本机按天聚合计数")

    def closeEvent(self, event):
        for task in (getattr(self, "_model_task", None), getattr(self, "_translate_model_task", None)):
            if task:
                task["cancel"] = True
                _kill_model_proc(task.get("proc"))
        super().closeEvent(event)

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
        self.wiz_shift = Segmented(["开启", "关闭"])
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
        # 输入数据组件（内置方案 / u 模式字库 / 简繁映射表）
        scheme_total = sum(1 for k, _ in SCHEME_CHOICES if k != "full")
        scheme_ok = sum(1 for k, _ in SCHEME_CHOICES if k != "full" and scheme_status(k)[0])
        glyph_ok = glyph_available()
        trad_ok = trad_available()
        if scheme_ok == scheme_total and glyph_ok and trad_ok:
            out.append((True, f"输入数据已就绪：内置方案 {scheme_ok}/{scheme_total}、u 模式字库、简繁映射"))
        else:
            miss = []
            if scheme_ok != scheme_total:
                miss.append(f"方案 {scheme_ok}/{scheme_total}")
            if not glyph_ok:
                miss.append("u 模式字库 glyph.bin")
            if not trad_ok:
                miss.append("简繁映射 trad.bin")
            out.append((False, "输入数据不完整（" + "、".join(miss) + "）；对应功能会自动置灰/回退，不影响全拼"))
        # 环境切换状态（只读）
        env_st = env_mode_state()
        fw_names = {"fcitx4": "fcitx4", "fcitx5": "系统 fcitx5", "ibus": "ibus",
                    "none": "无/其他", "unknown": "未知"}
        if env_st["mode"] == "system":
            out.append((True, "输入法环境：系统输入法模式（可在 设置 → 高级 → 输入法环境 中切回 RsType）"))
        elif env_st["snapshot"]:
            fw = fw_names.get(env_st["framework"], env_st["framework"])
            extra = "" if env_st["baseline_found"] else "；系统基准缺失/无效"
            out.append((True, f"输入法环境：RsType 接管（快照已生成，原输入法框架 {fw}{extra}）"))
        else:
            out.append((True, "输入法环境：RsType 接管（首次启用将自动保存原输入法环境快照，仅配置与路径）"))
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
        self.wiz_shift.set_current({"Both": 0, "Left": 0, "Right": 0, "Off": 1}.get(self.cfg.get("ShiftToggle", "Both"), 0))

    def _update_buttons(self):
        idx = self.stack.currentIndex()
        self.lbl_step.setText(f"{idx + 1} / 3")
        self.btn_prev.setEnabled(idx > 0)
        self.btn_prev.setVisible(idx > 0)
        self.btn_next.setText("完成并开始使用" if idx == 2 else "下一步")
        if idx == 2:
            theme = {0: "跟随系统", 1: "浅色", 2: "暗色"}.get(self.wiz_theme.current(), "跟随系统")
            punct = "半角" if self.wiz_punct.current() == 1 else "全角"
            shift = ["开启", "关闭"][max(0, min(1, self.wiz_shift.current()))]
            env_st = env_mode_state()
            env_line = "系统输入法模式（保持当前设置）" if env_st["mode"] == "system" else "RsType 接管（首次自动保存原输入法环境快照）"
            self.wiz_summary.setText(
                f"即将应用：\n\n· 主题：{theme}\n· 中文标点：{punct}\n· 单按 Shift 切中英：{shift}\n· 输入法环境：{env_line}"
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
            shift = "Off" if self.wiz_shift.current() == 1 else "Both"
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
    if "--wizard-only" in argv:
        # 安装/首次登录自动弹出的独立向导（不显示完整设置窗口，完成后直接退出）
        dlg = FirstRunWizard(None, reopened=not is_first_run())
        screen = app.screenAt(QtGui.QCursor.pos()) or app.primaryScreen()
        if screen is not None:
            geo = screen.availableGeometry()
            dlg.move(geo.center().x() - dlg.width() // 2, geo.center().y() - dlg.height() // 2)
        dlg.exec_()
        return 0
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
