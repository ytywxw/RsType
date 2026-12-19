//! 平台适配层：fcitx5 相关操作（配置重载、重启、运行检测、profile 分组、classicui 主题配置）。
//!
//! Phase R RF-03：CLI、库与设置窗口通过本模块（或 `rstype-config ime ...` 子命令）
//! 与 fcitx5 交互，业务层不直接拼 fcitx5 路径、不直接调用 `busctl fcitx5`。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use rstype_core::paths;

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// 查找 fcitx5 可执行文件（可用 `RSTYPE_FCITX5_BIN` 覆盖）。
pub fn fcitx5_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RSTYPE_FCITX5_BIN").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    for p in [
        home().join(".local/bin/fcitx5"),
        PathBuf::from("/usr/local/bin/fcitx5"),
        PathBuf::from("/usr/bin/fcitx5"),
    ] {
        if p.exists() {
            return Some(p);
        }
    }
    let out = Command::new("sh").arg("-c").arg("command -v fcitx5").output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

fn busctl(args: &[&str]) -> bool {
    Command::new("busctl")
        .arg("--user")
        .args(args)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// fcitx5 是否在会话总线运行；查询失败时返回 None（缺少 busctl）。
pub fn fcitx_running() -> Option<bool> {
    let out = Command::new("busctl")
        .args([
            "--user",
            "call",
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            "s",
            "org.fcitx.Fcitx5",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().ends_with("true"))
}

/// 重载 fcitx5 插件配置（`ReloadAddonConfig`）。
pub fn reload_addon(name: &str) -> bool {
    busctl(&[
        "call",
        "org.fcitx.Fcitx5",
        "/controller",
        "org.fcitx.Fcitx.Controller1",
        "ReloadAddonConfig",
        "s",
        name,
    ])
}

/// 通过 fcitx5 D-Bus `Restart` 重启输入法（用于更新安装后）。
pub fn dbus_restart() -> bool {
    busctl(&[
        "call", "org.fcitx.Fcitx5", "/controller",
        "org.fcitx.Fcitx.Controller1", "Restart",
    ])
}

/// classicui 主题配置路径（fcitx5 侧）。
pub fn classicui_conf_path() -> PathBuf {
    paths::classicui_conf_path()
}

/// fcitx5 用户 profile 路径。
pub fn profile_path() -> PathBuf {
    paths::fcitx5_profile_path()
}

/// 读取 INI 单个键。
pub fn read_ini_key(path: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with('[') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            if k.trim() == key {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// 保留注释与其他键，设置 INI 单个键（不存在则追加）。
pub fn set_ini_value_preserve(text: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let s = line.trim();
        if !s.is_empty() && !s.starts_with('#') && !s.starts_with('[') {
            if let Some((k, _)) = s.split_once('=') {
                if k.trim() == key {
                    lines.push(format!("{key}={value}"));
                    found = true;
                    continue;
                }
            }
        }
        lines.push(line.to_string());
    }
    if !found {
        lines.push(format!("{key}={value}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// 解析 fcitx5 profile 的分段结构，更新后原样保留其他分组/条目。
struct Section {
    header: String,
    lines: Vec<String>,
}

fn parse_sections(text: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            sections.push(Section { header: t.to_string(), lines: Vec::new() });
        } else if let Some(last) = sections.last_mut() {
            last.lines.push(line.to_string());
        } else if !t.is_empty() {
            sections.push(Section { header: String::new(), lines: vec![line.to_string()] });
        }
    }
    sections
}

fn render_sections(sections: &[Section]) -> String {
    let mut out = String::new();
    for s in sections {
        if !s.header.is_empty() {
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(&s.header);
            out.push('\n');
        }
        for l in &s.lines {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

fn get_key(section: &Section, key: &str) -> Option<String> {
    for l in &section.lines {
        let s = l.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            if k.trim() == key {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

fn set_key(section: &mut Section, key: &str, value: &str) {
    for l in section.lines.iter_mut() {
        let s = l.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if let Some((k, _)) = s.split_once('=') {
            if k.trim() == key {
                *l = format!("{key}={value}");
                return;
            }
        }
    }
    section.lines.push(format!("{key}={value}"));
}

fn group_index(header: &str) -> Option<usize> {
    let inner = header.trim().strip_prefix('[')?.strip_suffix(']')?;
    let rest = inner.strip_prefix("Groups/")?;
    if rest.contains('/') {
        return None;
    }
    rest.parse::<usize>().ok()
}

/// 在 profile 文本中加入/设为默认 RsType，保留其余分组与条目。
pub fn update_profile(existing: Option<&str>) -> (String, Vec<String>) {
    let mut changes = Vec::new();
    let mut sections = existing.map(parse_sections).unwrap_or_default();
    let group = sections
        .iter()
        .filter_map(|s| group_index(&s.header))
        .min()
        .unwrap_or(0);
    let group_header = format!("[Groups/{group}]");
    if !sections.iter().any(|s| s.header == group_header) {
        sections.push(Section {
            header: group_header.clone(),
            lines: vec!["Name=Default".into(), "Default Layout=us".into(), "DefaultIM=rstype".into()],
        });
        changes.push(format!("新建 {group_header}"));
    } else {
        let sec = sections.iter_mut().find(|s| s.header == group_header).unwrap();
        if get_key(sec, "Name").is_none() {
            set_key(sec, "Name", "Default");
            changes.push("补充组名 Default".into());
        }
        if get_key(sec, "Default Layout").is_none() {
            set_key(sec, "Default Layout", "us");
        }
        if get_key(sec, "DefaultIM").as_deref() != Some("rstype") {
            set_key(sec, "DefaultIM", "rstype");
            changes.push("默认输入法设为 rstype".into());
        }
    }
    let item_prefix = format!("[Groups/{group}/Items/");
    let has_item = sections.iter().any(|s| {
        s.header.starts_with(&item_prefix)
            && get_key(s, "Name").as_deref() == Some("rstype")
    });
    if !has_item {
        let next = sections
            .iter()
            .filter_map(|s| {
                let inner = s.header.strip_prefix(&item_prefix)?.strip_suffix(']')?;
                inner.parse::<usize>().ok()
            })
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let item_sec = Section {
            header: format!("{item_prefix}{next}]"),
            lines: vec!["Name=rstype".into(), "Layout=".into()],
        };
        match sections.iter().position(|s| s.header == "[GroupOrder]") {
            Some(idx) => sections.insert(idx, item_sec),
            None => sections.push(item_sec),
        }
        changes.push(format!("加入输入法条目 [{}{}]", item_prefix, next));
    }
    let go = sections.iter().position(|s| s.header == "[GroupOrder]");
    let group_name = sections
        .iter()
        .find(|s| s.header == group_header)
        .and_then(|s| get_key(s, "Name"))
        .unwrap_or_else(|| "Default".into());
    match go {
        Some(idx) => {
            let key = group.to_string();
            let sec = &mut sections[idx];
            let has = sec.lines.iter().any(|l| l.trim().starts_with(&format!("{key}=")));
            if !has {
                set_key(sec, &key, &group_name);
                changes.push("补充 GroupOrder".into());
            }
        }
        None => {
            sections.push(Section {
                header: "[GroupOrder]".into(),
                lines: vec![format!("{group}={group_name}")],
            });
            changes.push("新建 [GroupOrder]".into());
        }
    }
    (render_sections(&sections), changes)
}

/// 确保用户 profile 包含 RsType 并设为默认；返回 (路径, 变更列表, 是否写入)。
pub fn ensure_profile() -> Result<(PathBuf, Vec<String>, bool), String> {
    let profile_path = profile_path();
    let existing = fs::read_to_string(&profile_path).ok();
    let (new_profile, changes) = update_profile(existing.as_deref());
    if changes.is_empty() && profile_path.exists() {
        return Ok((profile_path, changes, false));
    }
    crate::write_atomic(&profile_path, &new_profile)
        .map_err(|e| format!("写入 {} 失败: {e}", profile_path.display()))?;
    Ok((profile_path, changes, true))
}

/// 根据主题模式更新 classicui.conf（Light/Dark 固定主题；System 交给 classicui 跟随系统色）。
/// 返回 (是否深色, 说明)。不存在的键会补齐，其余键原样保留。
pub fn apply_theme_config(mode: &str) -> (bool, String) {
    let classic = classicui_conf_path();
    let base = fs::read_to_string(&classic)
        .unwrap_or_else(|_| crate::DEFAULT_CLASSICUI_CONF.to_string());
    let cur_theme = read_ini_key(&classic, "Theme").unwrap_or_default();
    let custom_theme = !cur_theme.is_empty()
        && cur_theme != "default"
        && cur_theme != "rstype"
        && cur_theme != "rstype-dark";
    let (dark, desc) = match mode {
        "Dark" => (true, "固定暗色（rstype-dark）".to_string()),
        "Light" => (false, "固定浅色（rstype）".to_string()),
        _ => (false, "跟随系统（UseDarkTheme=True，暗色时自动切换 rstype-dark）".to_string()),
    };
    let mut text = base;
    let mut set = |k: &str, v: &str| {
        text = set_ini_value_preserve(&text, k, v);
    };
    if !custom_theme {
        set("Theme", if mode == "Dark" { "rstype-dark" } else { "rstype" });
    }
    set("DarkTheme", "rstype-dark");
    set("UseDarkTheme", if mode == "System" { "True" } else { "False" });
    let _ = crate::write_atomic(&classic, &text);
    (dark, desc)
}

/// 重启 fcitx5（先尝试 D-Bus Exit/Activate，再回退直接启动）。
pub fn restart() -> Result<String, String> {
    let was_running = fcitx_running().unwrap_or(false);
    if was_running {
        busctl(&[
            "call",
            "org.fcitx.Fcitx5",
            "/controller",
            "org.fcitx.Fcitx.Controller1",
            "Exit",
        ]);
        std::thread::sleep(Duration::from_millis(500));
    }
    if fcitx_running().unwrap_or(false) {
        return Ok("已重新加载".into());
    }
    if was_running {
        busctl(&[
            "call",
            "org.fcitx.Fcitx5",
            "/controller",
            "org.fcitx.Fcitx.Controller1",
            "Activate",
        ]);
        std::thread::sleep(Duration::from_millis(300));
        if fcitx_running().unwrap_or(false) {
            return Ok("已重新启动".into());
        }
    }
    let bin = fcitx5_bin().ok_or("未找到 fcitx5 可执行文件")?;
    let mut cmd = Command::new(&bin);
    cmd.arg("-r").arg("-d");
    let lib = home().join(".local/lib/x86_64-linux-gnu");
    if let Some(lib) = lib.to_str() {
        let old = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        cmd.env("LD_LIBRARY_PATH", format!("{lib}:{old}"));
    }
    match cmd.status() {
        Ok(st) if st.success() => Ok(format!("已启动 {}", bin.display())),
        Ok(st) => Err(format!("启动 {} 失败（退出码 {:?}）", bin.display(), st.code())),
        Err(e) => Err(format!("启动 {} 失败: {e}", bin.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_update_adds_rstype_and_preserves_others() {
        let existing = "[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=keyboard-us\n\n[Groups/0/Items/0]\nName=keyboard-us\nLayout=\n\n[GroupOrder]\n0=Default\n";
        let (out, changes) = update_profile(Some(existing));
        assert!(out.contains("DefaultIM=rstype"));
        assert!(out.contains("Name=keyboard-us"));
        assert!(out.contains("Name=rstype"));
        assert!(!changes.is_empty());
        // 幂等
        let (out2, changes2) = update_profile(Some(&out));
        assert!(changes2.is_empty(), "{changes2:?}");
        assert_eq!(out2, out);
    }

    #[test]
    fn ini_preserve_updates_only_target_key() {
        let text = "# c\nTheme=rstype\nCustom=1\n";
        let out = set_ini_value_preserve(text, "UseDarkTheme", "True");
        assert!(out.contains("UseDarkTheme=True"));
        assert!(out.contains("Custom=1"));
        assert!(out.contains("# c"));
        let out2 = set_ini_value_preserve(&out, "Theme", "rstype-dark");
        assert!(out2.contains("Theme=rstype-dark"));
        assert!(!out2.contains("Theme=rstype\n"));
    }
}
