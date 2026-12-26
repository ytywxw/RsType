//! BYOK（自带密钥）配置：OpenAI 兼容端点 / 模型 / 密钥，供翻译与 AI 润色共用。
//!
//! 存储位置：`$XDG_CONFIG_HOME/rstype/assist-byok.conf`（默认 `~/.config/rstype/`，权限 0600；
//! `RSTYPE_ASSIST_BYOK` 可覆盖路径，仅用于测试/高级场景）。写入使用 0600 临时文件 + 原子重命名；
//! 读取时若权限过宽（组或其他用户可读）直接拒绝，避免密钥泄露；任何状态输出只显示掩码提示。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// BYOK 配置默认路径。
pub fn default_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RSTYPE_ASSIST_BYOK").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    rstype_core::paths::config_dir().join("assist-byok.conf")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ByokConfig {
    /// OpenAI 兼容接口基址，例如 `https://api.example.com/v1`（末尾 `/` 会去掉）。
    pub base_url: String,
    /// 模型名，例如 `gpt-4o-mini`。
    pub model: String,
    /// 接口密钥（不写入任何日志/状态输出）。
    pub api_key: String,
    /// 单次请求超时（秒），5–120。
    pub timeout_secs: u64,
}

impl Default for ByokConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            timeout_secs: 30,
        }
    }
}

/// 校验配置：仅允许 http/https 基址、模型与密钥非空、超时范围合法。
pub fn validate(cfg: &ByokConfig) -> Result<(), String> {
    let url = cfg.base_url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("BYOK 端点应以 https://（或本机调试用 http://）开头".to_string());
    }
    if url.chars().any(|c| c.is_whitespace()) || url.contains('"') || url.contains('\\') {
        return Err("BYOK 端点包含非法空白或引号字符".to_string());
    }
    if cfg.model.trim().is_empty() {
        return Err("BYOK 模型名不能为空".to_string());
    }
    if cfg.model.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("BYOK 模型名不能包含空白或控制字符".to_string());
    }
    if cfg.api_key.trim().is_empty() {
        return Err("BYOK 密钥不能为空".to_string());
    }
    if cfg.api_key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("BYOK 密钥不能包含空白或控制字符".to_string());
    }
    if !(5..=120).contains(&cfg.timeout_secs) {
        return Err("BYOK 超时应在 5–120 秒之间".to_string());
    }
    Ok(())
}

/// 规范化（去首尾空白、端点去末尾 `/`）。
pub fn normalized(mut cfg: ByokConfig) -> ByokConfig {
    cfg.base_url = cfg.base_url.trim().trim_end_matches('/').to_string();
    cfg.model = cfg.model.trim().to_string();
    cfg.api_key = cfg.api_key.trim().to_string();
    cfg
}

/// 密钥掩码（只保留极少量首尾字符用于辨认，绝不回显完整密钥）。
pub fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "***".to_string();
    }
    let head: String = chars[..2].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

fn check_private(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(path).map_err(|e| format!("读取 BYOK 配置失败: {e}"))?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "BYOK 配置文件权限过宽（当前 {:o}，需 0600）：{}；可执行 chmod 600 修复",
                mode,
                path.display()
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 读取 BYOK 配置；文件不存在返回 `Ok(None)`。
pub fn load(path: &Path) -> Result<Option<ByokConfig>, String> {
    if !path.exists() {
        return Ok(None);
    }
    check_private(path)?;
    let text =
        fs::read_to_string(path).map_err(|e| format!("读取 BYOK 配置 {} 失败: {e}", path.display()))?;
    let mut out = ByokConfig::default();
    let mut seen_timeout = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "BaseUrl" => out.base_url = v.trim().to_string(),
            "Model" => out.model = v.trim().to_string(),
            "ApiKey" => out.api_key = v.trim().to_string(),
            "TimeoutSecs" => {
                if let Ok(n) = v.trim().parse::<u64>() {
                    out.timeout_secs = n;
                    seen_timeout = true;
                }
            }
            _ => {}
        }
    }
    if !seen_timeout {
        out.timeout_secs = 30;
    }
    let out = normalized(out);
    validate(&out).map_err(|e| format!("BYOK 配置无效（{}）: {e}", path.display()))?;
    Ok(Some(out))
}

/// 保存 BYOK 配置（0600，原子写入）。
pub fn save(path: &Path, cfg: &ByokConfig) -> Result<(), String> {
    let cfg = normalized(cfg.clone());
    validate(&cfg)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("conf.tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("写入 BYOK 临时文件失败: {e}"))?;
        writeln!(
            f,
            "# RsType 智能助手 BYOK 配置（0600；由 rstype-assist / 设置页维护）\nBaseUrl={}\nModel={}\nApiKey={}\nTimeoutSecs={}",
            cfg.base_url, cfg.model, cfg.api_key, cfg.timeout_secs
        )
        .map_err(|e| format!("写入 BYOK 配置失败: {e}"))?;
        f.sync_all().ok();
    }
    #[cfg(not(unix))]
    {
        fs::write(
            &tmp,
            format!(
                "# RsType 智能助手 BYOK 配置\nBaseUrl={}\nModel={}\nApiKey={}\nTimeoutSecs={}\n",
                cfg.base_url, cfg.model, cfg.api_key, cfg.timeout_secs
            ),
        )
        .map_err(|e| format!("写入 BYOK 配置失败: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("保存 BYOK 配置失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置 BYOK 配置权限失败: {e}"))?;
    }
    Ok(())
}

/// 清除 BYOK 配置；不存在视为成功。
pub fn clear(path: &Path) -> Result<bool, String> {
    if path.exists() {
        fs::remove_file(path).map_err(|e| format!("删除 BYOK 配置失败: {e}"))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rstype-assist-byok-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn save_load_roundtrip_and_mode_0600() {
        let dir = tmp_dir("rt");
        let path = dir.join("assist-byok.conf");
        let cfg = ByokConfig {
            base_url: "https://api.example.com/v1/".to_string(),
            model: "test-model".to_string(),
            api_key: "sk-secret-12345678".to_string(),
            timeout_secs: 45,
        };
        save(&path, &cfg).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "BYOK 配置必须 0600");
        }
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(loaded.base_url, "https://api.example.com/v1");
        assert_eq!(loaded.model, "test-model");
        assert_eq!(loaded.api_key, "sk-secret-12345678");
        assert_eq!(loaded.timeout_secs, 45);
        assert_eq!(mask_key(&loaded.api_key), "sk…5678");
        assert!(!mask_key(&loaded.api_key).contains("secret"));
        assert_eq!(mask_key("short"), "***");
        assert!(clear(&path).unwrap());
        assert!(!clear(&path).unwrap());
        assert!(load(&path).unwrap().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_loose_permissions_and_invalid_fields() {
        let dir = tmp_dir("perm");
        let path = dir.join("assist-byok.conf");
        let cfg = ByokConfig {
            base_url: "https://api.example.com/v1".to_string(),
            model: "m".to_string(),
            api_key: "sk-1234567890".to_string(),
            timeout_secs: 30,
        };
        save(&path, &cfg).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            let err = load(&path).unwrap_err();
            assert!(err.contains("0600"), "err={err}");
            assert!(!err.contains("sk-1234567890"), "错误信息不得含密钥");
        }
        assert!(validate(&ByokConfig {
            base_url: "ftp://x".to_string(),
            ..cfg.clone()
        })
        .is_err());
        assert!(validate(&ByokConfig {
            base_url: "https://a b".to_string(),
            ..cfg.clone()
        })
        .is_err());
        assert!(validate(&ByokConfig {
            api_key: " ".to_string(),
            ..cfg.clone()
        })
        .is_err());
        assert!(validate(&ByokConfig {
            timeout_secs: 999,
            ..cfg.clone()
        })
        .is_err());
        assert!(validate(&ByokConfig {
            model: "a\nb".to_string(),
            ..cfg.clone()
        })
        .is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
