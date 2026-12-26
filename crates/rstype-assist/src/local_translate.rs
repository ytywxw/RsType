//! 本地翻译器后端（可选；默认仍为 BYOK）。
//!
//! - 配置 `~/.config/rstype/translate-local.conf`（权限 0600；`RSTYPE_TRANSLATE_LOCAL_CONFIG` 可覆盖路径，测试/高级场景）：
//!   `Translator=<绝对路径可执行文件>` 或 `Runtime=<内置运行时 JSON>`、`ModelDir=<绝对路径模型目录>`、`TimeoutSecs=<5–300>`。
//! - 本地翻译器协议：`<Translator> <ModelDir> --target <en|zh> --tone <natural|formal>`，
//!   或内置运行时描述符（参数模板占位符 `{model_dir}`/`{target}`/`{tone}`）；
//!   源文本经 **stdin** 传入（UTF-8，不进入命令行参数与环境变量），stdout 输出译文；
//!   不经过 shell；非 0 退出或空输出视为失败；超时强制终止。
//! - 本地翻译完全在本机完成，不联网、不读取 BYOK；模型不随主包、不静默下载。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rstype_config::{Config, TranslateTarget};

use crate::runtime::{RuntimeSpec, TRANSLATE_PLACEHOLDERS};
pub use crate::model_store::{DownloadResult, ModelSummary};

pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

/// 本地翻译器配置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalTranslateConfig {
    pub translator: String,
    pub model_dir: String,
    pub timeout_secs: u64,
    /// 可选内置运行时描述符（替代外部翻译器路径；`Translator` 可留空）。
    pub runtime: Option<RuntimeSpec>,
}

impl Default for LocalTranslateConfig {
    fn default() -> Self {
        Self {
            translator: String::new(),
            model_dir: String::new(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            runtime: None,
        }
    }
}

/// 本地翻译配置文件路径。
pub fn default_config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RSTYPE_TRANSLATE_LOCAL_CONFIG").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    rstype_core::paths::config_dir().join("translate-local.conf")
}

/// 本地翻译模型根目录：`$XDG_DATA_HOME/rstype/models/translate`
/// （`RSTYPE_TRANSLATE_MODELS` 可覆盖，仅测试/高级场景）。
pub fn models_root() -> PathBuf {
    if let Some(p) = std::env::var_os("RSTYPE_TRANSLATE_MODELS").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    rstype_core::paths::data_dir().join("models").join("translate")
}

/// 离线导入本地翻译模型目录到 `models_root()/<name>`（SHA256 清单校验）。
pub fn import_model(src: &Path, name: Option<&str>) -> Result<PathBuf, String> {
    crate::model_store::import_into(&models_root(), src, name)
}

/// 校验已导入本地翻译模型的 SHA256 清单。
pub fn verify_model(name: &str) -> Result<(), String> {
    crate::model_store::verify_in(&models_root(), name)
}

/// 列出已导入本地翻译模型（只读元数据；正在被本地翻译配置使用的标记 active）。
pub fn list_models() -> Result<Vec<ModelSummary>, String> {
    let active = load(&default_config_path())
        .ok()
        .flatten()
        .map(|v| PathBuf::from(v.model_dir));
    crate::model_store::list_in(&models_root(), active.as_deref())
}

/// 删除已导入本地翻译模型目录及校验清单（不可恢复）；使用中的模型拒绝删除。
pub fn remove_model(name: &str) -> Result<PathBuf, String> {
    let active = load(&default_config_path())?.map(|v| PathBuf::from(v.model_dir));
    crate::model_store::remove_in(
        &models_root(),
        name,
        active.as_deref(),
        "翻译",
        "rstype-assist translate-local clear",
    )
}

/// 显式下载 tar 归档并导入为本地翻译模型（断点续传 + SHA256 + 安全解压）。
pub fn download_model(url: &str, name: &str, expected_sha: &str) -> Result<DownloadResult, String> {
    crate::model_store::download_into(
        &models_root(),
        url,
        name,
        expected_sha,
        "translate-local remove-model",
    )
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

/// 校验配置；失败给出可操作的原因。
pub fn validate(v: &LocalTranslateConfig) -> Result<(), String> {
    if let Some(rt) = &v.runtime {
        rt.validate(TRANSLATE_PLACEHOLDERS)
            .map_err(|e| format!("本地翻译内置运行时无效: {e}"))?;
    } else {
        let tr = v.translator.trim();
        if tr.is_empty() {
            return Err("本地翻译器路径不能为空".to_string());
        }
        if tr.chars().any(|c| c.is_control()) {
            return Err("本地翻译器路径包含非法控制字符".to_string());
        }
        if !Path::new(tr).is_absolute() {
            return Err("本地翻译器路径需为绝对路径".to_string());
        }
        if !Path::new(tr).is_file() {
            return Err(format!("本地翻译器不存在: {tr}"));
        }
        if !is_executable(Path::new(tr)) {
            return Err(format!("本地翻译器不可执行: {tr}"));
        }
    }
    let dir = v.model_dir.trim();
    if dir.is_empty() {
        return Err("本地翻译模型目录不能为空".to_string());
    }
    if dir.chars().any(|c| c.is_control()) {
        return Err("本地翻译模型目录包含非法控制字符".to_string());
    }
    if !Path::new(dir).is_absolute() {
        return Err("本地翻译模型目录需为绝对路径".to_string());
    }
    if !Path::new(dir).is_dir() {
        return Err(format!("本地翻译模型目录不存在: {dir}"));
    }
    if !crate::voice::model_dir_has_files(Path::new(dir)) {
        return Err(format!("本地翻译模型目录为空: {dir}"));
    }
    if !(5..=300).contains(&v.timeout_secs) {
        return Err("本地翻译超时应在 5–300 秒之间".to_string());
    }
    Ok(())
}

/// 配置是否可用于运行（不检查模块开关）。
pub fn config_usable(v: &LocalTranslateConfig) -> (bool, String) {
    match validate(v) {
        Ok(()) => (true, "本地翻译器可用（本机离线翻译，不联网）".to_string()),
        Err(e) => (false, e),
    }
}

fn check_private(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(path).map_err(|e| format!("读取本地翻译配置失败: {e}"))?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "本地翻译配置文件权限过宽（当前 {:o}，需 0600）：{}；可执行 chmod 600 修复",
                mode,
                path.display()
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 读取本地翻译器配置；不存在返回 `Ok(None)`。
pub fn load(path: &Path) -> Result<Option<LocalTranslateConfig>, String> {
    if !path.exists() {
        return Ok(None);
    }
    check_private(path)?;
    let text = fs::read_to_string(path)
        .map_err(|e| format!("读取本地翻译配置 {} 失败: {e}", path.display()))?;
    let mut out = LocalTranslateConfig::default();
    let mut seen_timeout = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Translator" => out.translator = v.trim().to_string(),
            "ModelDir" => out.model_dir = v.trim().to_string(),
            "TimeoutSecs" => {
                if let Ok(n) = v.trim().parse::<u64>() {
                    out.timeout_secs = n;
                    seen_timeout = true;
                }
            }
            "Runtime" => {
                let spec = RuntimeSpec::parse(v, TRANSLATE_PLACEHOLDERS)
                    .map_err(|e| format!("本地翻译配置无效（{}）: {e}", path.display()))?;
                out.runtime = Some(spec);
            }
            _ => {}
        }
    }
    if !seen_timeout {
        out.timeout_secs = DEFAULT_TIMEOUT_SECS;
    }
    validate(&out).map_err(|e| format!("本地翻译配置无效（{}）: {e}", path.display()))?;
    Ok(Some(out))
}

/// 保存本地翻译器配置（0600 原子写）。
pub fn save(path: &Path, cfg: &LocalTranslateConfig) -> Result<(), String> {
    let mut cfg = cfg.clone();
    cfg.translator = cfg.translator.trim().to_string();
    cfg.model_dir = cfg.model_dir.trim().to_string();
    validate(&cfg)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("conf.tmp");
    let mut body = format!(
        "# RsType 本地翻译器配置（0600；本机离线翻译，不联网）\nTranslator={}\nModelDir={}\nTimeoutSecs={}\n",
        cfg.translator, cfg.model_dir, cfg.timeout_secs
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
            .map_err(|e| format!("写入本地翻译配置临时文件失败: {e}"))?;
        f.write_all(body.as_bytes())
            .map_err(|e| format!("写入本地翻译配置失败: {e}"))?;
        f.sync_all().ok();
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, body).map_err(|e| format!("写入本地翻译配置失败: {e}"))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("保存本地翻译配置失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置本地翻译配置权限失败: {e}"))?;
    }
    Ok(())
}

/// 清除本地翻译器配置；不存在视为成功。
pub fn clear(path: &Path) -> Result<bool, String> {
    if path.exists() {
        fs::remove_file(path).map_err(|e| format!("删除本地翻译配置失败: {e}"))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// 本地翻译器协议超时执行：源文本经 stdin 传入，stdout 读取译文。
/// 不把原文放入命令行参数或环境变量；错误信息不回显原文/输出内容。
fn run_translator(
    v: &LocalTranslateConfig,
    text: &str,
    target: &str,
    tone: &str,
) -> Result<String, String> {
    let mut cmd = if let Some(rt) = &v.runtime {
        let exe = crate::runtime::resolve_executable(&rt.command)
            .ok_or_else(|| format!("启动本地翻译器失败：运行时命令不可执行 {}", rt.command))?;
        let args = rt.render_args(&[
            ("model_dir", &v.model_dir),
            ("target", target),
            ("tone", tone),
        ]);
        let mut c = Command::new(exe);
        c.args(args);
        c
    } else {
        let mut c = Command::new(&v.translator);
        c.arg(&v.model_dir)
            .arg("--target")
            .arg(target)
            .arg("--tone")
            .arg(tone);
        c
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("启动本地翻译器失败: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(text.as_bytes()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("向本地翻译器写入原文失败: {e}"));
        }
    }
    let start = Instant::now();
    let timeout = Duration::from_secs(v.timeout_secs.max(1));
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("本地翻译超时（{} 秒）", v.timeout_secs));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("等待本地翻译器失败: {e}"));
            }
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("读取本地翻译器输出失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "本地翻译失败（退出码 {:?}）",
            out.status.code()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return Err("本地翻译器未返回译文（stdout 为空）".to_string());
    }
    Ok(text)
}

/// 判定翻译方向与语气（与 BYOK 后端保持一致）：返回 (target, tone)。
pub fn target_and_tone(cfg: &Config, text: &str) -> (&'static str, &'static str) {
    let to_en = match cfg.assist_translate_target {
        TranslateTarget::Auto => text.chars().any(crate::service::is_cjk),
        TranslateTarget::English => true,
        TranslateTarget::Chinese => false,
    };
    let tone = if cfg.assist_translate_formal {
        "formal"
    } else {
        "natural"
    };
    (if to_en { "en" } else { "zh" }, tone)
}

/// 调用本地翻译器翻译文本（调用方需已校验模块开启/同意与配置可用性）。
pub fn translate(
    text: &str,
    cfg: &Config,
    v: &LocalTranslateConfig,
) -> Result<String, String> {
    let (target, tone) = target_and_tone(cfg, text);
    run_translator(v, text, target, tone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rstype-assist-lt-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> String {
        let p = dir.join(name);
        fs::write(&p, body).unwrap();
        let mut perms = fs::metadata(&p).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&p, perms).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn sample_cfg(dir: &Path, translator: String) -> LocalTranslateConfig {
        let model = dir.join("model");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("weights.bin"), b"model").unwrap();
        LocalTranslateConfig {
            translator,
            model_dir: model.to_string_lossy().into_owned(),
            timeout_secs: 10,
            runtime: None,
        }
    }

    #[test]
    fn config_roundtrip_permissions_and_validation() {
        let dir = tmp_dir("cfg");
        let tr = write_script(&dir, "tr.sh", "#!/bin/sh\nexit 0\n");
        let cfg = sample_cfg(&dir, tr);
        let path = dir.join("translate-local.conf");
        save(&path, &cfg).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(load(&path).unwrap(), Some(cfg.clone()));
        // 权限过宽拒绝读取
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let err = load(&path).unwrap_err();
        assert!(err.contains("权限过宽"), "{err}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        // 非法配置拒绝保存/校验
        let mut bad = cfg.clone();
        bad.translator = "relative/tr".to_string();
        assert!(save(&path, &bad).unwrap_err().contains("绝对路径"));
        let mut bad = cfg.clone();
        bad.model_dir = dir.join("empty-model").to_string_lossy().into_owned();
        fs::create_dir_all(&bad.model_dir).unwrap();
        assert!(save(&path, &bad).unwrap_err().contains("为空"));
        let mut bad = cfg.clone();
        bad.timeout_secs = 4;
        assert!(validate(&bad).unwrap_err().contains("5–300"));
        assert!(clear(&path).unwrap());
        assert!(!clear(&path).unwrap());
        assert_eq!(load(&path).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn protocol_passes_text_via_stdin_and_args_via_argv() {
        let dir = tmp_dir("proto");
        let log = dir.join("calls.log");
        let tr = write_script(
            &dir,
            "tr.sh",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\ncat > \"{}.stdin\"\nprintf '译文结果\\n'\n",
                log.display(),
                log.display()
            ),
        );
        let mut cfg = sample_cfg(&dir, tr);
        let mut app = Config::default();
        let out = translate("你好，世界", &app, &cfg).unwrap();
        assert_eq!(out, "译文结果");
        let args = fs::read_to_string(&log).unwrap();
        let arg_lines: Vec<&str> = args.lines().collect();
        assert_eq!(arg_lines[0], cfg.model_dir);
        assert_eq!(&arg_lines[1..], ["--target", "en", "--tone", "natural"]);
        // 原文只在 stdin 中，不出现在命令行参数里
        assert!(!args.contains("你好"), "原文不应进入命令行参数: {args}");
        let stdin_seen = fs::read_to_string(format!("{}.stdin", log.display())).unwrap();
        assert_eq!(stdin_seen, "你好，世界");
        // 非中文 → 简体中文；强制目标/正式语气
        translate("hello world", &app, &cfg).unwrap();
        let args = fs::read_to_string(&log).unwrap();
        assert!(args.contains("--target\nzh\n--tone\nnatural"), "{args}");
        app.assist_translate_target = TranslateTarget::Chinese;
        app.assist_translate_formal = true;
        translate("你好", &app, &cfg).unwrap();
        let args = fs::read_to_string(&log).unwrap();
        assert!(args.contains("--target\nzh\n--tone\nformal"), "{args}");
        app.assist_translate_target = TranslateTarget::English;
        app.assist_translate_formal = false;
        translate("你好", &app, &cfg).unwrap();
        let args = fs::read_to_string(&log).unwrap();
        assert!(args.contains("--target\nen\n--tone\nnatural"), "{args}");

        // 失败退出与空输出
        let fail = write_script(&dir, "fail.sh", "#!/bin/sh\nexit 7\n");
        cfg.translator = fail;
        let err = translate("你好", &app, &cfg).unwrap_err();
        assert!(err.contains("退出码") && err.contains('7'), "{err}");
        assert!(!err.contains("你好"), "错误信息不回显原文: {err}");
        let empty = write_script(&dir, "empty.sh", "#!/bin/sh\nexit 0\n");
        cfg.translator = empty;
        let err = translate("你好", &app, &cfg).unwrap_err();
        assert!(err.contains("stdout 为空"), "{err}");
        // 超时终止（直接构造短超时，绕过 5–300 校验）
        let slow = write_script(&dir, "slow.sh", "#!/bin/sh\nsleep 5\n");
        cfg.translator = slow;
        cfg.timeout_secs = 1;
        let err = translate("你好", &app, &cfg).unwrap_err();
        assert!(err.contains("超时"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
