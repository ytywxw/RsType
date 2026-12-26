//! 内置智能助手服务后端：模块状态、翻译（中↔英，供输入框/候选条「译」模式调用）与
//! AI 润色（仅用于语音转文字后的整理：去口水话/语气词、补标点与分段）。
//!
//! 安全边界：
//! - 所有模块默认关闭；`translate`/`polish` 在未启用或未记录同意时直接报错，不读取 BYOK、
//!   不启动 curl、不联网；语音模块（AM-02）本轮仅保留状态与配置键，识别尚未实现。
//! - BYOK 请求通过系统 `curl`（`--config` 临时 0600 文件传端点/密钥/请求体）发送到 OpenAI
//!   兼容的 `/chat/completions`；临时文件用后即删，密钥不进入命令行参数、日志或输出。
//! - 不记录正文、不落盘历史；结果仅返回给调用方（CLI 打印到标准输出）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use rstype_config::{Config, TranslateBackend, TranslateTarget};

use crate::byok::{self, ByokConfig};
use crate::json;

/// 单次输入最大字符数（与规划一致：2000 字符上限）。
pub const MAX_INPUT_CHARS: usize = 2000;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Module {
    Voice,
    Translate,
    Polish,
}

impl Module {
    pub fn from_id(s: &str) -> Option<Module> {
        match s.trim().to_ascii_lowercase().as_str() {
            "voice" => Some(Module::Voice),
            "translate" => Some(Module::Translate),
            "polish" => Some(Module::Polish),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Module::Voice => "voice",
            Module::Translate => "translate",
            Module::Polish => "polish",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Module::Voice => "语音转文字",
            Module::Translate => "翻译（互译）",
            Module::Polish => "AI 润色（语音整理）",
        }
    }

    pub fn enabled(self, cfg: &Config) -> bool {
        match self {
            Module::Voice => cfg.assist_voice_enabled,
            Module::Translate => cfg.assist_translate_enabled,
            Module::Polish => cfg.assist_polish_enabled,
        }
    }

    pub fn consented(self, cfg: &Config) -> bool {
        match self {
            Module::Voice => cfg.assist_voice_consent,
            Module::Translate => cfg.assist_translate_consent,
            Module::Polish => cfg.assist_polish_consent,
        }
    }

    pub fn set_enabled(self, cfg: &mut Config, v: bool) {
        match self {
            Module::Voice => cfg.assist_voice_enabled = v,
            Module::Translate => cfg.assist_translate_enabled = v,
            Module::Polish => cfg.assist_polish_enabled = v,
        }
    }

    pub fn set_consent(self, cfg: &mut Config, v: bool) {
        match self {
            Module::Voice => cfg.assist_voice_consent = v,
            Module::Translate => cfg.assist_translate_consent = v,
            Module::Polish => cfg.assist_polish_consent = v,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub enabled: bool,
    pub consented: bool,
    pub available: bool,
    pub detail: String,
}

/// 三个模块的当前状态（默认关闭；未启用/未同意/未配置后端时 available=false）。
/// 翻译后端为本地翻译器时按本地配置判断可用性；语音与 AI 润色不受影响。
pub fn module_statuses(cfg: &Config, byok_configured: bool) -> Vec<ModuleStatus> {
    let local_ready = crate::local_translate::load(&crate::local_translate::default_config_path())
        .ok()
        .flatten()
        .map(|v| crate::local_translate::config_usable(&v).0)
        .unwrap_or(false);
    module_statuses_with(cfg, byok_configured, local_ready)
}

/// 同 [`module_statuses`]，但显式传入本地翻译配置是否可用（便于测试与状态汇总）。
pub fn module_statuses_with(
    cfg: &Config,
    byok_configured: bool,
    local_translate_ready: bool,
) -> Vec<ModuleStatus> {
    let mut out = Vec::new();
    for m in [Module::Voice, Module::Translate, Module::Polish] {
        let enabled = m.enabled(cfg);
        let consented = m.consented(cfg);
        let (available, detail): (bool, String) = match m {
            Module::Voice => crate::voice::module_available(cfg),
            Module::Translate => {
                let local = cfg.assist_translate_backend == TranslateBackend::Local;
                if !consented {
                    (false, "默认关闭；开启前需确认同意（输入框/候选条内「译」模式）".to_string())
                } else if !enabled {
                    (false, "已记录同意但未开启（默认关闭）".to_string())
                } else if local && !local_translate_ready {
                    (false, "已开启但尚未配置可用的本地翻译器与模型目录".to_string())
                } else if !local && !byok_configured {
                    (false, "已开启但尚未配置 BYOK（端点/模型/密钥）".to_string())
                } else if local {
                    (true, "可用（输入框/候选条内「译」模式；本地离线翻译，不联网）".to_string())
                } else {
                    (true, "可用（输入框/候选条内「译」模式，停顿后显式翻译才联网）".to_string())
                }
            }
            Module::Polish => {
                if !consented {
                    (false, "默认关闭；开启后每次语音转文字识别完成自动整理（去口水话/补标点）".to_string())
                } else if !enabled {
                    (false, "已记录同意但未开启（默认关闭）".to_string())
                } else if !byok_configured {
                    (false, "已开启但尚未配置 BYOK（端点/模型/密钥）".to_string())
                } else {
                    (true, "可用（语音转文字识别完成后自动整理，去口水话/补标点）".to_string())
                }
            }
        };
        out.push(ModuleStatus {
            id: m.id(),
            name: m.name(),
            enabled,
            consented,
            available,
            detail,
        });
    }
    out
}

/// 启用模块：默认要求已有同意记录或本次显式确认（`--consent`）。
/// 语音转文字需先配置可用的本地识别器与模型（离线导入），未配置时拒绝启用；
/// 翻译/语音整理需 BYOK（与 `service::translate/polish` 的运行时校验一致）。
pub fn enable_module(
    cfg: &mut Config,
    m: Module,
    grant_consent: bool,
) -> Result<(), String> {
    if m == Module::Voice {
        if !m.consented(cfg) && !grant_consent {
            return Err(
                "开启语音转文字前需确认同意（本地离线识别，录音不上传、仅识别后本机处理；请加 --consent 记录同意）"
                    .to_string(),
            );
        }
        let v = crate::voice::load(&crate::voice::default_config_path())?;
        match v {
            Some(v) if crate::voice::config_usable(&v) => {}
            _ => {
                return Err(
                    "请先配置可用的本地语音识别器并离线导入或在线下载模型（rstype-assist voice configure/import-model/download-model）"
                        .to_string(),
                )
            }
        }
        if grant_consent {
            m.set_consent(cfg, true);
        }
        m.set_enabled(cfg, true);
        return Ok(());
    }
    if !m.consented(cfg) && !grant_consent {
        if m == Module::Translate && cfg.assist_translate_backend == TranslateBackend::Local {
            return Err(
                "开启翻译前需确认同意（当前为本地翻译器：本机离线翻译、不联网，仅在显式翻译时把原文交给本地程序；请加 --consent 记录同意）"
                    .to_string(),
            );
        }
        return Err(format!(
            "开启{}前需确认同意（会向你在 BYOK 配置的接口发送所选文本；请加 --consent 记录同意）",
            m.name()
        ));
    }
    if grant_consent {
        m.set_consent(cfg, true);
    }
    m.set_enabled(cfg, true);
    Ok(())
}

/// 停用模块（保留同意记录，不清除 BYOK 与配置）。
pub fn disable_module(cfg: &mut Config, m: Module) {
    m.set_enabled(cfg, false);
}

pub fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff)
}

fn check_text(text: &str) -> Result<&str, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("输入文本为空".to_string());
    }
    let n = t.chars().count();
    if n > MAX_INPUT_CHARS {
        return Err(format!(
            "输入文本过长（{n} 字，上限 {MAX_INPUT_CHARS} 字）"
        ));
    }
    Ok(t)
}

/// 默认 curl 路径：`RSTYPE_ASSIST_CURL` 可覆盖（测试/自定义环境）。
pub fn curl_bin() -> String {
    std::env::var("RSTYPE_ASSIST_CURL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "curl".to_string())
}

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn curl_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn write_private_temp(tag: &str, content: &str) -> Result<TempFile, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "rstype-assist-{tag}-{}-{nanos}.conf",
        std::process::id()
    ));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&path)
        .map_err(|e| format!("创建临时配置文件失败: {e}"))?;
    let guard = TempFile(path);
    f.write_all(content.as_bytes())
        .map_err(|e| format!("写入临时配置文件失败: {e}"))?;
    f.sync_all().ok();
    Ok(guard)
}

/// 调用 OpenAI 兼容 `/chat/completions` 并返回第一条文本内容。
pub fn chat_completion(
    byok: &ByokConfig,
    system: &str,
    user: &str,
    curl: &str,
) -> Result<String, String> {
    byok::validate(byok)?;
    let endpoint = format!(
        "{}/chat/completions",
        byok.base_url.trim().trim_end_matches('/')
    );
    let body = format!(
        r#"{{"model":{},"temperature":0.2,"stream":false,"messages":[{{"role":"system","content":{}}},{{"role":"user","content":{}}}]}}"#,
        json::escape_string(byok.model.trim()),
        json::escape_string(system),
        json::escape_string(user),
    );
    let conf = format!(
        "url = \"{}\"\nheader = \"Authorization: Bearer {}\"\nheader = \"Content-Type: application/json\"\ndata = \"{}\"\n",
        curl_quote(&endpoint),
        curl_quote(byok.api_key.trim()),
        curl_quote(&body)
    );
    let tmp = write_private_temp("req", &conf)?;
    let timeout = byok.timeout_secs.to_string();
    let output = Command::new(curl)
        .arg("--config")
        .arg(&tmp.0)
        .args([
            "--silent",
            "--show-error",
            "--proto",
            "=http,https",
            "--max-time",
            &timeout,
            "--write-out",
            "\n%{http_code}",
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "无法启动 {curl}（翻译/AI 润色需要系统 curl 发起 HTTPS 请求）: {e}"
            )
        })?;
    drop(tmp);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let (body_text, code) = match stdout.rfind('\n') {
        Some(pos) => (
            &stdout[..pos],
            stdout[pos + 1..].trim().parse::<u16>().ok(),
        ),
        None => (stdout.as_str(), None),
    };
    if !output.status.success() {
        // curl 自身失败（超时/连接失败），输出错误码与截断后的 stderr（不含请求头/密钥）
        let detail = if stderr.is_empty() {
            "curl 请求失败".to_string()
        } else {
            stderr.chars().take(200).collect()
        };
        return Err(format!("接口请求失败：{detail}"));
    }
    match code {
        Some(200) => {
            let content = json::extract_chat_content(body_text)?;
            let trimmed = content.trim().to_string();
            if trimmed.is_empty() {
                return Err("接口返回空内容".to_string());
            }
            Ok(trimmed)
        }
        Some(c) => {
            let detail = match json::parse(body_text)
                .ok()
                .and_then(|j| {
                    j.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .map(|s| s.to_string())
                }) {
                Some(msg) => msg.chars().take(200).collect::<String>(),
                None => body_text.chars().take(200).collect::<String>(),
            };
            Err(format!("接口请求失败（HTTP {c}）：{detail}"))
        }
        None => Err("接口返回状态异常（无法解析 HTTP 状态码）".to_string()),
    }
}

/// 翻译（中→英 / 非中文→中）：仅在开启且记录同意后发送；SQL/密钥等不落盘。
pub fn translate(
    text: &str,
    cfg: &Config,
    byok_path: &Path,
    curl: &str,
) -> Result<String, String> {
    if !cfg.assist_translate_enabled || !cfg.assist_translate_consent {
        return Err(
            "翻译未启用：默认关闭；请先配置 BYOK 并显式开启（需确认同意）".to_string(),
        );
    }
    let text = check_text(text)?;
    let byok = byok::load(byok_path)?
        .ok_or_else(|| "尚未配置 BYOK：请先运行 rstype-assist byok set".to_string())?;
    let to_en = match cfg.assist_translate_target {
        TranslateTarget::Auto => text.chars().any(is_cjk),
        TranslateTarget::English => true,
        TranslateTarget::Chinese => false,
    };
    let base = if to_en {
        "你是翻译助手。将用户给出的文本翻译成英文，只输出译文，不要解释。"
    } else {
        "你是翻译助手。将用户给出的文本翻译成简体中文，只输出译文，不要解释。"
    };
    let tone = if cfg.assist_translate_formal {
        "请使用正式、得体的书面语气。"
    } else {
        "请保持自然、流畅的语气。"
    };
    let system = format!("{base}{tone}");
    chat_completion(&byok, &system, text, curl)
}

/// 按配置选择翻译后端：`AssistTranslateBackend=Local` 时调用本地翻译器（离线、不读 BYOK、
/// 不启动 curl）；默认 `Byok` 时与 [`translate`] 一致。
pub fn translate_with(
    text: &str,
    cfg: &Config,
    byok_path: &Path,
    local_path: &Path,
    curl: &str,
) -> Result<String, String> {
    if cfg.assist_translate_backend == TranslateBackend::Local {
        if !cfg.assist_translate_enabled || !cfg.assist_translate_consent {
            return Err(
                "翻译未启用：默认关闭；请先配置本地翻译器与模型并显式开启（需确认同意）".to_string(),
            );
        }
        let text = check_text(text)?;
        let local = crate::local_translate::load(local_path)?
            .ok_or_else(|| {
                "尚未配置本地翻译器：请先运行 rstype-assist translate-local configure".to_string()
            })?;
        crate::local_translate::translate(text, cfg, &local)
    } else {
        translate(text, cfg, byok_path, curl)
    }
}

/// AI 润色（仅用于语音转文字后的整理）：去口水话/语气词/重复与明显口误，补标点与分段；
/// 不做问答/聊天，不扩写、不总结，不添加原文没有的信息。
pub fn polish(
    text: &str,
    cfg: &Config,
    byok_path: &Path,
    curl: &str,
) -> Result<String, String> {
    if !cfg.assist_polish_enabled || !cfg.assist_polish_consent {
        return Err(
            "AI 润色未启用：默认关闭；请先配置 BYOK 并显式开启（需确认同意）".to_string(),
        );
    }
    let text = check_text(text)?;
    let byok = byok::load(byok_path)?
        .ok_or_else(|| "尚未配置 BYOK：请先运行 rstype-assist byok set".to_string())?;
    let system = "你是语音转文字的整理助手，只对语音识别结果做清理，不回答问题，不添加解释，\
只输出整理后的文本。要求：删除口水话、语气词与口头禅（如「嗯、啊、呃、那个、然后、就是说」）、\
重复词和明显口误；合理补充标点与自然分段；保留原意、事实、数字与专有名词；不扩写、不总结、不问答。";
    chat_completion(&byok, &system, text, curl)
}

/// 语音转文字完成后按开关自动整理：仅当 AI 润色已开启且已确认同意时返回 Some(结果)；
/// 关闭时返回 None（不读 BYOK、不启 curl）。供语音模块（AM-02）在识别完成后自动调用。
pub fn auto_polish_voice_transcript(
    text: &str,
    cfg: &Config,
    byok_path: &Path,
    curl: &str,
) -> Option<Result<String, String>> {
    if !cfg.assist_polish_enabled || !cfg.assist_polish_consent {
        return None;
    }
    Some(polish(text, cfg, byok_path, curl))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rstype-assist-svc-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn enabled_cfg(translate: bool, polish: bool) -> Config {
        let mut c = Config::default();
        c.assist_translate_enabled = translate;
        c.assist_translate_consent = translate;
        c.assist_polish_enabled = polish;
        c.assist_polish_consent = polish;
        c
    }

    fn write_byok(dir: &Path) -> PathBuf {
        let p = dir.join("assist-byok.conf");
        byok::save(
            &p,
            &ByokConfig {
                base_url: "https://api.example.test/v1".to_string(),
                model: "demo-model".to_string(),
                api_key: "sk-test-secret-9876".to_string(),
                timeout_secs: 12,
            },
        )
        .unwrap();
        p
    }

    /// 生成一个假的 curl：把 --config 文件拷贝到 log，然后输出固定响应与状态码。
    fn fake_curl(dir: &Path, content: &str, http: u16) -> (String, PathBuf) {
        let log = dir.join("curl-config.log");
        let script = dir.join("fake-curl.sh");
        let resp = if http == 200 {
            format!(
                "{{\"choices\":[{{\"message\":{{\"content\":{}}}}}]}}",
                json::escape_string(content)
            )
        } else {
            "{\"error\":{\"message\":\"bad credentials\"}}".to_string()
        };
        let text = format!(
            "#!/bin/sh\ncfg=\"\"\nprev=\"\"\nfor a in \"$@\"; do\n  if [ \"$prev\" = \"--config\" ]; then cfg=\"$a\"; fi\n  prev=\"$a\"\ndone\ncp \"$cfg\" \"{}\" 2>/dev/null || true\ncat <<'EOF'\n{}\nEOF\nprintf '\\n{}'\n",
            log.display(),
            resp,
            http
        );
        fs::write(&script, text).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        (script.to_string_lossy().to_string(), log)
    }

    #[test]
    fn disabled_modules_never_call_curl_or_read_byok() {
        let dir = tmp_dir("disabled");
        let cfg = Config::default();
        assert!(!cfg.assist_translate_enabled && !cfg.assist_polish_enabled);
        let (script, log) = fake_curl(&dir, "X", 200);
        let byok_path = dir.join("no-such-byok.conf");
        let e1 = translate("你好", &cfg, &byok_path, &script).unwrap_err();
        assert!(e1.contains("翻译未启用"), "{e1}");
        let e2 = polish("你好", &cfg, &byok_path, &script).unwrap_err();
        assert!(e2.contains("AI 润色未启用"), "{e2}");
        assert!(!log.exists(), "未启用时不得启动 curl");
        // 缺同意同样拦截
        let mut c = Config::default();
        c.assist_translate_enabled = true;
        let e3 = translate("你好", &c, &byok_path, &script).unwrap_err();
        assert!(e3.contains("翻译未启用"), "{e3}");
        assert!(!log.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn translate_sends_request_without_key_in_argv_or_output() {
        let dir = tmp_dir("translate");
        let cfg = enabled_cfg(true, false);
        let byok_path = write_byok(&dir);
        let (script, log) = fake_curl(&dir, "Hello world", 200);
        let out = translate("你好，世界", &cfg, &byok_path, &script).unwrap();
        assert_eq!(out, "Hello world");
        let sent = fs::read_to_string(&log).unwrap();
        assert!(sent.contains("url = \"https://api.example.test/v1/chat/completions\""));
        assert!(sent.contains("Authorization: Bearer sk-test-secret-9876"));
        assert!(sent.contains("翻译成英文"), "应识别中文→英文: {sent}");
        assert!(sent.contains("你好，世界"), "请求体应包含原文: {sent}");
        assert!(sent.contains("demo-model"));
        // 非中文文本 → 译成中文提示
        let (script2, log2) = fake_curl(&dir, "你好世界", 200);
        let out2 = translate("Hello world", &cfg, &byok_path, &script2).unwrap();
        assert_eq!(out2, "你好世界");
        assert!(fs::read_to_string(&log2).unwrap().contains("翻译成简体中文"));
        // 目标语言与语气配置（默认 Auto/Natural；强制目标/正式语气改变提示词）
        let mut forced_zh = cfg.clone();
        forced_zh.assist_translate_target = TranslateTarget::Chinese;
        let (script3, log3) = fake_curl(&dir, "你好", 200);
        translate("你好，世界", &forced_zh, &byok_path, &script3).unwrap();
        let sent3 = fs::read_to_string(&log3).unwrap();
        assert!(sent3.contains("翻译成简体中文") && !sent3.contains("翻译成英文"), "{sent3}");
        assert!(sent3.contains("自然、流畅"), "{sent3}");
        let mut forced_en = cfg.clone();
        forced_en.assist_translate_target = TranslateTarget::English;
        forced_en.assist_translate_formal = true;
        let (script4, log4) = fake_curl(&dir, "Hello", 200);
        translate("你好", &forced_en, &byok_path, &script4).unwrap();
        let sent4 = fs::read_to_string(&log4).unwrap();
        assert!(sent4.contains("翻译成英文") && sent4.contains("正式、得体"), "{sent4}");
        assert_eq!(sent4.matches("翻译成").count(), 1, "只出现一个目标语言: {sent4}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn polish_voice_cleanup_and_http_error_handling() {
        let dir = tmp_dir("polish");
        let cfg = enabled_cfg(false, true);
        let byok_path = write_byok(&dir);
        let (script, log) = fake_curl(&dir, "整理后的文本", 200);
        let out = polish("嗯那个我们明天见吧", &cfg, &byok_path, &script).unwrap();
        assert_eq!(out, "整理后的文本");
        let sent = fs::read_to_string(&log).unwrap();
        assert!(sent.contains("语音转文字"), "应声明语音整理场景: {sent}");
        assert!(sent.contains("口水话") && sent.contains("语气词"), "应要求去掉口水话/语气词: {sent}");
        assert!(sent.contains("标点"), "应要求补标点: {sent}");
        assert!(sent.contains("不回答问题"), "应声明不做问答: {sent}");
        assert!(sent.contains("嗯那个我们明天见吧"), "应包含原语音转写文本");
        let (script_fail, _) = fake_curl(&dir, "", 401);
        let err = polish("原文", &cfg, &byok_path, &script_fail).unwrap_err();
        assert!(err.contains("HTTP 401"), "{err}");
        assert!(err.contains("bad credentials"), "{err}");
        assert!(!err.contains("sk-test-secret-9876"), "错误信息不得包含密钥: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_voice_polish_only_when_switch_on() {
        let dir = tmp_dir("auto-polish");
        let byok_path = write_byok(&dir);
        let (script, log) = fake_curl(&dir, "整理结果", 200);
        let off = Config::default();
        assert!(auto_polish_voice_transcript("嗯那个你好", &off, &byok_path, &script).is_none());
        assert!(!log.exists(), "关闭时不得启动 curl");
        let on = enabled_cfg(false, true);
        let out = auto_polish_voice_transcript("嗯那个你好", &on, &byok_path, &script)
            .expect("开启后应自动整理")
            .unwrap();
        assert_eq!(out, "整理结果");
        let sent = fs::read_to_string(&log).unwrap();
        assert!(sent.contains("语音转文字") && sent.contains("嗯那个你好"), "{sent}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn input_length_limits() {
        let dir = tmp_dir("limits");
        let cfg = enabled_cfg(true, true);
        let byok_path = write_byok(&dir);
        let (script, log) = fake_curl(&dir, "ok", 200);
        let long: String = "字".repeat(MAX_INPUT_CHARS + 1);
        let err = translate(&long, &cfg, &byok_path, &script).unwrap_err();
        assert!(err.contains("过长"), "{err}");
        let err = polish(&long, &cfg, &byok_path, &script).unwrap_err();
        assert!(err.contains("过长"), "{err}");
        assert!(!log.exists());
        assert!(translate("   ", &cfg, &byok_path, &script).unwrap_err().contains("为空"));
        assert!(polish("   ", &cfg, &byok_path, &script).unwrap_err().contains("为空"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn translate_with_local_backend_does_not_touch_byok_or_curl() {
        let dir = tmp_dir("local-backend");
        let log = dir.join("calls.log");
        let tr = dir.join("tr.sh");
        fs::write(
            &tr,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\ncat > \"{}.stdin\"\nprintf 'LOCAL_OUT'\n",
                log.display(),
                log.display()
            ),
        )
        .unwrap();
        let mut perms = fs::metadata(&tr).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&tr, perms).unwrap();
        let model = dir.join("model");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("w.bin"), b"x").unwrap();
        let local_path = dir.join("translate-local.conf");
        crate::local_translate::save(
            &local_path,
            &crate::local_translate::LocalTranslateConfig {
                translator: tr.to_string_lossy().into_owned(),
                model_dir: model.to_string_lossy().into_owned(),
                timeout_secs: 20,
                runtime: None,
            },
        )
        .unwrap();
        // 不提供 BYOK、不提供 curl：本地后端仍应成功且不启动 curl
        let (script, curl_log) = fake_curl(&dir, "SHOULD_NOT_USE", 200);
        let mut cfg = enabled_cfg(true, false);
        cfg.assist_translate_backend = TranslateBackend::Local;
        let out = translate_with(
            "你好",
            &cfg,
            &dir.join("no-byok.conf"),
            &local_path,
            &script,
        )
        .unwrap();
        assert_eq!(out, "LOCAL_OUT");
        assert!(!curl_log.exists(), "本地后端不得启动 curl");
        let args = fs::read_to_string(&log).unwrap();
        assert!(args.contains("--target\nen\n--tone\nnatural"), "{args}");
        let stdin_seen = fs::read_to_string(format!("{}.stdin", log.display())).unwrap();
        assert_eq!(stdin_seen, "你好");
        // 未启用/未同意仍拦截
        let mut off = cfg.clone();
        off.assist_translate_enabled = false;
        let err = translate_with("你好", &off, &dir.join("x"), &local_path, &script).unwrap_err();
        assert!(err.contains("翻译未启用"), "{err}");
        // 未配置本地翻译器给出引导
        let err = translate_with("你好", &cfg, &dir.join("x"), &dir.join("missing.conf"), &script)
            .unwrap_err();
        assert!(err.contains("translate-local configure"), "{err}");
        // 状态：本地后端就绪时可用；未就绪给出本地配置引导
        let st = module_statuses_with(&cfg, false, true);
        let t = st.iter().find(|s| s.id == "translate").unwrap();
        assert!(t.available && t.detail.contains("本地离线"), "{}", t.detail);
        let st = module_statuses_with(&cfg, true, false);
        let t = st.iter().find(|s| s.id == "translate").unwrap();
        assert!(!t.available && t.detail.contains("本地翻译器"), "{}", t.detail);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn module_status_and_enable_consent_flow() {
        let mut cfg = Config::default();
        let st = module_statuses(&cfg, false);
        assert_eq!(st.len(), 3);
        assert!(st.iter().all(|s| !s.enabled && !s.consented && !s.available));
        // 未同意不能开启翻译
        let e = enable_module(&mut cfg, Module::Translate, false).unwrap_err();
        assert!(e.contains("确认同意"), "{e}");
        assert!(!cfg.assist_translate_enabled);
        // 显式同意后开启
        enable_module(&mut cfg, Module::Translate, true).unwrap();
        assert!(cfg.assist_translate_enabled && cfg.assist_translate_consent);
        let st = module_statuses(&cfg, false);
        let t = st.iter().find(|s| s.id == "translate").unwrap();
        assert!(t.enabled && t.consented && !t.available);
        assert!(t.detail.contains("BYOK"));
        let st = module_statuses(&cfg, true);
        assert!(st.iter().find(|s| s.id == "translate").unwrap().available);
        assert!(!st.iter().find(|s| s.id == "polish").unwrap().available);
        // 停用保留同意
        disable_module(&mut cfg, Module::Translate);
        assert!(!cfg.assist_translate_enabled && cfg.assist_translate_consent);
        // 语音本轮不可启用
        // 未配置本地识别器/模型时启用语音被拒绝（给出了配置指引）
        let e = enable_module(&mut cfg, Module::Voice, true).unwrap_err();
        assert!(e.contains("语音") || e.contains("配置"), "{e}");
        assert!(!cfg.assist_voice_enabled);
        assert!(Module::from_id("translate").is_some());
        assert!(Module::from_id("nope").is_none());
    }
}
