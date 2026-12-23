//! 软件更新：清单解析、版本比较、自动检查状态与频率控制、校验和。
//!
//! 更新接口返回一个扁平 JSON 清单（`update.json`），字段：
//! `version`（如 "0.2.0"）、`url`（安装包/发布页地址）、`sha256`（安装包 SHA256）、
//! `notes`（可选）、`published_at`（可选）、`arch`（可选，默认 amd64）、`distro`（可选，如 kylin/ubuntu/debian）、`channel`（可选）。
//!
//! 自动更新策略参考主流中文输入法的通用做法：
//! - 默认开启，每天最多后台检查一次；失败约 1 小时后重试；
//! - 后台检查不阻塞输入，发现新版本只提醒一次、不强行打断；
//! - 由用户在设置窗口确认后再下载，下载后必须校验 SHA256 才允许安装；
//! - 安装通过系统包管理器（pkexec 授权）完成，不静默提权。
//! 完整方案见 `docs/自动更新方案.md`。

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// 自动检查失败后的重试间隔：1 小时（与主流输入法适配层一致）。
pub const AUTO_RETRY_INTERVAL_SECS: u64 = 3600;
/// 禁用自动检查的环境变量（与常见输入法习惯保持一致）。
pub const NO_UPDATE_CHECK_ENV: &str = "RSTYPE_NO_UPDATE_CHECK";

/// 内置更新清单仓库（GitHub `owner/repo`）。正式发布后从该仓库 Releases 获取最新更新清单，
/// 所有用户默认使用该地址检查更新，无需自行配置。
/// 也可在构建时用环境变量 `RSTYPE_UPDATE_REPO` 覆盖。
pub const DEFAULT_UPDATE_REPO: &str = "ytywxw/RsType";

/// 由 GitHub 仓库与架构拼出内置更新清单地址：
/// `https://github.com/<owner>/<repo>/releases/latest/download/update-<arch>.json`。
pub fn github_update_url(repo: &str, arch: &str) -> String {
    let repo = repo.trim().trim_matches('/');
    if repo.is_empty() {
        return String::new();
    }
    format!("https://github.com/{repo}/releases/latest/download/update-{arch}.json")
}

fn configured_update_repo() -> &'static str {
    option_env!("RSTYPE_UPDATE_REPO")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_UPDATE_REPO)
}

/// 内置默认更新清单地址（通用，按架构；无需用户配置）。尚未配置仓库时返回空串。
pub fn default_update_url(arch: &str) -> String {
    github_update_url(configured_update_repo(), arch)
}

/// 按“清单目录基址 + 发行版 + 架构”生成候选清单地址（按优先级）：
/// `{base}update-<distro>-<arch>.json` → `{base}update-<arch>.json`。
/// 发行版为空/all/any 时只返回通用地址；基址不以 `/` 结尾时补一个 `/`。
/// 发布侧可额外上传发行版专用清单（如 `update-kylin-amd64.json`），客户端取不到时回退通用清单。
pub fn manifest_urls_from_base(base: &str, arch: &str, distro: &str) -> Vec<String> {
    let base = base.trim();
    if base.is_empty() {
        return Vec::new();
    }
    let base = if base.ends_with('/') { base.to_string() } else { format!("{base}/") };
    let mut out = Vec::new();
    let d = distro.trim().to_ascii_lowercase();
    if !d.is_empty() && d != "all" && d != "any" {
        let clean: String = d
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if !clean.is_empty() && clean.len() <= 24 {
            out.push(format!("{base}update-{clean}-{arch}.json"));
        }
    }
    out.push(format!("{base}update-{arch}.json"));
    out
}

/// 按发行版 + 架构生成 GitHub Releases 更新清单候选地址（专用清单优先、通用兜底）。
pub fn github_update_urls(repo: &str, arch: &str, distro: &str) -> Vec<String> {
    let repo = repo.trim().trim_matches('/');
    if repo.is_empty() {
        return Vec::new();
    }
    let base = format!("https://github.com/{repo}/releases/latest/download");
    manifest_urls_from_base(&base, arch, distro)
}

/// 内置默认更新清单候选地址列表：发行版专用优先，通用兜底。
pub fn default_update_urls(arch: &str, distro: &str) -> Vec<String> {
    github_update_urls(configured_update_repo(), arch, distro)
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct UpdateManifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub notes: String,
    pub published_at: String,
    pub arch: String,
    /// 目标发行版（如 kylin / ubuntu / debian；空 / all / any 表示通用）。
    pub distro: String,
    pub channel: String,
}

/// 极简扁平 JSON 字符串字段解析（不引入第三方依赖）。
pub fn json_string_field(text: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let mut from = 0;
    while let Some(rel) = text[from..].find(&pat) {
        let mut i = from + rel + pat.len();
        let bytes = text.as_bytes();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            from += rel + pat.len();
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'"' {
            return None;
        }
        i += 1;
        let mut out = String::new();
        let mut chars = text[i..].char_indices();
        while let Some((off, c)) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => {
                    let (_, esc) = chars.next()?;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000c}'),
                        'u' => {
                            let mut hex = String::new();
                            for _ in 0..4 {
                                let (_, h) = chars.next()?;
                                hex.push(h);
                            }
                            let code = u32::from_str_radix(&hex, 16).ok()?;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                    let _ = off;
                }
                c => out.push(c),
            }
        }
        return None;
    }
    None
}

/// 极简 JSON 数字字段解析。
pub fn json_u64_field(text: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{key}\"");
    let mut from = 0;
    while let Some(rel) = text[from..].find(&pat) {
        let mut i = from + rel + pat.len();
        let bytes = text.as_bytes();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            from += rel + pat.len();
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
        return text[start..i].parse::<u64>().ok();
    }
    None
}

/// JSON 字符串转义（写状态文件 / `--json` 输出用）。
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn parse_manifest(text: &str) -> Option<UpdateManifest> {
    let version = json_string_field(text, "version")?.trim().trim_start_matches('v').to_string();
    if version.is_empty() {
        return None;
    }
    Some(UpdateManifest {
        version,
        url: json_string_field(text, "url").unwrap_or_default(),
        sha256: json_string_field(text, "sha256").unwrap_or_default().trim().to_ascii_lowercase(),
        notes: json_string_field(text, "notes").unwrap_or_default(),
        published_at: json_string_field(text, "published_at").unwrap_or_default(),
        arch: json_string_field(text, "arch").unwrap_or_default().trim().to_ascii_lowercase(),
        distro: json_string_field(text, "distro").unwrap_or_default().trim().to_ascii_lowercase(),
        channel: json_string_field(text, "channel").unwrap_or_default(),
    })
}

fn version_parts(v: &str) -> Vec<u64> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next().unwrap_or("");
    let mut out: Vec<u64> = core
        .split('.')
        .map(|p| p.trim().parse::<u64>().unwrap_or(0))
        .collect();
    while out.len() < 3 {
        out.push(0);
    }
    out.truncate(4);
    out
}

/// 比较语义化版本：返回 Ordering::Greater 表示 a 比 b 新。
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let pa = version_parts(a);
    let pb = version_parts(b);
    pa.cmp(&pb)
}

/// 评估更新结果：manifest 是否比当前版本新。
pub fn evaluate(current: &str, manifest: &UpdateManifest) -> bool {
    compare_versions(&manifest.version, current) == Ordering::Greater
}

/// 当前平台对应的更新包架构名（与 deb 包保持一致）。
pub fn current_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// 清单是否适用于当前架构（未写 `arch` 或 `all`/`any` 视为通用）。
pub fn manifest_matches_arch(manifest: &UpdateManifest, arch: &str) -> bool {
    let a = manifest.arch.trim().to_ascii_lowercase();
    a.is_empty() || a == "all" || a == "any" || a == arch
}

/// 清单是否适用于当前发行版（未写 `distro` 或 `all`/`any` 视为通用；
/// 否则与当前 `ID` 或 `ID_LIKE` 匹配，如清单 distro=debian 可匹配 Kylin）。
pub fn manifest_matches_distro(manifest: &UpdateManifest, distro: &crate::system_info::DistroInfo) -> bool {
    let d = manifest.distro.trim().to_ascii_lowercase();
    if d.is_empty() || d == "all" || d == "any" {
        return true;
    }
    distro.matches_any(&[d.as_str()])
}

/// 清单是否同时适用于当前架构与发行版。
pub fn manifest_matches_target(
    manifest: &UpdateManifest,
    arch: &str,
    distro: &crate::system_info::DistroInfo,
) -> bool {
    manifest_matches_arch(manifest, arch) && manifest_matches_distro(manifest, distro)
}

/// 校验 sha256 字符串格式（64 位十六进制）。
pub fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 从下载地址提取安全的文件名（去掉查询串与路径分隔符）。
pub fn package_filename(url: &str) -> String {
    let no_query = url.split(['?', '#']).next().unwrap_or(url);
    let base = no_query.rsplit('/').next().unwrap_or("").trim();
    let cleaned: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "rstype-update.deb".to_string()
    } else {
        cleaned
    }
}

/// 自动检查状态：记录上次尝试/成功时间与最近一次结果（缓存到
/// `~/.cache/rstype/update-state.json`，供设置窗口展示与后台检查去重）。
#[derive(Clone, Debug, Default)]
pub struct UpdateState {
    pub last_attempt: u64,
    pub last_success: u64,
    pub last_day: u64,
    pub error: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub notes: String,
    pub published_at: String,
    pub downloaded: String,
    /// 已通过桌面通知提醒过的版本（同一版本只提醒一次）。
    pub notified_version: String,
    /// 产生本次结果的更新清单地址，避免把本地测试源（file://）的缓存当成正式更新。
    pub source: String,
}

impl UpdateState {
    pub fn load(path: &Path) -> Self {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => return Self::default(),
        };
        Self {
            last_attempt: json_u64_field(&text, "last_attempt").unwrap_or(0),
            last_success: json_u64_field(&text, "last_success").unwrap_or(0),
            last_day: json_u64_field(&text, "last_day").unwrap_or(0),
            error: json_string_field(&text, "error").unwrap_or_default(),
            version: json_string_field(&text, "version").unwrap_or_default(),
            url: json_string_field(&text, "url").unwrap_or_default(),
            sha256: json_string_field(&text, "sha256").unwrap_or_default(),
            notes: json_string_field(&text, "notes").unwrap_or_default(),
            published_at: json_string_field(&text, "published_at").unwrap_or_default(),
            downloaded: json_string_field(&text, "downloaded").unwrap_or_default(),
            notified_version: json_string_field(&text, "notified_version").unwrap_or_default(),
            source: json_string_field(&text, "source").unwrap_or_default(),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = format!(
            "{{\"last_attempt\":{},\"last_success\":{},\"last_day\":{},\"error\":\"{}\",\"version\":\"{}\",\"url\":\"{}\",\"sha256\":\"{}\",\"notes\":\"{}\",\"published_at\":\"{}\",\"downloaded\":\"{}\",\"notified_version\":\"{}\",\"source\":\"{}\"}}\n",
            self.last_attempt,
            self.last_success,
            self.last_day,
            json_escape(&self.error),
            json_escape(&self.version),
            json_escape(&self.url),
            json_escape(&self.sha256),
            json_escape(&self.notes),
            json_escape(&self.published_at),
            json_escape(&self.downloaded),
            json_escape(&self.notified_version),
            json_escape(&self.source),
        );
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, body)?;
        fs::rename(&tmp, path)
    }

    /// 清空“发现新版本”信息（已是最新版或检查失败时）。
    pub fn clear_available(&mut self) {
        self.version.clear();
        self.url.clear();
        self.sha256.clear();
        self.notes.clear();
        self.published_at.clear();
        self.downloaded.clear();
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 环境变量是否禁止自动检查更新。
pub fn auto_check_disabled_by_env() -> bool {
    matches!(std::env::var(NO_UPDATE_CHECK_ENV).ok().as_deref(), Some("1") | Some("true") | Some("True"))
}

/// 后台自动检查是否到期：
/// - 配置关闭或环境变量禁用 -> 否；
/// - 从未检查 -> 是；
/// - 上次成功：每天最多一次（按 UTC 日界）；
/// - 上次失败：约 1 小时后重试。
pub fn auto_check_due(check_update: bool, state: &UpdateState, now: u64) -> bool {
    if !check_update || auto_check_disabled_by_env() {
        return false;
    }
    if state.last_attempt == 0 {
        return true;
    }
    if state.error.is_empty() {
        now / 86400 > state.last_day
    } else {
        now.saturating_sub(state.last_attempt) >= AUTO_RETRY_INTERVAL_SECS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flat_manifest() {
        let text = r#"{
            "version": "v0.2.0",
            "url": "https://example.com/rstype_0.2.0_amd64.deb",
            "sha256": "ABC123",
            "notes": "修复问题\n改进体验",
            "published_at": "2026-12-16T00:00:00Z",
            "arch": "AMD64",
            "channel": "stable"
        }"#;
        let m = parse_manifest(text).unwrap();
        assert_eq!(m.version, "0.2.0");
        assert_eq!(m.url, "https://example.com/rstype_0.2.0_amd64.deb");
        assert_eq!(m.sha256, "abc123");
        assert!(m.notes.contains("修复问题"));
        assert_eq!(m.arch, "amd64");
        assert_eq!(m.channel, "stable");
        let d = parse_manifest(r#"{"version":"0.3.0","distro":"Kylin"}"#).unwrap();
        assert_eq!(d.distro, "kylin");
        assert!(parse_manifest("{}").is_none());
        assert!(parse_manifest("not json").is_none());
    }

    #[test]
    fn compares_versions() {
        assert_eq!(compare_versions("0.2.0", "0.1.0"), Ordering::Greater);
        assert_eq!(compare_versions("v0.1.0", "0.1.0"), Ordering::Equal);
        assert_eq!(compare_versions("0.1.0", "0.1.1"), Ordering::Less);
        assert_eq!(compare_versions("0.10.0", "0.9.9"), Ordering::Greater);
        let m = parse_manifest(r#"{"version":"0.2.0"}"#).unwrap();
        assert!(evaluate("0.1.0", &m));
        assert!(!evaluate("0.2.0", &m));
    }

    #[test]
    fn state_roundtrip_and_rate_limit() {
        assert!(auto_check_due(true, &UpdateState::default(), 1_000));
        assert!(!auto_check_due(false, &UpdateState::default(), 1_000));

        let mut st = UpdateState {
            last_attempt: 1_000,
            last_success: 1_000,
            last_day: 1_000 / 86_400,
            ..Default::default()
        };
        // 同一天不再自动检查
        assert!(!auto_check_due(true, &st, 1_000 + 100));
        // 跨天后再检查
        assert!(auto_check_due(true, &st, (st.last_day + 1) * 86_400));

        // 失败后 1 小时内不重试，超过 1 小时重试
        st.error = "network".into();
        st.last_attempt = 10_000;
        assert!(!auto_check_due(true, &st, 10_000 + 1800));
        assert!(auto_check_due(true, &st, 10_000 + AUTO_RETRY_INTERVAL_SECS));

        // 状态文件读写（含换行与引号转义）
        let dir = std::env::temp_dir().join(format!("rstype-update-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("update-state.json");
        st.version = "0.2.0".into();
        st.notes = "修复 \"引号\"\n第二行".into();
        st.downloaded = "/tmp/a.deb".into();
        st.source = "https://example.com/update-amd64.json".into();
        st.save(&path).unwrap();
        let loaded = UpdateState::load(&path);
        assert_eq!(loaded.version, "0.2.0");
        assert_eq!(loaded.notes, "修复 \"引号\"\n第二行");
        assert_eq!(loaded.downloaded, "/tmp/a.deb");
        assert_eq!(loaded.notified_version, "");
        assert_eq!(loaded.source, "https://example.com/update-amd64.json");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn github_release_url() {
        assert_eq!(
            github_update_url("owner/RsType", "amd64"),
            "https://github.com/owner/RsType/releases/latest/download/update-amd64.json"
        );
        assert_eq!(
            github_update_url(" owner/RsType/ ", "arm64"),
            "https://github.com/owner/RsType/releases/latest/download/update-arm64.json"
        );
        assert!(github_update_url("", "amd64").is_empty());
        assert!(github_update_url("  ", "amd64").is_empty());
        // 按发行版选择：专用清单优先、通用兜底；空/all/any 只给通用
        assert_eq!(
            github_update_urls("owner/RsType", "amd64", "kylin"),
            vec![
                "https://github.com/owner/RsType/releases/latest/download/update-kylin-amd64.json".to_string(),
                "https://github.com/owner/RsType/releases/latest/download/update-amd64.json".to_string(),
            ]
        );
        assert_eq!(
            github_update_urls("owner/RsType", "arm64", " all "),
            vec!["https://github.com/owner/RsType/releases/latest/download/update-arm64.json".to_string()]
        );
        assert!(github_update_urls("", "amd64", "kylin").is_empty());
        // 通用基址（镜像/本地 file:// 调试）：同样优先专用清单、通用兜底
        assert_eq!(
            manifest_urls_from_base("file:///tmp/repo", "amd64", "ubuntu"),
            vec![
                "file:///tmp/repo/update-ubuntu-amd64.json".to_string(),
                "file:///tmp/repo/update-amd64.json".to_string(),
            ]
        );
        assert_eq!(
            manifest_urls_from_base("https://mirror.example/", "arm64", ""),
            vec!["https://mirror.example/update-arm64.json".to_string()]
        );
    }

    #[test]
    fn arch_and_filename_helpers() {
        let m = UpdateManifest { arch: "amd64".into(), ..Default::default() };
        assert!(manifest_matches_arch(&m, "amd64"));
        assert!(!manifest_matches_arch(&m, "arm64"));
        let all = UpdateManifest::default();
        assert!(manifest_matches_arch(&all, "anything"));
        // 发行版匹配与目标联合校验
        let kylin = crate::system_info::parse_os_release("ID=kylin\nID_LIKE=debian\nVERSION_ID=v10\n");
        let ubuntu = crate::system_info::parse_os_release("ID=ubuntu\nID_LIKE=debian\nVERSION_ID=24.04\n");
        let generic = UpdateManifest { arch: "amd64".into(), ..Default::default() };
        assert!(manifest_matches_target(&generic, "amd64", &kylin));
        let for_debian = UpdateManifest { arch: "amd64".into(), distro: "debian".into(), ..Default::default() };
        assert!(manifest_matches_distro(&for_debian, &kylin)); // ID_LIKE 兼容
        assert!(manifest_matches_distro(&for_debian, &ubuntu));
        let for_ubuntu = UpdateManifest { arch: "amd64".into(), distro: "ubuntu".into(), ..Default::default() };
        assert!(!manifest_matches_target(&for_ubuntu, "amd64", &kylin));
        assert!(manifest_matches_target(&for_ubuntu, "amd64", &ubuntu));
        let for_other_arch = UpdateManifest { arch: "arm64".into(), ..Default::default() };
        assert!(!manifest_matches_target(&for_other_arch, "amd64", &kylin));
        assert_eq!(package_filename("https://x/y/rstype_0.2.0_amd64.deb?x=1"), "rstype_0.2.0_amd64.deb");
        assert_eq!(package_filename("file:///tmp/../bad"), "bad");
        assert_eq!(package_filename("https://x/"), "rstype-update.deb");
        assert!(is_valid_sha256(&"a".repeat(64)));
        assert!(!is_valid_sha256("abc"));
    }
}
