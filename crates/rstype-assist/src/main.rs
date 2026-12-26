//! rstype-assist：RsType 内置智能助手 CLI（语音转文字 / 翻译 / 语音整理后端，默认关闭）。
//!
//! 用法：
//! ```text
//! rstype-assist status [--json]
//! rstype-assist enable <voice|translate|polish> [--consent]
//! rstype-assist disable <voice|translate|polish>
//! rstype-assist byok set --base-url URL --model MODEL (--api-key KEY | --api-key-stdin | 环境变量 RSTYPE_BYOK_KEY) [--timeout 30]
//! rstype-assist byok status [--json]
//! rstype-assist byok clear
//! rstype-assist translate <文本 | ->        # "-" 表示从标准输入读取（按 AssistTranslateBackend）
//! rstype-assist translate-local configure --translator PATH --model-dir DIR [--timeout 60]
//! rstype-assist translate-local status [--json]
//! rstype-assist translate-local clear
//! rstype-assist translate-local import-model <目录> [--name 名字]
//! rstype-assist translate-local download-model <URL> --name 名字 --sha256 SHA256
//! rstype-assist translate-local models [--json] [--verify]
//! rstype-assist translate-local remove-model <名字>
//! rstype-assist polish <文本 | ->          # 仅用于语音转文字后的整理（去口水话等）
//! rstype-assist voice configure --recognizer PATH --model-dir DIR [--timeout 60]
//! rstype-assist voice import-model <目录> [--name 名字]
//! rstype-assist voice download-model <URL> --name 名字 --sha256 SHA256
//! rstype-assist voice models [--json] [--verify]
//! rstype-assist voice remove-model <名字>
//! rstype-assist voice catalog [--json]
//! rstype-assist voice install-catalog <条目id> [--consent]
//! rstype-assist voice transcribe [--wav PATH] [--seconds 10]
//! rstype-assist voice status [--json]
//! ```

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use rstype_assist::byok::{self, ByokConfig};
use rstype_assist::json;
use rstype_assist::local_translate;
use rstype_assist::model_catalog;
use rstype_assist::model_store::{DownloadResult, ModelSummary};
use rstype_assist::runtime::{RuntimeSpec, TRANSLATE_PLACEHOLDERS, VOICE_PLACEHOLDERS};
use rstype_assist::service::{self, Module};
use rstype_assist::voice::{self, VoiceConfig};
use rstype_config::Config;

const USAGE: &str = "用法:
  rstype-assist status [--json]
  rstype-assist enable <voice|translate|polish> [--consent]
  rstype-assist disable <voice|translate|polish>
  rstype-assist byok set --base-url URL --model MODEL (--api-key KEY | --api-key-stdin | 环境变量 RSTYPE_BYOK_KEY) [--timeout 30]
  rstype-assist byok status [--json]
  rstype-assist byok clear
  rstype-assist translate <文本 | ->       # '-' 从标准输入读取（按配置使用 BYOK 或本地翻译器）
  rstype-assist translate-local status [--json]
  rstype-assist translate-local configure --translator PATH --model-dir DIR [--timeout 60]
  rstype-assist translate-local clear
  rstype-assist translate-local import-model <目录> [--name 名字]
  rstype-assist translate-local download-model <URL> --name 名字 --sha256 <64位SHA256>
  rstype-assist translate-local models [--json] [--verify]
  rstype-assist translate-local remove-model <名字>
  rstype-assist polish <文本 | ->          # 仅用于语音转文字整理（去口水话/补标点）
  rstype-assist voice status [--json]
  rstype-assist voice configure --recognizer PATH --model-dir DIR [--timeout 60] [--key alt|left|right|off|键名] [--copy-result on|off]
  rstype-assist voice import-model <目录> [--name 名字]
  rstype-assist voice download-model <URL> --name 名字 --sha256 <64位SHA256>
  rstype-assist voice models [--json] [--verify]
  rstype-assist voice remove-model <名字>
  rstype-assist voice catalog [--json]
  rstype-assist voice install-catalog <条目id> [--consent]
  rstype-assist voice clear
  rstype-assist voice transcribe [--wav PATH] [--seconds 10]
说明: 内置智能助手默认全部关闭；语音转文字为本地离线识别（录音不上传）；翻译在输入框/候选条「译」模式中发送（默认 BYOK，可选本机离线本地翻译器）；AI 润色仅用于语音转文字后的整理（开关打开后每次识别完成自动触发）；仅显式调用时发送到你配置的 BYOK 接口或本地翻译器。";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rstype-assist: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    match cmd {
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "status" => cmd_status(rest),
        "enable" => cmd_enable(rest),
        "disable" => cmd_disable(rest),
        "byok" => cmd_byok(rest),
        "translate" => cmd_translate(rest),
        "translate-local" => cmd_translate_local(rest),
        "polish" => cmd_polish(rest),
        "voice" => cmd_voice(rest),
        other => Err(format!("未知子命令: {other}\n{USAGE}")),
    }
}

fn read_text(args: &[String]) -> Result<String, String> {
    if args.is_empty() {
        return Err("缺少文本（可用 - 从标准输入读取）".to_string());
    }
    if args.len() == 1 && args[0] == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| format!("读取标准输入失败: {e}"))?;
        return Ok(s);
    }
    Ok(args.join(" "))
}

fn cmd_status(args: &[String]) -> Result<(), String> {
    let as_json = args.iter().any(|a| a == "--json");
    let cfg = rstype_config::load_effective_config();
    let byok_path = byok::default_path();
    let loaded = byok::load(&byok_path);
    let (byok_ok, byok_err) = match &loaded {
        Ok(v) => (v.clone(), None),
        Err(e) => (None, Some(e.clone())),
    };
    let statuses = service::module_statuses(&cfg, byok_ok.is_some());
    if as_json {
        let mut out = String::from("{\"modules\":[");
        for (i, s) in statuses.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":{},\"name\":{},\"enabled\":{},\"consented\":{},\"available\":{},\"detail\":{}}}",
                json::escape_string(s.id),
                json::escape_string(s.name),
                s.enabled,
                s.consented,
                s.available,
                json::escape_string(&s.detail)
            ));
        }
        out.push_str(&format!(
            "],\"translate_backend\":{},\"byok\":",
            json::escape_string(match cfg.assist_translate_backend {
                rstype_config::TranslateBackend::Byok => "Byok",
                rstype_config::TranslateBackend::Local => "Local",
            })
        ));
        match (&byok_ok, &byok_err) {
            (Some(b), _) => out.push_str(&format!(
                "{{\"configured\":true,\"base_url\":{},\"model\":{},\"key_hint\":{},\"timeout_secs\":{}}}",
                json::escape_string(&b.base_url),
                json::escape_string(&b.model),
                json::escape_string(&byok::mask_key(&b.api_key)),
                b.timeout_secs
            )),
            (None, Some(err)) => out.push_str(&format!(
                "{{\"configured\":false,\"error\":{}}}",
                json::escape_string(err)
            )),
            (None, None) => out.push_str("{\"configured\":false}"),
        }
        out.push('}');
        println!("{out}");
        return Ok(());
    }
    println!("智能助手模块（默认全部关闭）：");
    for s in &statuses {
        println!(
            "- {} ({})：{}；{}；{} — {}",
            s.name,
            s.id,
            if s.enabled { "已开启" } else { "已关闭" },
            if s.consented { "已同意" } else { "未同意" },
            if s.available { "可用" } else { "不可用" },
            s.detail
        );
    }
    match (&byok_ok, &byok_err) {
        (Some(b), _) => println!(
            "BYOK：已配置（{} | 模型 {} | 密钥 {} | 超时 {}s；配置文件 {}，0600）",
            b.base_url,
            b.model,
            byok::mask_key(&b.api_key),
            b.timeout_secs,
            byok_path.display()
        ),
        (None, Some(e)) => println!("BYOK：配置无效 — {e}"),
        (None, None) => println!("BYOK：未配置（rstype-assist byok set ...）"),
    }
    Ok(())
}

fn save_cfg(cfg: &Config) -> Result<(), String> {
    let path = rstype_core::paths::config_path();
    cfg.save(&path)
        .map_err(|e| format!("保存配置 {} 失败: {e}", path.display()))
}

fn module_arg(args: &[String]) -> Result<Module, String> {
    let id = args.first().ok_or("缺少模块 id（voice|translate|polish）")?;
    Module::from_id(id).ok_or_else(|| format!("未知模块: {id}（可选 voice|translate|polish）"))
}

fn cmd_enable(args: &[String]) -> Result<(), String> {
    let m = module_arg(args)?;
    let consent = args.iter().skip(1).any(|a| a == "--consent");
    let mut cfg = rstype_config::load_effective_config();
    service::enable_module(&mut cfg, m, consent)?;
    save_cfg(&cfg)?;
    println!(
        "已开启{}（同意记录：{}）。配置：{}",
        m.name(),
        if m.consented(&cfg) { "已同意" } else { "未同意" },
        rstype_core::paths::config_path().display()
    );
    Ok(())
}

fn cmd_disable(args: &[String]) -> Result<(), String> {
    let m = module_arg(args)?;
    let mut cfg = rstype_config::load_effective_config();
    service::disable_module(&mut cfg, m);
    save_cfg(&cfg)?;
    println!("已关闭{}（保留同意记录）。", m.name());
    Ok(())
}

fn cmd_byok(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("");
    let rest = if args.is_empty() { &args[..0] } else { &args[1..] };
    match sub {
        "set" => {
            let mut base_url: Option<String> = None;
            let mut model: Option<String> = None;
            let mut api_key: Option<String> = None;
            let mut key_stdin = false;
            let mut timeout: u64 = 30;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--base-url" => {
                        base_url = rest.get(i + 1).cloned();
                        i += 2;
                    }
                    "--model" => {
                        model = rest.get(i + 1).cloned();
                        i += 2;
                    }
                    "--api-key" => {
                        api_key = rest.get(i + 1).cloned();
                        i += 2;
                    }
                    "--api-key-stdin" => {
                        key_stdin = true;
                        i += 1;
                    }
                    "--timeout" => {
                        timeout = rest
                            .get(i + 1)
                            .and_then(|s| s.parse().ok())
                            .ok_or("--timeout 需为整数秒（5–120）")?;
                        i += 2;
                    }
                    other => return Err(format!("未知参数: {other}")),
                }
            }
            if key_stdin {
                let mut s = String::new();
                std::io::stdin()
                    .read_to_string(&mut s)
                    .map_err(|e| format!("读取密钥失败: {e}"))?;
                api_key = Some(s.trim().to_string());
            }
            let api_key = api_key.or_else(|| {
                std::env::var("RSTYPE_BYOK_KEY")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
            });
            let cfg = ByokConfig {
                base_url: base_url.ok_or("缺少 --base-url")?,
                model: model.ok_or("缺少 --model")?,
                api_key: api_key.ok_or(
                    "缺少密钥（推荐 --api-key-stdin 或环境变量 RSTYPE_BYOK_KEY，避免出现在命令历史）",
                )?,
                timeout_secs: timeout,
            };
            let path = byok::default_path();
            byok::save(&path, &cfg)?;
            let cfg = byok::normalized(cfg);
            println!(
                "已保存 BYOK 配置（0600）：{} | 模型 {} | 密钥 {} | 超时 {}s\n路径：{}",
                cfg.base_url,
                cfg.model,
                byok::mask_key(&cfg.api_key),
                cfg.timeout_secs,
                path.display()
            );
            Ok(())
        }
        "status" => {
            let path = byok::default_path();
            let as_json = rest.iter().any(|a| a == "--json");
            match byok::load(&path) {
                Ok(Some(b)) => {
                    if as_json {
                        println!(
                            "{{\"configured\":true,\"base_url\":{},\"model\":{},\"key_hint\":{},\"timeout_secs\":{}}}",
                            json::escape_string(&b.base_url),
                            json::escape_string(&b.model),
                            json::escape_string(&byok::mask_key(&b.api_key)),
                            b.timeout_secs
                        );
                    } else {
                        println!(
                            "BYOK 已配置：{} | 模型 {} | 密钥 {} | 超时 {}s\n路径：{}",
                            b.base_url,
                            b.model,
                            byok::mask_key(&b.api_key),
                            b.timeout_secs,
                            path.display()
                        );
                    }
                    Ok(())
                }
                Ok(None) => {
                    if as_json {
                        println!("{{\"configured\":false}}");
                    } else {
                        println!("BYOK 未配置（rstype-assist byok set --base-url ... --model ...）");
                    }
                    Ok(())
                }
                Err(e) => {
                    if as_json {
                        println!(
                            "{{\"configured\":false,\"error\":{}}}",
                            json::escape_string(&e)
                        );
                    }
                    Err(e)
                }
            }
        }
        "clear" => {
            let path = byok::default_path();
            if byok::clear(&path)? {
                println!("已清除 BYOK 配置：{}", path.display());
            } else {
                println!("BYOK 未配置，无需清除。");
            }
            Ok(())
        }
        "" => Err(format!("缺少 byok 子命令（set|status|clear）\n{USAGE}")),
        other => Err(format!("未知 byok 子命令: {other}")),
    }
}

fn cmd_translate(args: &[String]) -> Result<(), String> {
    let text = read_text(args)?;
    let cfg = rstype_config::load_effective_config();
    let byok_path: PathBuf = byok::default_path();
    let local_path = local_translate::default_config_path();
    let out = service::translate_with(
        &text,
        &cfg,
        &byok_path,
        &local_path,
        &service::curl_bin(),
    )?;
    println!("{out}");
    Ok(())
}

fn translate_local_status_json() -> String {
    let path = local_translate::default_config_path();
    match local_translate::load(&path) {
        Ok(Some(v)) => {
            let (usable, detail) = local_translate::config_usable(&v);
            let (rt_flag, rt_label) = match &v.runtime {
                Some(rt) => (true, rt.label()),
                None => (false, String::new()),
            };
            format!(
                "{{\"configured\":true,\"translator\":{},\"model_dir\":{},\"timeout_secs\":{},\"usable\":{},\"detail\":{},\"config_path\":{},\"models_root\":{},\"runtime\":{},\"runtime_label\":{}}}",
                json::escape_string(&v.translator),
                json::escape_string(&v.model_dir),
                v.timeout_secs,
                usable,
                json::escape_string(&detail),
                json::escape_string(&path.display().to_string()),
                json::escape_string(&local_translate::models_root().display().to_string()),
                rt_flag,
                json::escape_string(&rt_label)
            )
        }
        Ok(None) => format!(
            "{{\"configured\":false,\"usable\":false,\"config_path\":{},\"models_root\":{}}}",
            json::escape_string(&path.display().to_string()),
            json::escape_string(&local_translate::models_root().display().to_string())
        ),
        Err(e) => format!(
            "{{\"configured\":false,\"usable\":false,\"error\":{},\"config_path\":{},\"models_root\":{}}}",
            json::escape_string(&e),
            json::escape_string(&path.display().to_string()),
            json::escape_string(&local_translate::models_root().display().to_string())
        ),
    }
}

fn cmd_translate_local(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("");
    let rest = if args.is_empty() { &args[..0] } else { &args[1..] };
    match sub {
        "status" => {
            if rest.iter().any(|a| a == "--json") {
                println!("{}", translate_local_status_json());
                return Ok(());
            }
            let path = local_translate::default_config_path();
            match local_translate::load(&path) {
                Ok(Some(v)) => {
                    let who = if !v.translator.is_empty() {
                        v.translator.clone()
                    } else if let Some(rt) = &v.runtime {
                        format!("内置运行时 {}", rt.label())
                    } else {
                        String::new()
                    };
                    println!(
                        "本地翻译器：{} | 模型目录 {} | 超时 {}s\n配置：{}（0600）",
                        who,
                        v.model_dir,
                        v.timeout_secs,
                        path.display()
                    );
                }
                Ok(None) => println!(
                    "本地翻译器：未配置（rstype-assist translate-local configure --translator ... --model-dir ...）\n配置路径：{} · 模型根目录：{}",
                    path.display(),
                    local_translate::models_root().display()
                ),
                Err(e) => println!("本地翻译器：配置无效 — {e}"),
            }
            Ok(())
        }
        "configure" => {
            let mut translator: Option<String> = None;
            let mut model_dir: Option<String> = None;
            let mut timeout: Option<u64> = None;
            let mut runtime_arg: Option<String> = None;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--translator" => {
                        translator = rest.get(i + 1).cloned();
                        i += 2;
                    }
                    "--runtime" => {
                        runtime_arg = rest.get(i + 1).cloned();
                        i += 2;
                    }
                    "--model-dir" => {
                        model_dir = rest.get(i + 1).cloned();
                        i += 2;
                    }
                    "--timeout" => {
                        timeout = Some(
                            rest.get(i + 1)
                                .and_then(|s| s.parse().ok())
                                .ok_or("--timeout 需为整数秒（5–300）")?,
                        );
                        i += 2;
                    }
                    other => return Err(format!("未知参数: {other}")),
                }
            }
            let path = local_translate::default_config_path();
            let existing = local_translate::load(&path).ok().flatten();
            let runtime = if let Some(txt) = runtime_arg {
                Some(
                    RuntimeSpec::parse(&txt, TRANSLATE_PLACEHOLDERS)
                        .map_err(|e| format!("--runtime 无效: {e}"))?,
                )
            } else if translator.is_none() {
                existing.as_ref().and_then(|v| v.runtime.clone())
            } else {
                None
            };
            if translator.is_none() && runtime.is_none() {
                return Err("缺少 --translator（或 --runtime <JSON>，或在已有内置运行时配置上仅更新模型目录/超时）".to_string());
            }
            let external = translator.is_some();
            let cfg = local_translate::LocalTranslateConfig {
                translator: translator.unwrap_or_default(),
                model_dir: model_dir.ok_or("缺少 --model-dir")?,
                timeout_secs: timeout
                    .or_else(|| {
                        if external {
                            None
                        } else {
                            existing.as_ref().map(|v| v.timeout_secs)
                        }
                    })
                    .unwrap_or(local_translate::DEFAULT_TIMEOUT_SECS),
                runtime,
            };
            local_translate::save(&path, &cfg)?;
            let who = if !cfg.translator.trim().is_empty() {
                cfg.translator.trim().to_string()
            } else {
                format!("内置运行时 {}", cfg.runtime.as_ref().map(|r| r.label()).unwrap_or_default())
            };
            println!(
                "已保存本地翻译器配置（0600）：{} | 模型目录 {} | 超时 {}s\n路径：{}",
                who,
                cfg.model_dir.trim(),
                cfg.timeout_secs,
                path.display()
            );
            Ok(())
        }
        "clear" => {
            let path = local_translate::default_config_path();
            if local_translate::clear(&path)? {
                println!("已清除本地翻译器配置：{}", path.display());
            } else {
                println!("本地翻译器未配置，无需清除。");
            }
            Ok(())
        }
        "import-model" => cmd_model_import(ModelKind::Translate, rest),
        "download-model" => cmd_model_download(ModelKind::Translate, rest),
        "models" => cmd_model_models(ModelKind::Translate, rest),
        "remove-model" => cmd_model_remove(ModelKind::Translate, rest),
        "catalog" => cmd_model_catalog(ModelKind::Translate, rest),
        "install-catalog" => cmd_model_install_catalog(ModelKind::Translate, rest),
        "" => Err(format!(
            "缺少 translate-local 子命令（configure|status|clear|import-model|download-model|models|remove-model|catalog|install-catalog）\n{USAGE}"
        )),
        other => Err(format!("未知 translate-local 子命令: {other}")),
    }
}

fn cmd_polish(args: &[String]) -> Result<(), String> {
    let text = read_text(args)?;
    let cfg = rstype_config::load_effective_config();
    let path = byok::default_path();
    let out = service::polish(&text, &cfg, &path, &service::curl_bin())?;
    let mut stdout = std::io::stdout();
    writeln!(stdout, "{out}").ok();
    Ok(())
}


fn cmd_voice(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("");
    let rest = if args.is_empty() { &args[..0] } else { &args[1..] };
    match sub {
        "status" => cmd_voice_status(rest),
        "configure" => cmd_voice_configure(rest),
        "clear" => {
            let path = voice::default_config_path();
            if voice::clear(&path)? {
                println!("已清除语音识别器配置：{}", path.display());
            } else {
                println!("语音识别器未配置，无需清除。");
            }
            Ok(())
        }
        "import-model" => cmd_voice_import(rest),
        "download-model" => cmd_voice_download_model(rest),
        "models" => cmd_voice_models(rest),
        "remove-model" => cmd_voice_remove_model(rest),
        "catalog" => cmd_model_catalog(ModelKind::Voice, rest),
        "install-catalog" => cmd_model_install_catalog(ModelKind::Voice, rest),
        "transcribe" => cmd_voice_transcribe(rest),
        "" => Err(format!(
            "缺少 voice 子命令（status|configure|import-model|download-model|models|remove-model|catalog|install-catalog|clear|transcribe）\n{USAGE}"
        )),
        other => Err(format!("未知 voice 子命令: {other}")),
    }
}

fn voice_status_json() -> String {
    let cfg = rstype_config::load_effective_config();
    let path = voice::default_config_path();
    let loaded = voice::load(&path);
    let (available, detail) = voice::module_available(&cfg);
    let (configured, err, cfg_part) = match &loaded {
        Ok(Some(v)) => {
            let (rt_flag, rt_label) = match &v.runtime {
                Some(rt) => (true, rt.label()),
                None => (false, String::new()),
            };
            (
                true,
                None,
                format!(
                    "\"configured\":true,\"recognizer\":{},\"model_dir\":{},\"timeout_secs\":{},\"key\":{},\"key_label\":{},\"copy_result\":{},\"runtime\":{},\"runtime_label\":{},\"config_path\":{}",
                    json::escape_string(&v.recognizer),
                    json::escape_string(&v.model_dir),
                    v.timeout_secs,
                    json::escape_string(&v.key),
                    json::escape_string(&voice::key_label(&v.key)),
                    v.copy_result,
                    rt_flag,
                    json::escape_string(&rt_label),
                    json::escape_string(&path.display().to_string())
                ),
            )
        }
        Ok(None) => (
            false,
            None,
            format!(
                "\"configured\":false,\"config_path\":{}",
                json::escape_string(&path.display().to_string())
            ),
        ),
        Err(e) => (
            false,
            Some(e.clone()),
            format!(
                "\"configured\":false,\"error\":{},\"config_path\":{}",
                json::escape_string(&e),
                json::escape_string(&path.display().to_string())
            ),
        ),
    };
    let _ = (configured, err);
    format!(
        "{{{},\"enabled\":{},\"consented\":{},\"ready\":{},\"detail\":{},\"models_root\":{}}}",
        cfg_part,
        cfg.assist_voice_enabled,
        cfg.assist_voice_consent,
        available,
        json::escape_string(&detail),
        json::escape_string(&voice::models_root().display().to_string())
    )
}

fn cmd_voice_status(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "--json") {
        println!("{}", voice_status_json());
        return Ok(());
    }
    let cfg = rstype_config::load_effective_config();
    let path = voice::default_config_path();
    let (available, detail) = voice::module_available(&cfg);
    println!(
        "语音转文字：{}；{}；{} — {}",
        if cfg.assist_voice_enabled { "已开启" } else { "已关闭" },
        if cfg.assist_voice_consent { "已同意" } else { "未同意" },
        if available { "可用" } else { "不可用" },
        detail
    );
    match voice::load(&path) {
        Ok(Some(v)) => {
            let who = if !v.recognizer.is_empty() {
                v.recognizer.clone()
            } else if let Some(rt) = &v.runtime {
                format!("内置运行时 {}", rt.label())
            } else {
                String::new()
            };
            println!(
                "本地识别器：{} | 模型目录 {} | 超时 {}s | 语音键 {} | 上屏同时复制 {}\n配置：{}（0600）",
                who,
                v.model_dir,
                v.timeout_secs,
                voice::key_label(&v.key),
                if v.copy_result { "开" } else { "关" },
                path.display()
            );
        }
        Ok(None) => println!(
            "本地识别器：未配置（rstype-assist voice configure --recognizer ... --model-dir ...）\n模型根目录：{}",
            voice::models_root().display()
        ),
        Err(e) => println!("本地识别器：配置无效 — {e}"),
    }
    Ok(())
}

fn cmd_voice_configure(args: &[String]) -> Result<(), String> {
    let mut recognizer: Option<String> = None;
    let mut model_dir: Option<String> = None;
    let mut timeout: Option<u64> = None;
    let mut key: Option<String> = None;
    let mut copy_result: Option<bool> = None;
    let mut runtime_arg: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--recognizer" => {
                recognizer = args.get(i + 1).cloned();
                i += 2;
            }
            "--runtime" => {
                runtime_arg = args.get(i + 1).cloned();
                i += 2;
            }
            "--model-dir" => {
                model_dir = args.get(i + 1).cloned();
                i += 2;
            }
            "--timeout" => {
                timeout = Some(
                    args.get(i + 1)
                        .and_then(|s| s.parse().ok())
                        .ok_or("--timeout 需为整数秒（5–300）")?,
                );
                i += 2;
            }
            "--key" => {
                key = Some(args.get(i + 1).cloned().ok_or("缺少 --key 参数值")?);
                i += 2;
            }
            "--copy-result" => {
                let v = args.get(i + 1).map(|s| s.to_ascii_lowercase());
                copy_result = Some(match v.as_deref() {
                    Some("on" | "true" | "1" | "yes") => true,
                    Some("off" | "false" | "0" | "no") => false,
                    _ => return Err("--copy-result 需为 on 或 off".to_string()),
                });
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let path = voice::default_config_path();
    let existing = voice::load(&path).ok().flatten();
    let runtime = if let Some(txt) = runtime_arg {
        Some(
            RuntimeSpec::parse(&txt, VOICE_PLACEHOLDERS)
                .map_err(|e| format!("--runtime 无效: {e}"))?,
        )
    } else if recognizer.is_none() {
        existing.as_ref().and_then(|v| v.runtime.clone())
    } else {
        None
    };
    if recognizer.is_none() && runtime.is_none() {
        return Err("缺少 --recognizer（或 --runtime <JSON>，或在已有内置运行时配置上仅更新其它参数）".to_string());
    }
    let external = recognizer.is_some();
    let cfg = VoiceConfig {
        recognizer: recognizer.unwrap_or_default(),
        model_dir: model_dir.ok_or("缺少 --model-dir")?,
        timeout_secs: timeout
            .or_else(|| {
                if external {
                    None
                } else {
                    existing.as_ref().map(|v| v.timeout_secs)
                }
            })
            .unwrap_or(voice::DEFAULT_TIMEOUT_SECS),
        key: key.unwrap_or_else(|| {
            if external {
                "alt".to_string()
            } else {
                existing
                    .as_ref()
                    .map(|v| v.key.clone())
                    .unwrap_or_else(|| "alt".to_string())
            }
        }),
        copy_result: copy_result
            .or_else(|| {
                if external {
                    None
                } else {
                    existing.as_ref().map(|v| v.copy_result)
                }
            })
            .unwrap_or(false),
        runtime,
    };
    voice::save(&path, &cfg)?;
    let who = if !cfg.recognizer.is_empty() {
        cfg.recognizer.clone()
    } else {
        format!(
            "内置运行时 {}",
            cfg.runtime.as_ref().map(|r| r.label()).unwrap_or_default()
        )
    };
    println!(
        "已保存语音识别器配置（0600）：{} | 模型 {} | 超时 {}s | 语音键 {} | 上屏同时复制 {}\n路径：{}",
        who,
        cfg.model_dir,
        cfg.timeout_secs,
        voice::key_label(&cfg.key),
        if cfg.copy_result { "开" } else { "关" },
        path.display()
    );
    Ok(())
}

#[derive(Clone, Copy)]
enum ModelKind {
    Voice,
    Translate,
}

impl ModelKind {
    fn label(self) -> &'static str {
        match self {
            ModelKind::Voice => "语音",
            ModelKind::Translate => "翻译",
        }
    }
    fn command(self) -> &'static str {
        match self {
            ModelKind::Voice => "voice",
            ModelKind::Translate => "translate-local",
        }
    }
    fn module(self) -> &'static str {
        match self {
            ModelKind::Voice => "voice",
            ModelKind::Translate => "translate",
        }
    }
    fn models_root(self) -> PathBuf {
        match self {
            ModelKind::Voice => voice::models_root(),
            ModelKind::Translate => local_translate::models_root(),
        }
    }
    fn import(self, src: &std::path::Path, name: Option<&str>) -> Result<PathBuf, String> {
        match self {
            ModelKind::Voice => voice::import_model(src, name),
            ModelKind::Translate => local_translate::import_model(src, name),
        }
    }
    fn verify(self, name: &str) -> Result<(), String> {
        match self {
            ModelKind::Voice => voice::verify_model(name),
            ModelKind::Translate => local_translate::verify_model(name),
        }
    }
    fn list(self) -> Result<Vec<ModelSummary>, String> {
        match self {
            ModelKind::Voice => voice::list_models(),
            ModelKind::Translate => local_translate::list_models(),
        }
    }
    fn remove(self, name: &str) -> Result<PathBuf, String> {
        match self {
            ModelKind::Voice => voice::remove_model(name),
            ModelKind::Translate => local_translate::remove_model(name),
        }
    }
    fn download(
        self,
        url: &str,
        name: &str,
        sha256: &str,
    ) -> Result<DownloadResult, String> {
        match self {
            ModelKind::Voice => voice::download_model(url, name, sha256),
            ModelKind::Translate => local_translate::download_model(url, name, sha256),
        }
    }
}

fn cmd_model_import(kind: ModelKind, args: &[String]) -> Result<(), String> {
    let mut src: Option<String> = None;
    let mut name: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--name" => {
                name = args.get(i + 1).cloned();
                i += 2;
            }
            a if !a.starts_with("--") && src.is_none() => {
                src = Some(a.to_string());
                i += 1;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let src = src.ok_or("缺少模型来源目录")?;
    let dest = kind.import(std::path::Path::new(&src), name.as_deref())?;
    println!(
        "已导入{}模型并完成 SHA256 校验：{}",
        kind.label(),
        dest.display()
    );
    Ok(())
}

fn cmd_model_download(kind: ModelKind, args: &[String]) -> Result<(), String> {
    let mut url: Option<String> = None;
    let mut name: Option<String> = None;
    let mut sha256: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--url" => {
                url = args.get(i + 1).cloned();
                i += 2;
            }
            "--name" => {
                name = args.get(i + 1).cloned();
                i += 2;
            }
            "--sha256" => {
                sha256 = args.get(i + 1).cloned();
                i += 2;
            }
            a if !a.starts_with("--") && url.is_none() => {
                url = Some(a.to_string());
                i += 1;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let url = url.ok_or("缺少模型归档下载地址（<URL> 或 --url）")?;
    let name = name.ok_or("缺少 --name <模型名字>")?;
    let sha256 = sha256.ok_or("缺少 --sha256 <64位SHA256>")?;
    println!(
        "开始下载{}模型归档（tar，支持断点续传；校验 SHA256 后导入）...",
        kind.label()
    );
    let res = kind.download(&url, &name, &sha256)?;
    println!(
        "已下载并导入{}模型（SHA256 校验通过{}）：{}（归档 {}）\n可运行 rstype-assist {} configure 配置该模型目录使用。",
        kind.label(),
        if res.resumed { "，断点续传" } else { "" },
        res.model.display(),
        human_size(res.bytes),
        kind.command()
    );
    Ok(())
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = bytes as f64;
    let mut i = 0usize;
    while v >= 1024.0 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn cmd_model_models(kind: ModelKind, args: &[String]) -> Result<(), String> {
    let mut as_json = false;
    let mut verify = false;
    for a in args {
        match a.as_str() {
            "--json" => as_json = true,
            "--verify" => verify = true,
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let models = kind.list()?;
    let verified: Vec<Option<bool>> = models
        .iter()
        .map(|m| if verify { Some(kind.verify(&m.name).is_ok()) } else { None })
        .collect();
    let root = kind.models_root();
    if as_json {
        let mut out = String::from("{\"models_root\":");
        out.push_str(&json::escape_string(&root.display().to_string()));
        out.push_str(",\"models\":[");
        for (i, (m, v)) in models.iter().zip(&verified).enumerate() {
            if i > 0 {
                out.push(',');
            }
            let verified_txt = match v {
                Some(true) => "true",
                Some(false) => "false",
                None => "null",
            };
            out.push_str(&format!(
                "{{\"name\":{},\"path\":{},\"size_bytes\":{},\"files\":{},\"manifest\":{},\"active\":{},\"verified\":{}}}",
                json::escape_string(&m.name),
                json::escape_string(&m.path),
                m.size_bytes,
                m.files,
                m.manifest,
                m.active,
                verified_txt
            ));
        }
        out.push_str("]}");
        println!("{out}");
        return Ok(());
    }
    if models.is_empty() {
        println!(
            "尚未导入{}模型（rstype-assist {} import-model <目录> --name <名字>）\n模型根目录：{}",
            kind.label(),
            kind.command(),
            root.display()
        );
        return Ok(());
    }
    println!(
        "已导入{}模型（{} 个，根目录 {}）：",
        kind.label(),
        models.len(),
        root.display()
    );
    for (m, v) in models.iter().zip(&verified) {
        let mut tags: Vec<&str> = Vec::new();
        if m.active {
            tags.push("使用中");
        }
        tags.push(if m.manifest { "含 SHA256 清单" } else { "缺少 SHA256 清单" });
        match v {
            Some(true) => tags.push("校验通过"),
            Some(false) => tags.push("校验失败"),
            None => {}
        }
        println!(
            "- {} · {} · {} 个文件 · {}",
            m.name,
            human_size(m.size_bytes),
            m.files,
            tags.join(" · ")
        );
    }
    Ok(())
}

fn cmd_model_remove(kind: ModelKind, args: &[String]) -> Result<(), String> {
    let mut name: Option<&str> = None;
    for a in args {
        if a.starts_with("--") {
            return Err(format!("未知参数: {a}"));
        }
        if name.is_some() {
            return Err(format!("多余的参数: {a}"));
        }
        name = Some(a.as_str());
    }
    let name = name
        .ok_or(format!(
            "缺少模型名（rstype-assist {} remove-model <名字>）",
            kind.command()
        ))?;
    let path = kind.remove(name)?;
    println!("已删除{}模型：{}（{}）", kind.label(), name, path.display());
    Ok(())
}

fn cmd_voice_import(args: &[String]) -> Result<(), String> {
    cmd_model_import(ModelKind::Voice, args)
}

fn cmd_voice_download_model(args: &[String]) -> Result<(), String> {
    cmd_model_download(ModelKind::Voice, args)
}

fn cmd_voice_models(args: &[String]) -> Result<(), String> {
    cmd_model_models(ModelKind::Voice, args)
}

fn cmd_voice_remove_model(args: &[String]) -> Result<(), String> {
    cmd_model_remove(ModelKind::Voice, args)
}

fn cmd_model_catalog(kind: ModelKind, args: &[String]) -> Result<(), String> {
    let mut as_json = false;
    for a in args {
        match a.as_str() {
            "--json" => as_json = true,
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let entries = model_catalog::load(kind.module())?;
    if as_json {
        let mut out = String::from("{\"entries\":[");
        for (i, e) in entries.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"id\":{},\"module\":{},\"name\":{},\"url\":{},\"sha256\":{},\"size_bytes\":{},\"license\":{},\"description\":{},\"runtime\":{},\"runtime_label\":{}}}",
                json::escape_string(&e.id),
                json::escape_string(&e.module),
                json::escape_string(&e.name),
                json::escape_string(&e.url),
                json::escape_string(&e.sha256),
                e.size_bytes,
                json::escape_string(&e.license),
                json::escape_string(&e.description),
                e.runtime.is_some(),
                json::escape_string(&e.runtime_label())
            ));
        }
        out.push_str("]}");
        println!("{out}");
        return Ok(());
    }
    if entries.is_empty() {
        println!(
            "暂无{}模型清单条目（可由发行版/用户提供 model-catalog.json：~/.config/rstype/model-catalog.json 或 /usr/share/rstype/model-catalog.json；RSTYPE_MODEL_CATALOG 可指定清单文件）",
            kind.label()
        );
        return Ok(());
    }
    println!("{}模型清单（{} 个条目）：", kind.label(), entries.len());
    for e in &entries {
        let size = if e.size_bytes > 0 {
            human_size(e.size_bytes)
        } else {
            "大小未标注".to_string()
        };
        let rt = if e.runtime.is_some() {
            "内置运行时"
        } else {
            "需配置运行时"
        };
        let desc = if e.description.is_empty() {
            String::new()
        } else {
            format!(" · {}", e.description)
        };
        println!(
            "- {} · {} · {} · 许可 {}{} · {}{}",
            e.id, e.name, size, e.license, rt, e.id, desc
        );
    }
    Ok(())
}

fn cmd_model_install_catalog(kind: ModelKind, args: &[String]) -> Result<(), String> {
    let mut id: Option<&str> = None;
    let mut consent = false;
    for a in args {
        if a == "--consent" {
            consent = true;
        } else if a.starts_with("--") {
            return Err(format!("未知参数: {a}"));
        } else if id.is_some() {
            return Err(format!("多余的参数: {a}"));
        } else {
            id = Some(a.as_str());
        }
    }
    let id = id.ok_or_else(|| {
        format!(
            "缺少清单条目 id（rstype-assist {} install-catalog <条目id>）",
            kind.command()
        )
    })?;
    let entry = model_catalog::find(kind.module(), id)?;
    if kind.module() == "voice" && entry.runtime.is_some() {
        let cfg = rstype_config::load_effective_config();
        if !cfg.assist_voice_consent && !consent {
            return Err(
                "安装该清单模型将自动配置并启用语音转文字，前需确认同意（本地离线识别，录音不上传；请加 --consent 记录同意）"
                    .to_string(),
            );
        }
    }
    println!(
        "开始下载{}清单模型「{}」（{}，SHA256 校验后导入；支持断点续传）...",
        kind.label(),
        entry.name,
        if entry.runtime.is_some() { "内置运行时" } else { "仅模型" }
    );
    let res = kind.download(&entry.url, &entry.name, &entry.sha256)?;
    let extra;
    match kind {
        ModelKind::Voice => {
            if let Some(rt) = &entry.runtime {
                let prev = voice::load(&voice::default_config_path()).ok().flatten();
                let vc = VoiceConfig {
                    recognizer: String::new(),
                    model_dir: res.model.display().to_string(),
                    timeout_secs: prev.as_ref().map(|v| v.timeout_secs).unwrap_or(60),
                    key: prev
                        .as_ref()
                        .map(|v| v.key.clone())
                        .unwrap_or_else(|| "alt".to_string()),
                    copy_result: prev.map(|v| v.copy_result).unwrap_or(false),
                    runtime: Some(rt.clone()),
                };
                voice::save(&voice::default_config_path(), &vc)?;
                let mut cfg = rstype_config::load_effective_config();
                service::enable_module(&mut cfg, Module::Voice, consent)?;
                save_cfg(&cfg)?;
                extra = format!(
                    "\n已自动配置内置识别运行时并启用语音转文字（模型目录：{}）",
                    res.model.display()
                );
            } else {
                extra = format!(
                    "\n该清单条目未提供内置运行时；请运行 rstype-assist voice configure --recognizer <识别器> --model-dir {} 配置使用",
                    res.model.display()
                );
            }
        }
        ModelKind::Translate => {
            if let Some(rt) = &entry.runtime {
                let prev = local_translate::load(&local_translate::default_config_path())
                    .ok()
                    .flatten();
                let lc = local_translate::LocalTranslateConfig {
                    translator: String::new(),
                    model_dir: res.model.display().to_string(),
                    timeout_secs: prev
                        .as_ref()
                        .map(|v| v.timeout_secs)
                        .unwrap_or(local_translate::DEFAULT_TIMEOUT_SECS),
                    runtime: Some(rt.clone()),
                };
                local_translate::save(&local_translate::default_config_path(), &lc)?;
                let mut cfg = rstype_config::load_effective_config();
                cfg.assist_translate_backend = rstype_config::TranslateBackend::Local;
                if consent {
                    service::enable_module(&mut cfg, Module::Translate, true)?;
                }
                save_cfg(&cfg)?;
                let mut e = format!(
                    "\n已自动配置内置翻译运行时并将翻译后端切换为本地翻译器{}（模型目录：{}）",
                    if consent { "并开启翻译" } else { "" },
                    res.model.display()
                );
                if !consent && !cfg.assist_translate_enabled {
                    e.push_str("\n如需启用翻译请运行 rstype-assist enable translate --consent");
                }
                extra = e;
            } else {
                extra = format!(
                    "\n该清单条目未提供内置运行时；请运行 rstype-assist translate-local configure --translator <本地翻译器> --model-dir {} 配置使用",
                    res.model.display()
                );
            }
        }
    }
    println!(
        "已下载并导入{}模型「{}」（SHA256 校验通过{}）：{}（归档 {}）{}",
        kind.label(),
        entry.name,
        if res.resumed { "，断点续传" } else { "" },
        res.model.display(),
        human_size(res.bytes),
        extra
    );
    Ok(())
}

fn cmd_voice_transcribe(args: &[String]) -> Result<(), String> {
    let mut wav: Option<String> = None;
    let mut seconds: u64 = 10;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--wav" => {
                wav = args.get(i + 1).cloned();
                i += 2;
            }
            "--seconds" => {
                seconds = args
                    .get(i + 1)
                    .and_then(|s| s.parse().ok())
                    .ok_or("--seconds 需为整数秒（1–30）")?;
                i += 2;
            }
            other => return Err(format!("未知参数: {other}")),
        }
    }
    let cfg = rstype_config::load_effective_config();
    let byok_path = byok::default_path();
    let curl = service::curl_bin();
    let res = match wav {
        Some(p) => voice::transcribe_wav(std::path::Path::new(&p), &cfg, &byok_path, &curl)?,
        None => voice::record_and_transcribe(seconds, &cfg, &byok_path, &curl)?,
    };
    println!("{}", res.raw);
    if let Some(p) = &res.polished {
        println!("[整理] {p}");
    }
    if let Some(e) = &res.polish_error {
        eprintln!("rstype-assist: 自动整理失败，已保留识别原文：{e}");
    }
    Ok(())
}
