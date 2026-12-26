//! 语音转文字（AM-02）本地离线后端：识别器/模型配置、模型离线导入校验、录音与识别、
//! 以及识别完成后按 AI 润色开关自动整理。
//!
//! 设计边界：
//! - 默认关闭；未开启或未记录同意时不录音、不调用识别器、不联网。录音只在用户显式触发
//!   `voice transcribe`（或后续输入框语音键）时进行，仅写本机临时 WAV（0600）并在识别后删除；
//! - 识别完全在本机完成：`Recognizer` 指向用户安装的本地离线识别程序，协议为
//!   `Recognizer <ModelDir> <wav>`；或使用 `Runtime` 内置运行时描述符（命令 + 参数模板，
//!   占位符 `{model_dir}`/`{wav}`）；stdout 输出识别文本；不经过 shell，不上传录音；
//! - 模型不随主包、不静默下载：通过 `voice import-model <目录> --name <名字>` 离线导入到
//!   `~/.local/share/rstype/models/voice/<名字>`，导入时用系统 `sha256sum` 生成校验清单；
//! - 模型管理：`voice models [--verify]` 列出已导入模型（大小/文件数/清单/是否使用中），
//!   `voice remove-model <名字>` 删除模型目录与校验清单（正在被语音配置使用的模型拒绝删除）；
//! - 在线下载：仅在用户显式执行 `voice download-model <URL> --name <名字> --sha256 <SHA256>` 时联网，
//!   通过系统 `curl` 下载 tar 归档到隐藏 `.part` 文件并支持断点续传，校验 SHA256 后安全解压、
//!   复用离线导入流程生成清单并原子落盘；失败/取消保留 `.part` 供续传（校验失败则删除）；
//! - 识别完成后若 AI 润色开关打开且已同意，自动调用 `auto_polish_voice_transcript` 整理
//!   （关闭时不读 BYOK、不启动 curl），整理失败保留原文并提示。

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::time::{Duration, Instant};

use rstype_config::Config;

use crate::runtime::{RuntimeSpec, VOICE_PLACEHOLDERS};
use crate::service;

/// 单次录音最长秒数。
pub const MAX_RECORD_SECS: u64 = 30;
/// 识别器默认超时（秒）。
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

/// 语音识别器配置（0600）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceConfig {
    /// 本地识别器可执行文件路径（参数：`<ModelDir> <wav>`，stdout 输出文本）。
    pub recognizer: String,
    /// 本地模型目录（可执行文件读取）。
    pub model_dir: String,
    /// 单次识别超时（秒），5–300。
    pub timeout_secs: u64,
    /// 语音键：`alt`（左右 Alt 均可，默认）/ `left`（左 Alt）/ `right`（右 Alt）/ `off`（关闭按键，仅 CLI）。
    pub key: String,
    /// 上屏时同时把结果复制到剪贴板（不写剪贴板历史；默认关）。
    pub copy_result: bool,
    /// 可选内置运行时描述符（替代外部识别器路径；`Recognizer` 可留空）。
    pub runtime: Option<RuntimeSpec>,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            recognizer: String::new(),
            model_dir: String::new(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            key: "alt".to_string(),
            copy_result: false,
            runtime: None,
        }
    }
}

/// 语音识别器配置默认路径。
pub fn default_config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RSTYPE_VOICE_CONFIG").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    rstype_core::paths::config_dir().join("voice-recognizer.conf")
}

/// 语音模型根目录：`$XDG_DATA_HOME/rstype/models/voice`（`RSTYPE_VOICE_MODELS` 可覆盖，仅测试/高级场景）。
pub fn models_root() -> PathBuf {
    if let Some(p) = std::env::var_os("RSTYPE_VOICE_MODELS").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    rstype_core::paths::data_dir().join("models").join("voice")
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match fs::metadata(path) {
            Ok(m) => m.is_file() && m.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

pub use crate::model_store::model_dir_has_files;

/// 配置是否在语法上可用于运行（不检查模块开关）。
pub fn config_usable(v: &VoiceConfig) -> bool {
    let dir = Path::new(&v.model_dir);
    let rec_ok = match &v.runtime {
        Some(rt) => rt.validate(VOICE_PLACEHOLDERS).is_ok(),
        None => {
            let rec = Path::new(&v.recognizer);
            !v.recognizer.is_empty() && rec.is_absolute() && is_executable(rec)
        }
    };
    rec_ok
        && !v.model_dir.is_empty()
        && (5..=300).contains(&v.timeout_secs)
        && dir.is_absolute()
        && dir.is_dir()
        && model_dir_has_files(dir)
}

/// 校验配置；失败给出可操作的原因。
pub fn validate(v: &VoiceConfig) -> Result<(), String> {
    if let Some(rt) = &v.runtime {
        rt.validate(VOICE_PLACEHOLDERS)
            .map_err(|e| format!("语音内置运行时无效: {e}"))?;
    } else {
        let rec = v.recognizer.trim();
        if rec.is_empty() {
            return Err("语音识别器路径不能为空".to_string());
        }
        if rec.chars().any(|c| c.is_control()) {
            return Err("语音识别器路径包含非法控制字符".to_string());
        }
        if !Path::new(rec).is_absolute() {
            return Err("语音识别器路径需为绝对路径".to_string());
        }
        if !Path::new(rec).is_file() {
            return Err(format!("语音识别器不存在: {rec}"));
        }
        if !is_executable(Path::new(rec)) {
            return Err(format!("语音识别器不可执行: {rec}"));
        }
    }
    let dir = v.model_dir.trim();
    if dir.is_empty() {
        return Err("语音模型目录不能为空".to_string());
    }
    if dir.chars().any(|c| c.is_control()) {
        return Err("语音模型目录包含非法控制字符".to_string());
    }
    if !Path::new(dir).is_absolute() {
        return Err("语音模型目录需为绝对路径".to_string());
    }
    if !Path::new(dir).is_dir() {
        return Err(format!("语音模型目录不存在: {dir}"));
    }
    if !model_dir_has_files(Path::new(dir)) {
        return Err(format!("语音模型目录为空: {dir}"));
    }
    if !(5..=300).contains(&v.timeout_secs) {
        return Err("语音识别超时应在 5–300 秒之间".to_string());
    }
    normalize_key(&v.key)?;
    Ok(())
}

/// 常见命名按键（规范名, X11 keysym）。Shift、Enter、Esc、空格因交互冲突保留不可作语音键。
const NAMED_KEYS: &[(&str, u32)] = &[
    ("F1", 0xffbe), ("F2", 0xffbf), ("F3", 0xffc0), ("F4", 0xffc1),
    ("F5", 0xffc2), ("F6", 0xffc3), ("F7", 0xffc4), ("F8", 0xffc5),
    ("F9", 0xffc6), ("F10", 0xffc7), ("F11", 0xffc8), ("F12", 0xffc9),
    ("F13", 0xffca), ("F14", 0xffcb), ("F15", 0xffcc), ("F16", 0xffcd),
    ("F17", 0xffce), ("F18", 0xffcf), ("F19", 0xffd0), ("F20", 0xffd1),
    ("F21", 0xffd2), ("F22", 0xffd3), ("F23", 0xffd4), ("F24", 0xffd5),
    ("Control_L", 0xffe3), ("Control_R", 0xffe4),
    ("Alt_L", 0xffe9), ("Alt_R", 0xffea),
    ("Super_L", 0xffeb), ("Super_R", 0xffec),
    ("Meta_L", 0xffe7), ("Meta_R", 0xffe8),
    ("Caps_Lock", 0xffe5), ("Num_Lock", 0xff7f), ("Scroll_Lock", 0xff14),
    ("Tab", 0xff09), ("BackSpace", 0xff08), ("Delete", 0xffff), ("Insert", 0xff63),
    ("Home", 0xff50), ("End", 0xff57), ("Page_Up", 0xff55), ("Page_Down", 0xff56),
    ("Up", 0xff52), ("Down", 0xff54), ("Left", 0xff51), ("Right", 0xff53),
    ("Pause", 0xff13), ("Print", 0xff61), ("Menu", 0xff67), ("KP_Enter", 0xff8d),
    ("Escape", 0xff1b), ("Return", 0xff0d), ("Space", 0x20),
    ("Shift_L", 0xffe1), ("Shift_R", 0xffe2),
];

/// 与语音预览确认/取消/空格上屏或中英切换冲突的按键。
const RESERVED_KEYSYMS: &[u32] = &[0x20, 0xff0d, 0xff1b, 0xff8d, 0xffe1, 0xffe2];

fn key_sym_by_name(name: &str) -> Option<u32> {
    NAMED_KEYS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, s)| *s)
}

fn key_name_by_sym(sym: u32) -> Option<&'static str> {
    NAMED_KEYS
        .iter()
        .find(|(_, s)| *s == sym)
        .map(|(n, _)| *n)
}

fn parse_arbitrary_key(key: &str) -> Option<u32> {
    let k = key.trim();
    if k.is_empty() || matches!(k, "alt" | "left" | "right" | "off") {
        return None;
    }
    if let Some(sym) = key_sym_by_name(k) {
        return Some(sym);
    }
    if k.len() == 1 {
        let b = k.as_bytes()[0];
        if (0x21..=0x7e).contains(&b) {
            return Some(b as u32);
        }
        return None;
    }
    let hex = k.strip_prefix("0x").or_else(|| k.strip_prefix("0X"))?;
    if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let sym = u32::from_str_radix(hex, 16).ok()?;
    if (0x20..=0x1fffffff).contains(&sym) {
        Some(sym)
    } else {
        None
    }
}

/// 规范化语音键：保留 `alt`（左右 Alt 均可）/`left`/`right`/`off`，或任意键名
/// （如 `F9`、`Control_R`、`Page_Down`）、单个可打印 ASCII 字符、`0x` 开头的 keysym。
/// 拒绝不会命中的格式，以及与语音确认/取消/中英切换冲突的保留键。
pub fn normalize_key(raw: &str) -> Result<String, String> {
    let k = raw.trim();
    if k.is_empty() {
        return Err(
            "语音键不能为空（可用 alt/left/right/off、键名如 F9/Control_R 或 0x 开头的 keysym）"
                .to_string(),
        );
    }
    let lower = k.to_ascii_lowercase();
    if matches!(lower.as_str(), "alt" | "left" | "right" | "off") {
        return Ok(lower);
    }
    let alias = match lower.as_str() {
        "esc" => "Escape",
        "enter" => "Return",
        "space" => "Space",
        "ctrl_l" => "Control_L",
        "ctrl_r" => "Control_R",
        "pageup" => "Page_Up",
        "pagedown" => "Page_Down",
        "pgup" => "Page_Up",
        "pgdn" => "Page_Down",
        _ => k,
    };
    let sym = parse_arbitrary_key(alias).ok_or_else(|| {
        "语音键格式无效：可用 alt/left/right/off、键名（如 F9/F10/Control_R/Page_Down）、单个可打印字符或 0x 开头的 keysym"
            .to_string()
    })?;
    if RESERVED_KEYSYMS.contains(&sym) {
        return Err(
            "该键已用于语音预览确认/取消、空格上屏或中英切换（Shift），请选择其它键（推荐 F1–F24、Control/Alt 等修饰键）"
                .to_string(),
        );
    }
    Ok(if let Some(name) = key_name_by_sym(sym) {
        name.to_string()
    } else if (0x21..=0x7e).contains(&sym) {
        (sym as u8 as char).to_string()
    } else {
        format!("0x{:x}", sym)
    })
}

/// 指定按键（keysym）是否匹配当前语音键配置。
pub fn key_allows(v: &VoiceConfig, sym: u32) -> bool {
    match v.key.as_str() {
        "alt" => sym == 0xffe9 || sym == 0xffea,
        "left" => sym == 0xffe9,
        "right" => sym == 0xffea,
        "off" => false,
        other => parse_arbitrary_key(other).map_or(false, |s| s == sym),
    }
}

/// 语音键的人可读名称。
pub fn key_label(key: &str) -> String {
    match key {
        "alt" => "Alt（左/右均可）".to_string(),
        "left" => "左 Alt".to_string(),
        "right" => "右 Alt".to_string(),
        "off" => "关闭（仅命令行）".to_string(),
        other => match normalize_key(other) {
            Ok(k) => format!("自定义键 {k}"),
            Err(_) => format!("无效键 {other}"),
        },
    }
}

fn check_private(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(path).map_err(|e| format!("读取语音配置失败: {e}"))?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "语音配置文件权限过宽（当前 {:o}，需 0600）：{}；可执行 chmod 600 修复",
                mode,
                path.display()
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 读取语音识别器配置；文件不存在返回 `Ok(None)`。
pub fn load(path: &Path) -> Result<Option<VoiceConfig>, String> {
    if !path.exists() {
        return Ok(None);
    }
    check_private(path)?;
    let text = fs::read_to_string(path)
        .map_err(|e| format!("读取语音配置 {} 失败: {e}", path.display()))?;
    let mut out = VoiceConfig::default();
    let mut seen_timeout = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Recognizer" => out.recognizer = v.trim().to_string(),
            "ModelDir" => out.model_dir = v.trim().to_string(),
            "TimeoutSecs" => {
                if let Ok(n) = v.trim().parse::<u64>() {
                    out.timeout_secs = n;
                    seen_timeout = true;
                }
            }
            "Key" => out.key = v.trim().to_string(),
            "CopyResult" => {
                out.copy_result = matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "true" | "1" | "yes" | "on"
                )
            }
            "Runtime" => {
                let spec = RuntimeSpec::parse(v, VOICE_PLACEHOLDERS)
                    .map_err(|e| format!("语音配置无效（{}）: {e}", path.display()))?;
                out.runtime = Some(spec);
            }
            _ => {}
        }
    }
    if !seen_timeout {
        out.timeout_secs = DEFAULT_TIMEOUT_SECS;
    }
    out.key = normalize_key(&out.key)
        .map_err(|e| format!("语音配置无效（{}）: {e}", path.display()))?;
    validate(&out).map_err(|e| format!("语音配置无效（{}）: {e}", path.display()))?;
    Ok(Some(out))
}

/// 保存语音识别器配置（0600 原子写）。
pub fn save(path: &Path, cfg: &VoiceConfig) -> Result<(), String> {
    let mut cfg = cfg.clone();
    cfg.recognizer = cfg.recognizer.trim().to_string();
    cfg.model_dir = cfg.model_dir.trim().to_string();
    cfg.key = {
        let k = cfg.key.trim();
        if k.is_empty() { "alt".to_string() } else { normalize_key(k)? }
    };
    validate(&cfg)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("conf.tmp");
    let mut body = format!(
        "# RsType 语音识别器配置（0600；本地离线识别，录音不上传）\nRecognizer={}\nModelDir={}\nTimeoutSecs={}\nKey={}\nCopyResult={}\n",
        cfg.recognizer,
        cfg.model_dir,
        cfg.timeout_secs,
        cfg.key,
        if cfg.copy_result { "True" } else { "False" }
    );
    if let Some(rt) = &cfg.runtime {
        body.push_str(&format!("Runtime={}\n", rt.to_json()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("写入语音配置临时文件失败: {e}"))?;
        f.write_all(body.as_bytes())
            .map_err(|e| format!("写入语音配置失败: {e}"))?;
        f.sync_all().ok();
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, body).map_err(|e| format!("写入语音配置失败: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("保存语音配置失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置语音配置权限失败: {e}"))?;
    }
    Ok(())
}

/// 清除语音识别器配置；不存在视为成功。
pub fn clear(path: &Path) -> Result<bool, String> {
    if path.exists() {
        fs::remove_file(path).map_err(|e| format!("删除语音配置失败: {e}"))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

#[cfg(test)]
use crate::model_store::{
    archive_entry_safe, curl_config_quote, list_in as list_models_in, normalize_sha256,
    valid_download_url,
};
pub use crate::model_store::{DownloadResult, ModelSummary};

/// 离线导入语音模型目录到 `models_root()/<name>`（复制文件并写入 SHA256 清单）。
pub fn import_model(src: &Path, name: Option<&str>) -> Result<PathBuf, String> {
    crate::model_store::import_into(&models_root(), src, name)
}

/// 校验已导入语音模型的 SHA256 清单。
pub fn verify_model(name: &str) -> Result<(), String> {
    crate::model_store::verify_in(&models_root(), name)
}

/// 列出已导入语音模型（只读元数据，不做全量哈希）。
pub fn list_models() -> Result<Vec<ModelSummary>, String> {
    let active = load(&default_config_path())
        .ok()
        .flatten()
        .map(|v| PathBuf::from(v.model_dir));
    crate::model_store::list_in(&models_root(), active.as_deref())
}

fn remove_model_in(root: &Path, name: &str, active: Option<&Path>) -> Result<PathBuf, String> {
    crate::model_store::remove_in(root, name, active, "语音", "rstype-assist voice clear")
}

/// 删除已导入语音模型目录及校验清单（使用中的模型拒绝删除）。
pub fn remove_model(name: &str) -> Result<PathBuf, String> {
    let active = load(&default_config_path())?.map(|v| PathBuf::from(v.model_dir));
    remove_model_in(&models_root(), name, active.as_deref())
}

/// 显式下载 tar 归档并导入为语音模型（断点续传 + SHA256 + 安全解压）。
pub fn download_model(url: &str, name: &str, expected_sha: &str) -> Result<DownloadResult, String> {
    crate::model_store::download_into(
        &models_root(),
        url,
        name,
        expected_sha,
        "voice remove-model",
    )
}


/// 模块状态（供 `service::module_statuses` 使用）：返回 (可用, 说明)。
pub fn module_available(cfg: &Config) -> (bool, String) {
    if !cfg.assist_voice_consent {
        return (false, "默认关闭；开启前需确认同意（本地离线识别，录音不上传）".to_string());
    }
    if !cfg.assist_voice_enabled {
        return (false, "已记录同意但未开启（默认关闭）".to_string());
    }
    match load(&default_config_path()) {
        Ok(Some(v)) if config_usable(&v) => (
            true,
            "可用（本地离线识别；识别完成后按 AI 润色开关自动整理）".to_string(),
        ),
        Ok(Some(_)) => (
            false,
            "已开启但识别器或模型不可用：请重新配置（rstype-assist voice configure）".to_string(),
        ),
        Ok(None) => (
            false,
            "已开启但尚未配置本地识别器与模型（rstype-assist voice configure / import-model / download-model）"
                .to_string(),
        ),
        Err(e) => (false, format!("已开启但语音配置无效：{e}")),
    }
}

/// 校验语音模块可运行（已开启+已同意+配置可用）；不满足返回可读错误。
pub fn ensure_ready(cfg: &Config) -> Result<VoiceConfig, String> {
    if !cfg.assist_voice_consent {
        return Err("语音转文字未启用：默认关闭；请先配置本地识别器并显式开启（需确认同意）".to_string());
    }
    if !cfg.assist_voice_enabled {
        return Err("语音转文字未开启：默认关闭；请显式开启后再试".to_string());
    }
    let path = default_config_path();
    let v = load(&path)?
        .ok_or_else(|| "尚未配置本地语音识别器与模型（rstype-assist voice configure / import-model / download-model）".to_string())?;
    if !config_usable(&v) {
        return Err("语音识别器或模型不可用：请重新配置（rstype-assist voice configure）".to_string());
    }
    Ok(v)
}

/// 语音识别结果与自动整理结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceResult {
    /// 离线识别原文。
    pub raw: String,
    /// AI 润色自动整理结果（仅开关打开且已同意时尝试）。
    pub polished: Option<String>,
    /// 自动整理失败原因（保留原文，不影响识别）。
    pub polish_error: Option<String>,
}

fn record_wav(seconds: u64, out_path: &Path) -> Result<(), String> {
    let secs = seconds.clamp(1, MAX_RECORD_SECS);
    if let Some(rec) = std::env::var_os("RSTYPE_VOICE_RECORDER").filter(|v| !v.is_empty()) {
        // 测试/高级场景：外部录音命令接收 <秒数> <输出wav> 两个参数。
        let status = Command::new(rec)
            .arg(secs.to_string())
            .arg(out_path)
            .stdin(Stdio::null())
            .status()
            .map_err(|e| format!("启动录音命令失败: {e}"))?;
        if !status.success() {
            return Err("录音失败（外部录音命令返回失败）".to_string());
        }
        return Ok(());
    }
    let attempts: Vec<(&str, Vec<String>)> = vec![
        (
            "arecord",
            vec![
                "-q".into(),
                "-f".into(),
                "S16_LE".into(),
                "-r".into(),
                "16000".into(),
                "-c".into(),
                "1".into(),
                "-t".into(),
                secs.to_string(),
                out_path.display().to_string(),
            ],
        ),
        (
            "parecord",
            vec![
                "--file-format=wav".into(),
                "--rate=16000".into(),
                "--channels=1".into(),
                out_path.display().to_string(),
            ],
        ),
    ];
    let mut last_err = String::new();
    for (bin, args) in attempts {
        let mut cmd = Command::new(bin);
        cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        match cmd.output() {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                last_err = if err.is_empty() {
                    format!("{bin} 返回失败")
                } else {
                    format!("{bin}: {}", err.chars().take(160).collect::<String>())
                };
            }
            Err(_) => {
                last_err = format!("未找到 {bin}");
            }
        }
    }
    Err(format!(
        "录音失败（可能没有麦克风或录音设备；可用 --wav 指定已有音频）：{last_err}"
    ))
}

fn run_recognizer(v: &VoiceConfig, wav: &Path) -> Result<String, String> {
    let mut cmd = if let Some(rt) = &v.runtime {
        let exe = crate::runtime::resolve_executable(&rt.command)
            .ok_or_else(|| format!("启动本地识别器失败：运行时命令不可执行 {}", rt.command))?;
        let wav_s = wav.display().to_string();
        let args = rt.render_args(&[("model_dir", &v.model_dir), ("wav", &wav_s)]);
        let mut c = Command::new(exe);
        c.args(args);
        c
    } else {
        let mut c = Command::new(&v.recognizer);
        c.arg(&v.model_dir).arg(wav);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("启动本地识别器失败: {e}"))?;
    let start = Instant::now();
    let timeout = Duration::from_secs(v.timeout_secs);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("本地识别超时（{} 秒）", v.timeout_secs));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("等待本地识别器失败: {e}"));
            }
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("读取本地识别器输出失败: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg: String = err.trim().chars().take(200).collect();
        return Err(format!(
            "本地识别失败（退出码 {:?}）：{}",
            out.status.code(),
            if msg.is_empty() { "识别器返回失败" } else { &msg }
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return Err("本地识别器未返回文本（stdout 为空）".to_string());
    }
    Ok(text)
}

/// 对已有 WAV 做离线识别，并在 AI 润色开关打开且已同意时自动整理。
/// 未启用/未同意/配置不可用时直接报错，不调识别器、不联网。
pub fn transcribe_wav(
    wav: &Path,
    cfg: &Config,
    byok_path: &Path,
    curl: &str,
) -> Result<VoiceResult, String> {
    let v = ensure_ready(cfg)?;
    if !wav.is_file() {
        return Err(format!("音频文件不存在: {}", wav.display()));
    }
    let raw = run_recognizer(&v, wav)?;
    let mut polished = None;
    let mut polish_error = None;
    if let Some(res) = service::auto_polish_voice_transcript(&raw, cfg, byok_path, curl) {
        match res {
            Ok(t) if !t.trim().is_empty() => polished = Some(t.trim().to_string()),
            Ok(_) => polish_error = Some("接口返回空内容，已保留识别原文".to_string()),
            Err(e) => polish_error = Some(e),
        }
    }
    Ok(VoiceResult { raw, polished, polish_error })
}

fn new_temp_wav_path() -> PathBuf {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("rstype-voice-{}-{}.wav", std::process::id(), ts))
}

/// 修正录音进程被中断后未写回的 WAV 头（RIFF/data 块大小），以便识别器读取完整音频。
fn finalize_wav(path: &Path) -> Result<(), String> {
    let mut data = fs::read(path).map_err(|e| format!("读取录音文件失败: {e}"))?;
    if data.len() < 44 {
        return Err("录音文件为空或过小（请检查麦克风/录音设备）".to_string());
    }
    if &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("录音文件不是有效 WAV（需 16-bit PCM WAV）".to_string());
    }
    let mut off = 12usize;
    let mut data_off = None;
    while off + 8 <= data.len() {
        let id = &data[off..off + 4];
        let size = u32::from_le_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]])
            as usize;
        if id == b"data" {
            data_off = Some(off + 8);
            break;
        }
        // 其它块按声明长度跳过（奇数长度补 1 字节对齐）
        let step = 8 + size + (size & 1);
        if step == 0 || off.checked_add(step).map_or(true, |n| n > data.len()) {
            break;
        }
        off += step;
    }
    let data_off = data_off.ok_or_else(|| "录音文件缺少 data 块".to_string())?;
    let data_len = data.len() - data_off;
    let riff_size = (data.len() - 8) as u32;
    data[4..8].copy_from_slice(&riff_size.to_le_bytes());
    data[data_off - 4..data_off].copy_from_slice(&(data_len as u32).to_le_bytes());
    fs::write(path, &data).map_err(|e| format!("写回录音文件失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// 一次进行中的语音录音会话（FFI 在输入框语音键按住期间持有）。
/// 开始录音不阻塞；松开时 `stop` 结束录音并返回可识别的 WAV 路径（调用方负责删除）。
pub struct RecorderSession {
    child: Option<Child>,
    stderr: Option<ChildStderr>,
    path: Option<PathBuf>,
    started: Instant,
}

impl RecorderSession {
    /// 开始录音（需已确保语音模块可用；调用方先 `ensure_ready`）。
    pub fn start(cfg: &Config) -> Result<Self, String> {
        ensure_ready(cfg)?;
        let path = new_temp_wav_path();
        let spawned;
        if let Some(rec) = std::env::var_os("RSTYPE_VOICE_RECORDER").filter(|v| !v.is_empty()) {
            let mut cmd = Command::new(rec);
            cmd.arg(MAX_RECORD_SECS.to_string()).arg(&path);
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
            spawned = cmd.spawn().map_err(|e| format!("无法启动录音程序: {e}"))?;
        } else {
            // 优先 arecord（ALSA），回退 parecord（PulseAudio/PipeWire）；最多录制 MAX_RECORD_SECS。
            let maxs = MAX_RECORD_SECS.to_string();
            let mut acmd = Command::new("arecord");
            acmd.args(["-q", "-f", "S16_LE", "-r", "16000", "-c", "1", "-t", &maxs])
                .arg(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            match acmd.spawn() {
                Ok(child) => spawned = child,
                Err(_) => {
                    let mut pcmd = Command::new("parecord");
                    pcmd.args(["--file-format=wav", "--rate=16000", "--channels=1"])
                        .arg(&path)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::piped());
                    spawned = pcmd.spawn().map_err(|e| format!("无法启动录音程序: {e}"))?;
                }
            }
        }
        let mut child = spawned;
        let stderr = child.stderr.take();
        Ok(Self { child: Some(child), stderr, path: Some(path), started: Instant::now() })
    }

    /// 当前录音文件路径。
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 已录音时长（用于区分短按 Alt 与按住说话）。
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn take_err(&mut self, mut child: Child) -> String {
        let _ = child.wait();
        let mut msg = String::new();
        if let Some(mut e) = self.stderr.take() {
            let mut buf = [0u8; 200];
            if let Ok(n) = e.read(&mut buf) {
                msg = String::from_utf8_lossy(&buf[..n]).trim().chars().take(160).collect();
            }
        }
        if msg.is_empty() {
            "录音失败（可能没有麦克风或录音设备）".to_string()
        } else {
            format!("录音失败：{msg}")
        }
    }

    fn finish_ok(&mut self, mut child: Child) -> Result<PathBuf, String> {
        let _ = child.wait();
        let path = self.path.take().ok_or_else(|| "录音状态异常".to_string())?;
        if let Err(e) = finalize_wav(&path) {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        Ok(path)
    }

    fn stop_impl(&mut self) -> Result<PathBuf, String> {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            self.finish_ok(child)
        } else if let Some(path) = self.path.take() {
            finalize_wav(&path).map(|_| path)
        } else {
            Err("录音状态异常".to_string())
        }
    }

    /// 轮询：仍在录音返回 `None`；进程自行结束（达到最长时长或设备错误）返回结果。
    /// 成功时返回 WAV 路径（调用方负责删除）；失败时已清理临时文件。
    pub fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        let state = match self.child.as_mut() {
            Some(c) => c.try_wait(),
            None => return None,
        };
        match state {
            Ok(Some(status)) => {
                let child = self.child.take()?;
                if status.success() {
                    Some(self.finish_ok(child))
                } else {
                    let err = self.take_err(child);
                    if let Some(p) = self.path.take() {
                        let _ = fs::remove_file(p);
                    }
                    Some(Err(err))
                }
            }
            Ok(None) => {
                if self.started.elapsed() >= Duration::from_secs(MAX_RECORD_SECS + 1) {
                    Some(self.stop_impl())
                } else {
                    None
                }
            }
            Err(e) => {
                if let Some(p) = self.path.take() {
                    let _ = fs::remove_file(p);
                }
                Some(Err(format!("等待录音进程失败: {e}")))
            }
        }
    }

    /// 结束录音（按住说话松开）：终止录音进程并修正 WAV 头，返回 WAV 路径。
    /// 调用方负责在识别完成后删除该文件。
    pub fn stop(mut self) -> Result<PathBuf, String> {
        let res = self.stop_impl();
        res
    }

    /// 取消录音：终止进程并删除临时文件。
    pub fn cancel(mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

impl Drop for RecorderSession {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(p) = self.path.take() {
            let _ = fs::remove_file(p);
        }
    }
}

struct TempWav {
    path: PathBuf,
}

impl Drop for TempWav {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// 录音（默认 10 秒，最长 30 秒）并识别；临时 WAV 权限 0600、结束/失败即删除。
pub fn record_and_transcribe(
    seconds: u64,
    cfg: &Config,
    byok_path: &Path,
    curl: &str,
) -> Result<VoiceResult, String> {
    // 先检查开关/同意/配置，未启用时绝不录音。
    ensure_ready(cfg)?;
    let secs = seconds.clamp(1, MAX_RECORD_SECS);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "rstype-voice-{}-{}.wav",
        std::process::id(),
        ts
    ));
    let guard = TempWav { path: path.clone() };
    record_wav(secs, &path)?;
    let meta = fs::metadata(&path).map_err(|e| format!("录音未生成音频文件: {e}"))?;
    if meta.len() < 44 {
        return Err("录音文件为空或过小（请检查麦克风/录音设备）".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    let res = transcribe_wav(&path, cfg, byok_path, curl);
    drop(guard);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rstype-voice-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn enabled_cfg() -> Config {
        Config::parse(
            "AssistVoiceEnabled=True\nAssistVoiceConsent=True\n",
        )
    }

    #[test]
    fn config_save_load_roundtrip_and_permissions() {
        let dir = tmp_dir("cfg");
        let model = dir.join("model");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("m.bin"), b"abc").unwrap();
        let rec = dir.join("rec.sh");
        fs::write(&rec, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&rec, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = dir.join("voice-recognizer.conf");
        let cfg = VoiceConfig {
            recognizer: rec.display().to_string(),
            model_dir: model.display().to_string(),
            timeout_secs: 30,
            key: "alt".to_string(),
            copy_result: false,
            runtime: None,
        };
        save(&path, &cfg).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(loaded, cfg);
        assert!(config_usable(&loaded));
        assert!(key_allows(&loaded, 0xffe9) && key_allows(&loaded, 0xffea));
        let mut right = loaded.clone();
        right.key = "right".to_string();
        assert!(!key_allows(&right, 0xffe9) && key_allows(&right, 0xffea));
        let mut bad = loaded.clone();
        bad.key = "NotAKey".to_string();
        assert!(validate(&bad).is_err());
        bad.key = "Shift_L".to_string();
        assert!(validate(&bad).is_err());
        let mut copied = loaded.clone();
        copied.copy_result = true;
        save(&path, &copied).unwrap();
        assert!(load(&path).unwrap().unwrap().copy_result);
        // 权限过宽被拒绝
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(load(&path).is_err());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_disabled_never_runs_recognizer() {
        let dir = tmp_dir("off");
        let wav = dir.join("a.wav");
        fs::write(&wav, b"RIFF0000WAVEfmt ").unwrap();
        let err = transcribe_wav(&wav, &Config::default(), &dir.join("byok.conf"), "false")
            .unwrap_err();
        assert!(err.contains("未启用") || err.contains("同意"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_model_copies_and_verifies_manifest() {
        let dir = tmp_dir("import");
        let src = dir.join("paraformer");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("model.onnx"), b"fake-model-bytes").unwrap();
        fs::write(src.join("sub/tokens.txt"), b"a\nb\n").unwrap();
        let root = dir.join("models");
        std::env::set_var("RSTYPE_VOICE_MODELS", &root);
        let dest = import_model(&src, Some("paraformer")).unwrap();
        assert!(dest.join("model.onnx").is_file());
        assert!(dest.join("sub/tokens.txt").is_file());
        assert!(dest.join("manifest.sha256").is_file());
        verify_model("paraformer").unwrap();
        // 重复导入拒绝
        assert!(import_model(&src, Some("paraformer")).is_err());
        // 篡改模型后校验失败
        fs::write(dest.join("model.onnx"), b"tampered").unwrap();
        assert!(verify_model("paraformer").is_err());
        // 路径穿越模型名被拒绝
        assert!(import_model(&src, Some("../evil")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_models_and_remove_with_guards() {
        let dir = tmp_dir("manage");
        let root = dir.join("models");
        fs::create_dir_all(root.join("demo/sub")).unwrap();
        fs::write(root.join("demo/model.onnx"), b"12345").unwrap();
        fs::write(root.join("demo/sub/tokens.txt"), b"abc").unwrap();
        fs::write(root.join("demo/manifest.sha256"), b"").unwrap();
        // 缺清单、隐藏临时目录与非目录项都应被列表正确处理
        fs::create_dir_all(root.join("broken")).unwrap();
        fs::write(root.join("broken/model.bin"), b"xy").unwrap();
        fs::write(root.join("manifest.sha256"), b"aaa  demo/model.onnx\n").unwrap();
        fs::create_dir_all(root.join(".demo.importing-1")).unwrap();
        fs::write(root.join(".demo.importing-1/tmp.bin"), b"zzz").unwrap();

        let list = list_models_in(&root, None).unwrap();
        let names: Vec<&str> = list.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["broken", "demo"]);
        let demo = list.iter().find(|m| m.name == "demo").unwrap();
        assert_eq!(demo.files, 3);
        assert_eq!(demo.size_bytes, 8);
        assert!(demo.manifest && !demo.active);
        let broken = list.iter().find(|m| m.name == "broken").unwrap();
        assert!(!broken.manifest && broken.files == 1);

        // active：模型目录本身或其子目录均视为使用中
        let demo_dir = root.join("demo");
        let marked = list_models_in(&root, Some(&demo_dir)).unwrap();
        assert!(marked.iter().find(|m| m.name == "demo").unwrap().active);
        assert!(!marked.iter().find(|m| m.name == "broken").unwrap().active);
        let sub_marked = list_models_in(&root, Some(&demo_dir.join("sub"))).unwrap();
        assert!(sub_marked.iter().find(|m| m.name == "demo").unwrap().active);

        // 使用中的模型拒绝删除，且目录保持完整
        let err = remove_model_in(&root, "demo", Some(&demo_dir)).unwrap_err();
        assert!(err.contains("正在被语音配置使用"), "{err}");
        assert!(root.join("demo/model.onnx").is_file());
        assert!(remove_model_in(&root, "demo", Some(&demo_dir.join("sub"))).is_err());
        // 不存在/穿越/非法名字拒绝
        assert!(remove_model_in(&root, "nope", None).is_err());
        assert!(remove_model_in(&root, "../demo", None).is_err());
        assert!(remove_model_in(&root, "", None).is_err());
        // 符号链接模型目录拒绝删除（不跟随链接）
        #[cfg(unix)]
        {
            let outside = dir.join("outside");
            fs::create_dir_all(&outside).unwrap();
            fs::write(outside.join("keep.txt"), b"keep").unwrap();
            std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
            assert!(remove_model_in(&root, "link", None).is_err());
            assert!(outside.join("keep.txt").is_file());
            assert!(!list_models_in(&root, None).unwrap().iter().any(|m| m.name == "link"));
        }
        // 未使用模型可删除（目录与清单一并移除）
        let removed = remove_model_in(&root, "demo", None).unwrap();
        assert_eq!(removed, demo_dir);
        assert!(!demo_dir.exists());
        let after = list_models_in(&root, None).unwrap();
        assert_eq!(after.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["broken"]);
        // 空/不存在的根目录列表为空而不是报错
        assert!(list_models_in(&dir.join("no-such-root"), None).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_voice_key_normalizes_and_matches() {
        assert_eq!(normalize_key("alt").unwrap(), "alt");
        assert_eq!(normalize_key("LEFT").unwrap(), "left");
        assert_eq!(normalize_key("f9").unwrap(), "F9");
        assert_eq!(normalize_key("0xffc6").unwrap(), "F9");
        assert_eq!(normalize_key("Control_R").unwrap(), "Control_R");
        assert_eq!(normalize_key("ctrl_r").unwrap(), "Control_R");
        assert_eq!(normalize_key("pageup").unwrap(), "Page_Up");
        assert_eq!(normalize_key("a").unwrap(), "a");
        assert_eq!(normalize_key("A").unwrap(), "A");
        assert_eq!(normalize_key("0x61").unwrap(), "a");
        assert_eq!(normalize_key("0x1008ff12").unwrap(), "0x1008ff12");
        for bad in ["", "NotAKey", "zz", "0x", "0x1f", "0xzz", "0xffffffff", "Escape", "esc",
                    "enter", "Return", "space", "Shift_L", "shift_r", "KP_Enter"] {
            assert!(normalize_key(bad).is_err(), "{bad}");
        }
        let mk = |key: &str| VoiceConfig {
            recognizer: "/x".to_string(),
            model_dir: "/m".to_string(),
            timeout_secs: 30,
            key: normalize_key(key).unwrap(),
            copy_result: false,
            runtime: None,
        };
        let f9 = mk("F9");
        assert!(key_allows(&f9, 0xffc6));
        assert!(!key_allows(&f9, 0xffc5) && !key_allows(&f9, 0xffe9) && !key_allows(&f9, 0xffea));
        assert_eq!(key_label(&f9.key), "自定义键 F9");
        let ctrl_r = mk("Control_R");
        assert!(key_allows(&ctrl_r, 0xffe4) && !key_allows(&ctrl_r, 0xffe3));
        assert_eq!(key_label(&ctrl_r.key), "自定义键 Control_R");
        let ch = mk("a");
        assert!(key_allows(&ch, 0x61) && !key_allows(&ch, 0x41));
        assert_eq!(key_label(&ch.key), "自定义键 a");
        let raw = mk("0x1008ff12");
        assert!(key_allows(&raw, 0x1008ff12));
        assert_eq!(key_label("off"), "关闭（仅命令行）");
        assert_eq!(key_label("alt"), "Alt（左/右均可）");
        // 手工写入的别名键在 load 时规范化
        let dir = tmp_dir("key");
        let model = dir.join("m");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("m.bin"), b"x").unwrap();
        let rec = dir.join("r.sh");
        fs::write(&rec, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&rec, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = dir.join("v.conf");
        fs::write(
            &path,
            format!(
                "Recognizer={}\nModelDir={}\nKey=0xffc6\nCopyResult=False\n",
                rec.display(),
                model.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(loaded.key, "F9");
        assert_eq!(loaded.timeout_secs, DEFAULT_TIMEOUT_SECS);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_validation_and_archive_checks() {
        assert!(valid_download_url("https://example.test/model.tar.gz").is_ok());
        assert!(valid_download_url("http://example.test/model.tar.gz").is_ok());
        for bad in ["", "ftp://example.test/m", "file:///etc/passwd", "https://example.test/a b", "https://x/\n", "-x"] {
            assert!(valid_download_url(bad).is_err(), "{bad}");
        }
        let ok_hash = "A".repeat(64);
        assert_eq!(normalize_sha256(&ok_hash).unwrap(), "a".repeat(64));
        assert!(normalize_sha256("abc").is_err());
        assert!(normalize_sha256(&"g".repeat(64)).is_err());
        assert!(normalize_sha256(&format!("{} ", "0".repeat(64))).is_ok());
        assert!(normalize_sha256(&"0".repeat(65)).is_err());
        for good in ["model.onnx", "sub/a.txt", "./a", "a/", "模型.bin"] {
            assert!(archive_entry_safe(good), "{good}");
        }
        for bad in ["", "/etc/passwd", "../a", "a/../../b", "a/..", "a\nb"] {
            assert!(!archive_entry_safe(bad), "{bad}");
        }
        assert_eq!(curl_config_quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }
}
