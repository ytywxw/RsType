//! 内置运行时适配（语音识别 / 本地翻译共用）：把模型清单或配置中声明的运行时
//! 描述符（命令 + 参数模板）安全展开为 argv，不经过 shell。
//!
//! 运行时描述符 JSON：
//! `{"command":"/abs/path/runtime","args":["--model","{model_dir}","{wav}"]}`
//! - 语音占位符：`{model_dir}`、`{wav}`；
//! - 本地翻译占位符：`{model_dir}`、`{target}`、`{tone}`（原文仍经 stdin 传入）。
//! 命令必须是绝对路径可执行文件，或在 `PATH` 中的命令名；参数中的未知占位符会被拒绝。

use std::path::{Path, PathBuf};

use crate::json::{self, Json};

/// 语音识别运行时允许的占位符。
pub const VOICE_PLACEHOLDERS: &[&str] = &["model_dir", "wav"];
/// 本地翻译运行时允许的占位符。
pub const TRANSLATE_PLACEHOLDERS: &[&str] = &["model_dir", "target", "tone"];

/// 运行时描述符：命令 + 参数模板。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSpec {
    pub command: String,
    pub args: Vec<String>,
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(path) {
            Ok(m) => m.is_file() && m.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// 解析运行时命令：绝对路径（或含 `/` 的路径）需存在且可执行；裸命令名在 PATH 中查找。
pub fn resolve_executable(cmd: &str) -> Option<PathBuf> {
    let c = cmd.trim();
    if c.is_empty() || c.chars().any(|ch| ch.is_control()) {
        return None;
    }
    if c.contains('/') {
        let p = Path::new(c);
        if !p.is_absolute() {
            return None;
        }
        return if p.is_file() && is_executable(p) {
            Some(p.to_path_buf())
        } else {
            None
        };
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let cand = dir.join(c);
        if cand.is_file() && is_executable(&cand) {
            return Some(cand);
        }
    }
    None
}

fn check_placeholders(arg: &str, allowed: &[&str]) -> Result<(), String> {
    let bytes = arg.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let Some(rel_end) = arg[i + 1..].find('}') else {
                return Err(format!("运行时参数存在未闭合的占位符：{arg}"));
            };
            let end = i + 1 + rel_end;
            let token = &arg[i + 1..end];
            if token.is_empty()
                || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || !allowed.contains(&token)
            {
                return Err(format!(
                    "运行时参数包含不支持的占位符 {{{token}}}（可用：{}）",
                    allowed
                        .iter()
                        .map(|k| format!("{{{k}}}"))
                        .collect::<Vec<_>>()
                        .join("、")
                ));
            }
            i = end + 1;
        } else if bytes[i] == b'}' {
            return Err(format!("运行时参数存在多余的 }}：{arg}"));
        } else {
            i += 1;
        }
    }
    Ok(())
}

impl RuntimeSpec {
    /// 解析并校验运行时描述符 JSON（`allowed` 为该模块允许的占位符集合）。
    pub fn parse(text: &str, allowed: &[&str]) -> Result<Self, String> {
        let root = json::parse(text.trim())
            .map_err(|e| format!("运行时描述符 JSON 无法解析: {e}"))?;
        if !matches!(root, Json::Obj(_)) {
            return Err("运行时描述符应为 JSON 对象（含 command 与 args）".to_string());
        }
        let command = root
            .get("command")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "运行时描述符缺少 command".to_string())?;
        let mut args: Vec<String> = Vec::new();
        if let Some(v) = root.get("args") {
            if !matches!(v, Json::Null) {
                let arr = v
                    .as_array()
                    .ok_or_else(|| "运行时描述符的 args 应为字符串数组".to_string())?;
                for item in arr {
                    let s = item
                        .as_str()
                        .ok_or_else(|| "运行时描述符的 args 应为字符串数组".to_string())?;
                    args.push(s.to_string());
                }
            }
        }
        let spec = RuntimeSpec { command, args };
        spec.validate(allowed)?;
        Ok(spec)
    }

    /// 校验命令可用与占位符合法。
    pub fn validate(&self, allowed: &[&str]) -> Result<(), String> {
        let c = self.command.trim();
        if c.is_empty() {
            return Err("运行时命令不能为空".to_string());
        }
        if c.chars().any(|ch| ch.is_control()) {
            return Err("运行时命令包含非法控制字符".to_string());
        }
        if resolve_executable(c).is_none() {
            return Err(format!(
                "运行时命令不存在或不可执行（需绝对路径或 PATH 中的命令名）: {c}"
            ));
        }
        for a in &self.args {
            if a.chars().any(|ch| ch.is_control()) {
                return Err("运行时参数包含非法控制字符".to_string());
            }
            check_placeholders(a, allowed)?;
        }
        Ok(())
    }

    /// 序列化为单行 JSON（用于写入配置文件与模型清单）。
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"command\":");
        out.push_str(&json::escape_string(&self.command));
        out.push_str(",\"args\":[");
        for (i, a) in self.args.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&json::escape_string(a));
        }
        out.push_str("]}");
        out
    }

    /// 展开参数模板（只替换已知占位符；调用前应已 validate）。
    pub fn render_args(&self, vars: &[(&str, &str)]) -> Vec<String> {
        self.args
            .iter()
            .map(|a| {
                let mut s = a.clone();
                for (k, v) in vars {
                    s = s.replace(&format!("{{{k}}}"), v);
                }
                s
            })
            .collect()
    }

    /// 人可读摘要（状态输出/设置页提示用；不含敏感内容）。
    pub fn label(&self) -> String {
        if self.args.is_empty() {
            self.command.clone()
        } else {
            format!("{} {}", self.command, self.args.join(" "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rstype-assist-rt-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn script(dir: &Path, name: &str) -> String {
        let p = dir.join(name);
        fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        p.display().to_string()
    }

    #[test]
    fn runtime_spec_parses_validates_and_renders() {
        let dir = tmp_dir("spec");
        let cmd = script(&dir, "run.sh");
        let raw = format!(
            "{{\"command\":{},\"args\":[\"--model\",\"{{model_dir}}\",\"--audio={{wav}}\"]}}",
            json::escape_string(&cmd)
        );
        let spec = RuntimeSpec::parse(&raw, VOICE_PLACEHOLDERS).unwrap();
        assert_eq!(spec.command, cmd);
        assert_eq!(spec.args.len(), 3);
        let rendered = spec.render_args(&[("model_dir", "/m/d"), ("wav", "/tmp/a.wav")]);
        assert_eq!(rendered, ["--model", "/m/d", "--audio=/tmp/a.wav"]);
        // 往返 JSON
        let again = RuntimeSpec::parse(&spec.to_json(), VOICE_PLACEHOLDERS).unwrap();
        assert_eq!(again, spec);
        // 模块占位符限定：voice 不允许 {target}
        let bad_ph = format!(
            "{{\"command\":{},\"args\":[\"{{target}}\"]}}",
            json::escape_string(&cmd)
        );
        let err = RuntimeSpec::parse(&bad_ph, VOICE_PLACEHOLDERS).unwrap_err();
        assert!(err.contains("不支持的占位符"), "{err}");
        assert!(RuntimeSpec::parse(&bad_ph, TRANSLATE_PLACEHOLDERS).is_ok());
        // 非法命令/缺字段/未闭合占位符拒绝
        assert!(RuntimeSpec::parse("{}", VOICE_PLACEHOLDERS).is_err());
        assert!(RuntimeSpec::parse("[]", VOICE_PLACEHOLDERS).is_err());
        let bad_cmd = format!(
            "{{\"command\":{},\"args\":[]}}",
            json::escape_string(&dir.join("missing").display().to_string())
        );
        assert!(RuntimeSpec::parse(&bad_cmd, VOICE_PLACEHOLDERS).is_err());
        let bad_arg = format!(
            "{{\"command\":{},\"args\":[\"--x={{model_dir\"]}}",
            json::escape_string(&cmd)
        );
        assert!(RuntimeSpec::parse(&bad_arg, VOICE_PLACEHOLDERS).is_err());
        // PATH 中的裸命令名也可解析（如 sh）
        let bare = "{\"command\":\"sh\",\"args\":[\"-c\",\"true\"]}";
        assert!(RuntimeSpec::parse(bare, VOICE_PLACEHOLDERS).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
