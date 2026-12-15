//! 软件更新检查（只检查、不自动下载/安装；默认关闭，受单机模式约束）。
//!
//! 更新源返回一个扁平 JSON 清单（`update.json`），字段：
//! `version`（如 "0.2.0"）、`url`（安装包/发布页地址，可选）、`sha256`（可选）、
//! `notes`（可选）、`published_at`（可选）。完整安全方案见 `docs/自动更新方案.md`。

use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct UpdateManifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub notes: String,
    pub published_at: String,
}

/// 极简扁平 JSON 字符串字段解析（不引入第三方依赖）。
fn json_string_field(text: &str, key: &str) -> Option<String> {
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

pub fn parse_manifest(text: &str) -> Option<UpdateManifest> {
    let version = json_string_field(text, "version")?.trim().trim_start_matches('v').to_string();
    if version.is_empty() {
        return None;
    }
    Some(UpdateManifest {
        version,
        url: json_string_field(text, "url").unwrap_or_default(),
        sha256: json_string_field(text, "sha256").unwrap_or_default(),
        notes: json_string_field(text, "notes").unwrap_or_default(),
        published_at: json_string_field(text, "published_at").unwrap_or_default(),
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

/// 评估更新结果：(是否有新版本, manifest)。
pub fn evaluate(current: &str, manifest: &UpdateManifest) -> bool {
    compare_versions(&manifest.version, current) == Ordering::Greater
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flat_manifest() {
        let text = r#"{
            "version": "v0.2.0",
            "url": "https://example.com/rstype_0.2.0_amd64.deb",
            "sha256": "abc123",
            "notes": "修复问题\n改进体验",
            "published_at": "2026-12-16T00:00:00Z"
        }"#;
        let m = parse_manifest(text).unwrap();
        assert_eq!(m.version, "0.2.0");
        assert_eq!(m.url, "https://example.com/rstype_0.2.0_amd64.deb");
        assert_eq!(m.sha256, "abc123");
        assert!(m.notes.contains("修复问题"));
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
}
