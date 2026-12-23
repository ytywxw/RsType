//! XDG 路径约定（与文档 §6.7 一致）。

use std::path::PathBuf;

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home() -> PathBuf {
    env_dir("HOME").unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// 用户数据目录：`$XDG_DATA_HOME/rstype` 或 `~/.local/share/rstype`。
pub fn data_dir() -> PathBuf {
    env_dir("XDG_DATA_HOME")
        .unwrap_or_else(|| home().join(".local/share"))
        .join("rstype")
}

/// fcitx5 配置目录：`$XDG_CONFIG_HOME/fcitx5` 或 `~/.config/fcitx5`。
/// 仅平台适配层（`rstype_config::ime`）与迁移逻辑可使用；业务层应使用 `config_dir()`。
pub fn fcitx5_config_dir() -> PathBuf {
    env_dir("XDG_CONFIG_HOME")
        .unwrap_or_else(|| home().join(".config"))
        .join("fcitx5")
}

/// RsType 自有配置目录：`$XDG_CONFIG_HOME/rstype` 或 `~/.config/rstype`。
pub fn config_dir() -> PathBuf {
    env_dir("XDG_CONFIG_HOME")
        .unwrap_or_else(|| home().join(".config"))
        .join("rstype")
}

/// RsType 配置文件规范路径：`$XDG_CONFIG_HOME/rstype/rstype.conf`（或 `~/.config/rstype/rstype.conf`）。
pub fn config_path() -> PathBuf {
    config_dir().join("rstype.conf")
}

/// 旧版配置文件路径（只读迁移来源，不删除）：`$XDG_CONFIG_HOME/fcitx5/conf/rstype.conf`。
pub fn legacy_config_path() -> PathBuf {
    fcitx5_config_dir().join("conf").join("rstype.conf")
}

/// fcitx5 classicui 主题配置文件路径（由平台适配层写入）。
pub fn classicui_conf_path() -> PathBuf {
    fcitx5_config_dir().join("conf").join("classicui.conf")
}

/// fcitx5 输入法分组 profile 路径（由平台适配层维护）。
pub fn fcitx5_profile_path() -> PathBuf {
    fcitx5_config_dir().join("profile")
}

/// 缓存目录：`$XDG_CACHE_HOME/rstype` 或 `~/.cache/rstype`。
pub fn cache_dir() -> PathBuf {
    env_dir("XDG_CACHE_HOME")
        .unwrap_or_else(|| home().join(".cache"))
        .join("rstype")
}

/// 状态/日志目录：`$XDG_STATE_HOME/rstype` 或 `~/.local/state/rstype`。
pub fn state_dir() -> PathBuf {
    env_dir("XDG_STATE_HOME")
        .unwrap_or_else(|| home().join(".local/state"))
        .join("rstype")
}

/// 词库查找顺序（安装路径优先，其次用户数据目录）。
pub fn lexicon_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(p) = env_dir("RSTYPE_LEXICON") {
        v.push(p);
    }
    v.push(PathBuf::from("/usr/share/rstype/lexicon.bin"));
    v.push(data_dir().join("lexicon.bin"));
    v.push(PathBuf::from("/usr/local/share/rstype/lexicon.bin"));
    v
}

/// 常用语文件路径。
pub fn phrases_path() -> PathBuf {
    match env_dir("RSTYPE_PHRASES") {
        Some(p) => p,
        None => data_dir().join("phrases.tsv"),
    }
}

/// 剪贴板图片保存目录：`$XDG_DATA_HOME/rstype/clipboard-images`。
pub fn clipboard_image_dir() -> PathBuf {
    data_dir().join("clipboard-images")
}

/// 打字统计目录：`$XDG_DATA_HOME/rstype/stats`（`RSTYPE_STATS_DIR` 可覆盖）。
pub fn stats_dir() -> PathBuf {
    match env_dir("RSTYPE_STATS_DIR") {
        Some(p) => p,
        None => data_dir().join("stats"),
    }
}

/// N-06 开发者模式日志路径：`$XDG_DATA_HOME/rstype/devlog.jsonl`（`RSTYPE_DEVLOG` 可覆盖）。
pub fn devlog_path() -> PathBuf {
    match env_dir("RSTYPE_DEVLOG") {
        Some(p) => p,
        None => data_dir().join("devlog.jsonl"),
    }
}

/// 剪贴板历史文件路径。
pub fn clipboard_history_path() -> PathBuf {
    match env_dir("RSTYPE_CLIPBOARD_HISTORY") {
        Some(p) => p,
        None => data_dir().join("clipboard.tsv"),
    }
}

/// 用户词频文件路径。
pub fn user_model_path() -> PathBuf {
    match env_dir("RSTYPE_USER_MODEL") {
        Some(p) => p,
        None => data_dir().join("user.tsv"),
    }
}
