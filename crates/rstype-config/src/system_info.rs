//! 发行版 / 桌面会话探测（N-02 / N-05 共用）。
//!
//! 只读 `/etc/os-release`（或 `/usr/lib/os-release`）与桌面环境变量，不调用外部命令；
//! 供 `rstype-config doctor` 显示系统环境、更新检查按发行版选择清单/资产。

use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DistroInfo {
    /// `/etc/os-release` 的 `ID`（小写，如 kylin / ubuntu / debian）。
    pub id: String,
    /// `ID_LIKE` 拆分为小写列表（如 kylin → ["debian"]）。
    pub id_like: Vec<String>,
    /// `VERSION_ID`（保留原值，如 `v10` / `22.04` / `12`）。
    pub version_id: String,
    /// `PRETTY_NAME`，缺失时用 NAME + VERSION。
    pub pretty_name: String,
    /// `NAME`（未加引号的原始名称，如 Kylin）。
    pub name: String,
}

impl DistroInfo {
    /// 用于界面/doctor 的显示名：`Kylin V10 SP1 (kylin v10)`。
    pub fn display(&self) -> String {
        let mut s = if !self.pretty_name.is_empty() {
            self.pretty_name.clone()
        } else if !self.name.is_empty() {
            self.name.clone()
        } else {
            "未知发行版".to_string()
        };
        if !self.id.is_empty() {
            if !self.version_id.is_empty() {
                s.push_str(&format!("（{} {}）", self.id, self.version_id));
            } else {
                s.push_str(&format!("（{}）", self.id));
            }
        }
        s
    }

    /// 包格式家族：`deb` / `rpm` / `arch` / `unknown`。
    pub fn package_family(&self) -> &'static str {
        let has = |x: &str| self.id == x || self.id_like.iter().any(|v| v == x);
        if ["debian", "ubuntu", "kylin", "deepin", "uos", "linuxmint", "neokylin"]
            .iter()
            .any(|x| has(x))
        {
            "deb"
        } else if ["fedora", "rhel", "centos", "rocky", "almalinux", "opensuse", "suse"]
            .iter()
            .any(|x| has(x))
        {
            "rpm"
        } else if ["arch", "manjaro", "endeavouros"].iter().any(|x| has(x)) {
            "arch"
        } else {
            "unknown"
        }
    }

    /// 更新清单用的发行版键（清洗为小写字母/数字/下划线/连字符；未知返回空串）。
    pub fn update_key(&self) -> String {
        let clean = |s: &str| -> String {
            let v: String = s
                .trim()
                .to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if v.is_empty() || v.len() > 24 {
                String::new()
            } else {
                v
            }
        };
        let id = clean(&self.id);
        if !id.is_empty() {
            return id;
        }
        for like in &self.id_like {
            let s = clean(like);
            if !s.is_empty() {
                return s;
            }
        }
        String::new()
    }

    /// 是否匹配某个发行版标识（精确 id 或 id_like 之一，大小写不敏感）。
    pub fn matches_any(&self, names: &[&str]) -> bool {
        names.iter().any(|n| {
            let n = n.trim().to_ascii_lowercase();
            !n.is_empty() && (self.id.eq_ignore_ascii_case(&n) || self.id_like.iter().any(|v| v.eq_ignore_ascii_case(&n)))
        })
    }
}

fn unquote(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\''))) {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    match next {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        other => out.push(other),
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    } else {
        s.to_string()
    }
}

/// 解析 `os-release` 文本（键=值；忽略注释/空行/未知键）。
pub fn parse_os_release(text: &str) -> DistroInfo {
    let mut info = DistroInfo::default();
    let mut name = String::new();
    let mut version = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = unquote(v);
        match key {
            "ID" => info.id = val.trim().to_ascii_lowercase(),
            "ID_LIKE" => {
                info.id_like = val
                    .split_whitespace()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "VERSION_ID" => info.version_id = val.trim().to_string(),
            "PRETTY_NAME" => info.pretty_name = val.trim().to_string(),
            "NAME" => name = val.trim().to_string(),
            "VERSION" => version = val.trim().to_string(),
            _ => {}
        }
    }
    info.name = name;
    if info.pretty_name.is_empty() {
        let ver = if version.is_empty() { info.version_id.clone() } else { version };
        info.pretty_name = match (info.name.is_empty(), ver.is_empty()) {
            (false, false) => format!("{} {}", info.name, ver),
            (false, true) => info.name.clone(),
            _ => String::new(),
        };
    }
    info
}

fn os_release_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RSTYPE_OS_RELEASE").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    let etc = PathBuf::from("/etc/os-release");
    if etc.exists() {
        return etc;
    }
    let usr = PathBuf::from("/usr/lib/os-release");
    if usr.exists() {
        return usr;
    }
    etc
}

/// 读取当前系统发行版信息；文件缺失/不可读时返回空字段（界面显示「未知发行版」，不报错）。
pub fn detect_distro() -> DistroInfo {
    match fs::read_to_string(os_release_path()) {
        Ok(text) => parse_os_release(&text),
        Err(_) => DistroInfo::default(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DesktopInfo {
    /// `XDG_CURRENT_DESKTOP`（保留原值，如 UKUI / ubuntu:GNOME）。
    pub desktop: String,
    /// `XDG_SESSION_TYPE`（x11 / wayland / tty / 空）。
    pub session_type: String,
    /// 用于显示的显示服务器：`X11` / `Wayland` / `未知`。
    pub display_server: String,
}

impl DesktopInfo {
    pub fn is_wayland(&self) -> bool {
        self.session_type.eq_ignore_ascii_case("wayland")
            || self.display_server.eq_ignore_ascii_case("wayland")
    }

    /// 简短显示：`UKUI · x11（X11）` / `未知桌面 · wayland`。
    pub fn display(&self) -> String {
        let desk = if self.desktop.is_empty() { "未知桌面" } else { self.desktop.as_str() };
        let sess = if self.session_type.is_empty() { "未知会话" } else { self.session_type.as_str() };
        if self.display_server.is_empty() || self.display_server.eq_ignore_ascii_case("unknown") {
            format!("{desk} · {sess}")
        } else {
            format!("{desk} · {sess}（{}）", self.display_server)
        }
    }
}

/// 解析桌面环境变量（纯函数，便于测试）。
pub fn parse_desktop(xdg_current: &str, session_type: &str, desktop_session: &str, wayland: &str, display: &str) -> DesktopInfo {
    let desktop = if !xdg_current.trim().is_empty() {
        xdg_current.trim().to_string()
    } else {
        desktop_session.trim().to_string()
    };
    let session = session_type.trim().to_ascii_lowercase();
    let server = if !wayland.trim().is_empty() || session == "wayland" {
        "Wayland".to_string()
    } else if !display.trim().is_empty() || session == "x11" {
        "X11".to_string()
    } else {
        "unknown".to_string()
    };
    DesktopInfo { desktop, session_type: session, display_server: server }
}

/// 探测当前桌面环境（只读环境变量）。
pub fn detect_desktop() -> DesktopInfo {
    let get = |k: &str| std::env::var(k).unwrap_or_default();
    parse_desktop(
        &get("XDG_CURRENT_DESKTOP"),
        &get("XDG_SESSION_TYPE"),
        &get("DESKTOP_SESSION"),
        &get("WAYLAND_DISPLAY"),
        &get("DISPLAY"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kylin_ubuntu_debian_and_unknown() {
        let kylin = parse_os_release(
            "NAME=\"Kylin\"\nVERSION=\"银河麒麟桌面操作系统V10 SP1\"\nID=kylin\nID_LIKE=debian\nPRETTY_NAME=\"Kylin V10 SP1\"\nVERSION_ID=\"v10\"\n# comment\n",
        );
        assert_eq!(kylin.id, "kylin");
        assert_eq!(kylin.id_like, vec!["debian"]);
        assert_eq!(kylin.version_id, "v10");
        assert_eq!(kylin.pretty_name, "Kylin V10 SP1");
        assert_eq!(kylin.package_family(), "deb");
        assert_eq!(kylin.update_key(), "kylin");
        assert!(kylin.matches_any(&["kylin"]));
        assert!(kylin.matches_any(&["debian"])); // ID_LIKE 兼容 deb 系

        let ubuntu = parse_os_release("ID=ubuntu\nID_LIKE=\"debian\"\nVERSION_ID='24.04'\nPRETTY_NAME=\"Ubuntu 24.04 LTS\"\n");
        assert_eq!(ubuntu.id, "ubuntu");
        assert_eq!(ubuntu.version_id, "24.04");
        assert_eq!(ubuntu.package_family(), "deb");
        assert_eq!(ubuntu.update_key(), "ubuntu");

        let fedora = parse_os_release("ID=fedora\nVERSION_ID=41\nNAME=\"Fedora Linux\"\n");
        assert_eq!(fedora.package_family(), "rpm");
        assert_eq!(fedora.pretty_name, "Fedora Linux 41");
        assert_eq!(fedora.update_key(), "fedora");

        let unknown = parse_os_release("ID=\"Weird OS!\"\n");
        assert_eq!(unknown.update_key(), "weirdos");
        assert_eq!(unknown.package_family(), "unknown");
        assert!(unknown.display().contains("weird os!"), "{}", unknown.display());
        let empty = parse_os_release("");
        assert_eq!(empty.update_key(), "");
        assert_eq!(empty.display(), "未知发行版");
    }

    #[test]
    fn parses_desktop_info() {
        let ukui = parse_desktop("UKUI", "x11", "ukui", "", ":0");
        assert_eq!(ukui.desktop, "UKUI");
        assert_eq!(ukui.session_type, "x11");
        assert_eq!(ukui.display_server, "X11");
        assert!(!ukui.is_wayland());
        assert_eq!(ukui.display(), "UKUI · x11（X11）");

        let wl = parse_desktop("", "wayland", "gnome", "wayland-0", "");
        assert_eq!(wl.desktop, "gnome");
        assert!(wl.is_wayland());
        assert_eq!(wl.display(), "gnome · wayland（Wayland）");

        let empty = parse_desktop("", "", "", "", "");
        assert_eq!(empty.display(), "未知桌面 · 未知会话");
    }
}
