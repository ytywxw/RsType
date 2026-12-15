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

/// 用户配置目录：`$XDG_CONFIG_HOME/rstype` 或 `~/.config/rstype`。
pub fn config_dir() -> PathBuf {
    env_dir("XDG_CONFIG_HOME")
        .unwrap_or_else(|| home().join(".config"))
        .join("rstype")
}

/// fcitx5 配置目录：`$XDG_CONFIG_HOME/fcitx5` 或 `~/.config/fcitx5`。
pub fn fcitx5_config_dir() -> PathBuf {
    env_dir("XDG_CONFIG_HOME")
        .unwrap_or_else(|| home().join(".config"))
        .join("fcitx5")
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
