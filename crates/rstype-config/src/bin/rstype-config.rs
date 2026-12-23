//! rstype-config：环境自检、一键配置（加入 fcitx5 输入法列表）、重载、导出诊断日志、打开设置窗口。
//!
//! 用法：
//!   rstype-config doctor
//!   rstype-config setup [--no-restart]
//!   rstype-config reload
//!   rstype-config shortcuts
//!   rstype-config stats [summary] [--json] | stats clear
//!   rstype-config env status [--json] | baseline [--out 路径] | use-system | use-rstype | toggle | redetect | mode
//!   rstype-config check-update [--auto] [--json] [--url URL]
//!   rstype-config update [--install] [--url URL]
//!   rstype-config logs
//!   rstype-config open

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use rstype_config::env_switch;
use rstype_config::{doctor, Config};
use rstype_core::paths;
use rstype_stats::StatsStore;

fn cmd_setup(no_restart: bool) -> Result<(), String> {
    println!("RsType 一键配置");
    // R-84：首次启用时先以系统基准 + 用户配置固化环境快照（在任何 fcitx5 配置改动之前）
    if let Err(e) = env_switch::ensure_snapshot() {
        eprintln!("rstype: 环境快照生成失败（不影响输入法配置）: {e}");
    }
    let lex = paths::lexicon_candidates().into_iter().find(|p| p.exists());
    if lex.is_none() {
        return Err(format!(
            "未找到词库 lexicon.bin（已查找: {:?}）。请先安装词库，例如 cp data/lexicon.bin {}",
            paths::lexicon_candidates(),
            paths::data_dir().join("lexicon.bin").display()
        ));
    }
    println!("  词库: {}", lex.unwrap().display());

    let conf_path = paths::config_path();
    match rstype_config::migrate_legacy_config_if_needed() {
        Ok(rstype_config::MigrationStatus::Migrated) => {
            println!("  配置: 已从旧路径只读迁移到 {}", conf_path.display());
        }
        _ => {}
    }
    if !conf_path.exists() {
        Config::default()
            .save(&conf_path)
            .map_err(|e| format!("写入 {} 失败: {e}", conf_path.display()))?;
        println!("  配置: 已创建默认配置 {}", conf_path.display());
    } else {
        println!("  配置: 保留现有 {}", conf_path.display());
    }

    // classicui 主题：按 rstype.conf 的 ThemeMode 写入 Theme/DarkTheme/UseDarkTheme；
    // 默认 System 时由 classicui 自动跟随系统深浅色切换 rstype / rstype-dark。
    let theme_mode = rstype_config::ime::read_ini_key(&conf_path, "ThemeMode")
        .unwrap_or_else(|| "System".into());
    let (_, theme_desc) = rstype_config::ime::apply_theme_config(&theme_mode);
    println!(
        "  主题: {}（{}）",
        theme_desc,
        rstype_config::ime::classicui_conf_path().display()
    );

    // fcitx5 profile（platform/ime 适配层）
    let (profile_path, changes, wrote) = rstype_config::ime::ensure_profile()?;
    if !wrote {
        println!("  输入法列表: {} 已包含 RsType", profile_path.display());
    } else {
        println!(
            "  输入法列表: 已更新 {}（{}）",
            profile_path.display(),
            if changes.is_empty() { "写入默认 profile".to_string() } else { changes.join("，") }
        );
    }

    // 托盘右键「配置」包装脚本（同目录可写且 rstype-settings 存在时）
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let wrapper = dir.join("fcitx5-config-qt");
            let settings = dir.join("rstype-settings");
            if settings.exists() && !wrapper.exists() {
                let script = "#!/bin/sh\nexec \"$(dirname \"$0\")/rstype-settings\" \"$@\"\n";
                if rstype_config::write_atomic(&wrapper, script).is_ok() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755));
                    }
                    println!("  托盘配置入口: 已创建 {}", wrapper.display());
                }
            }
        }
    }

    if no_restart {
        println!("  输入法: 跳过重启 fcitx5（--no-restart）");
    } else {
        let msg = rstype_config::ime::restart()?;
        println!("  输入法: {msg}");
    }
    println!("完成。");
    Ok(())
}

fn cmd_stats(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("summary");
    let _ = rstype_config::migrate_legacy_config_if_needed();
    let conf_path = paths::config_path();
    let cfg = if conf_path.exists() {
        Config::load(&conf_path)
    } else {
        Config::default()
    };
    let store = StatsStore::new(paths::stats_dir(), cfg.stats_retention_days);
    match sub {
        "summary" => {
            let s = store.summary();
            if args.iter().any(|a| a == "--json") {
                print!("{}", s.to_json());
            } else {
                println!(
                    "打字统计: {}（保留 {} 天，目录 {}）",
                    if cfg.stats_enabled { "已开启" } else { "已关闭" },
                    cfg.stats_retention_days,
                    store.dir().display()
                );
                println!(
                    "今日 ({}): 按键 {}，上屏 {} 字，活跃 {} 秒，速度 {} 字/分",
                    s.today.date,
                    s.today.total_keys,
                    s.today.committed_chars,
                    s.today.active_seconds,
                    s.today_cpm
                );
                println!(
                    "连续使用: {} 天；记录天数: {} 天（累计按键 {}，上屏 {} 字，活跃 {} 秒）",
                    s.streak_days,
                    s.tracked_days,
                    s.total_keys,
                    s.committed_chars,
                    s.active_seconds
                );
            }
            Ok(())
        }
        "clear" => {
            let removed = store.clear_all().map_err(|e| format!("清空统计失败: {e}"))?;
            println!("已清空 {} 天统计记录（{}）", removed, store.dir().display());
            if cfg.stats_enabled {
                println!(
                    "提示: 当前配置已开启统计；若 fcitx5 正在运行，请在设置窗口「统计」页清空以同步内存累计，或重启 fcitx5"
                );
            }
            Ok(())
        }
        other => Err(format!("未知 stats 子命令: {other}（可用 summary [--json] / clear）")),
    }
}

fn cmd_reload() -> Result<(), String> {
    match rstype_config::ime::fcitx_running() {
        Some(true) => {}
        _ => return Err("fcitx5 未运行".into()),
    }
    for addon in ["rstype", "classicui"] {
        let ok = rstype_config::ime::reload_addon(addon);
        println!("重载 {addon}: {}", if ok { "成功" } else { "失败" });
    }
    Ok(())
}

fn cmd_theme(arg: Option<&str>) -> Result<(), String> {
    let conf = paths::config_path();
    let _ = rstype_config::migrate_legacy_config_if_needed();
    let mode = match arg {
        Some(a) => match a.to_ascii_lowercase().as_str() {
            "auto" | "system" => "System",
            "light" => "Light",
            "dark" => "Dark",
            other => return Err(format!("未知主题模式: {other}（可用 auto / light / dark）")),
        },
        None => match rstype_config::ime::read_ini_key(&conf, "ThemeMode").as_deref() {
            Some("Dark") => "Dark",
            Some("Light") => "Light",
            _ => "System",
        },
    };
    if arg.is_some() {
        let base = fs::read_to_string(&conf).unwrap_or_else(|_| Config::default().to_ini());
        let text = rstype_config::ime::set_ini_value_preserve(&base, "ThemeMode", mode);
        rstype_config::write_atomic(&conf, &text)
            .map_err(|e| format!("写入 {} 失败: {e}", conf.display()))?;
    }
    let (_dark, desc) = rstype_config::ime::apply_theme_config(mode);
    println!("主题模式: {}（{}）", mode, desc);
    println!("已更新 {}", rstype_config::ime::classicui_conf_path().display());
    if rstype_config::ime::fcitx_running().unwrap_or(false) {
        let ok = rstype_config::ime::reload_addon("classicui");
        println!("重载 classicui: {}", if ok { "成功" } else { "失败" });
    }
    Ok(())
}

fn cmd_logs() -> Result<(), String> {
    let (report, _issues) = doctor::collect();
    let mut text = String::new();
    text.push_str(&report);
    text.push_str("\n--- fcitx5 相关日志（不含用户输入内容） ---\n");
    let mut got_log = false;
    for args in [vec!["--user", "-n", "300", "--no-pager"], vec!["-n", "300", "--no-pager"]] {
        if let Ok(out) = Command::new("journalctl").args(&args).output() {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout);
                let mut any = false;
                for line in raw.lines() {
                    let low = line.to_ascii_lowercase();
                    if low.contains("rstype-trace") || line.contains("rstype-trace") {
                        continue;
                    }
                    if low.contains("fcitx") || low.contains("rstype") {
                        text.push_str(line);
                        text.push('\n');
                        any = true;
                    }
                }
                if any {
                    got_log = true;
                    break;
                }
            }
        }
    }
    if !got_log {
        text.push_str("(没有可读取的 fcitx5 日志)\n");
    }
    let dir = paths::state_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建日志目录失败: {e}"))?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("diagnostics-{ts}.txt"));
    rstype_config::write_atomic(&path, &text)
        .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    println!("已导出诊断日志（不含输入内容）: {}", path.display());
    Ok(())
}

fn update_state_path() -> PathBuf {
    paths::cache_dir().join("update-state.json")
}

fn resolve_update_urls(cfg: &Config, url_arg: Option<&str>, distro_key: &str) -> Vec<String> {
    let override_url = url_arg
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("RSTYPE_UPDATE_URL").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
        .or_else(|| {
            let s = cfg.update_url.trim();
            (!s.is_empty()).then(|| s.to_string())
        });
    let arch = rstype_config::update::current_arch();
    match override_url {
        // 以 `/` 结尾的覆盖地址视为清单目录基址（镜像/本地 file:// 调试），同样按发行版优先、通用回退
        Some(u) if u.ends_with('/') => {
            rstype_config::update::manifest_urls_from_base(&u, arch, distro_key)
        }
        Some(u) => vec![u],
        None => rstype_config::update::default_update_urls(arch, distro_key),
    }
}

/// 按候选清单地址顺序拉取并校验：发行版专用清单优先，取不到/格式无效/不匹配时回退通用清单；
/// 全部失败时返回包含已尝试地址与原因的提示。
fn fetch_update_manifest(
    urls: &[String],
    arch: &str,
    distro: &rstype_config::system_info::DistroInfo,
) -> Result<(rstype_config::update::UpdateManifest, String, String), String> {
    use rstype_config::update::{manifest_matches_target, parse_manifest};
    let mut errors: Vec<String> = Vec::new();
    for (i, url) in urls.iter().enumerate() {
        match fetch_manifest_text(url) {
            Ok(body) => match parse_manifest(&body) {
                Some(m) => {
                    if manifest_matches_target(&m, arch, distro) {
                        let note = if i > 0 {
                            format!("已回退到通用更新清单：{url}")
                        } else {
                            String::new()
                        };
                        return Ok((m, url.clone(), note));
                    }
                    let d = if m.distro.is_empty() { "通用" } else { m.distro.as_str() };
                    let a = if m.arch.is_empty() { "通用" } else { m.arch.as_str() };
                    let cur_d = if distro.id.is_empty() { "unknown" } else { distro.id.as_str() };
                    errors.push(format!(
                        "{url}: 清单 v{} 仅适用于 arch={a} / distro={d}，当前为 {arch} / {cur_d}",
                        m.version
                    ));
                }
                None => errors.push(format!("{url}: 更新清单格式无效（需要包含 version 字段的 JSON）")),
            },
            Err(e) => errors.push(format!("{url}: {e}")),
        }
    }
    if errors.is_empty() {
        return Err("更新清单不可用（无可用地址）".to_string());
    }
    if urls.len() == 1 {
        Err(errors.pop().unwrap_or_default())
    } else {
        Err(format!("更新清单不可用（已尝试 {} 个地址）：{}", urls.len(), errors.join("；")))
    }
}

fn fetch_manifest_text(url: &str) -> Result<String, String> {
    if let Some(path) = url.strip_prefix("file://") {
        fs::read_to_string(path).map_err(|e| format!("读取更新清单 {path} 失败: {e}"))
    } else if url.starts_with("https://") || url.starts_with("http://") {
        let out = Command::new("curl")
            .args([
                "--fail", "--silent", "--show-error", "--location", "--max-time", "10",
                "--user-agent", &format!("RsType/{}", env!("CARGO_PKG_VERSION")),
                url,
            ])
            .output()
            .map_err(|e| format!("无法执行 curl: {e}（请安装 curl）"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("获取更新清单失败: {}", err.trim()));
        }
        String::from_utf8(out.stdout).map_err(|_| "更新清单不是 UTF-8 文本".to_string())
    } else {
        Err("更新地址仅支持 http(s):// 或 file:// 地址".into())
    }
}

fn download_to_file(url: &str, dest: &Path) -> Result<(), String> {
    if let Some(path) = url.strip_prefix("file://") {
        fs::copy(path, dest)
            .map(|_| ())
            .map_err(|e| format!("复制更新包 {path} 失败: {e}"))
    } else if url.starts_with("https://") || url.starts_with("http://") {
        let out = Command::new("curl")
            .args([
                "--fail", "--location", "--silent", "--show-error", "--max-time", "600",
                "--user-agent", &format!("RsType/{}", env!("CARGO_PKG_VERSION")),
                "--output",
            ])
            .arg(dest)
            .arg(url)
            .output()
            .map_err(|e| format!("无法执行 curl: {e}（请安装 curl）"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("下载更新包失败: {}", err.trim()));
        }
        Ok(())
    } else {
        Err("更新地址仅支持 http(s):// 或 file:// 地址".into())
    }
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let out = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|e| format!("无法执行 sha256sum: {e}"))?;
    if !out.status.success() {
        return Err(format!("sha256sum 失败: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let digest = text.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if digest.len() != 64 {
        return Err("sha256sum 输出无效".into());
    }
    Ok(digest)
}

fn update_json(
    status: &str,
    current: &str,
    manifest: Option<&rstype_config::update::UpdateManifest>,
    error: &str,
) -> String {
    use rstype_config::update::json_escape as esc;
    let m = manifest.cloned().unwrap_or_default();
    format!(
        "{{\"status\":\"{}\",\"current\":\"{}\",\"version\":\"{}\",\"url\":\"{}\",\"sha256\":\"{}\",\"notes\":\"{}\",\"published_at\":\"{}\",\"error\":\"{}\"}}",
        esc(status),
        esc(current),
        esc(&m.version),
        esc(&m.url),
        esc(&m.sha256),
        esc(&m.notes),
        esc(&m.published_at),
        esc(error),
    )
}

fn notify_update_available(current: &str, version: &str) -> bool {
    let title = format!("RsType 有新版本 v{version}");
    let body = format!("当前 v{current}。打开 设置 → 高级 → 自动更新 可下载并安装。");
    Command::new("notify-send")
        .args(["--app-name=RsType", &title, &body])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// 检查更新。`--auto` 供后台/设置窗口自动检查（遵守每天一次与失败 1 小时重试），
/// `--notify` 发现新版本时发桌面通知（同一版本只提醒一次），`--json` 输出机器可读结果。
fn cmd_check_update(url_arg: Option<&str>, auto: bool, notify: bool, json: bool) -> Result<(), String> {
    use rstype_config::update::{
        auto_check_disabled_by_env, auto_check_due, current_arch, evaluate, now_unix, UpdateState,
    };

    let cfg = rstype_config::load_effective_config();
    let current = env!("CARGO_PKG_VERSION");
    let now = now_unix();
    let state_path = update_state_path();
    let mut state = UpdateState::load(&state_path);
    let distro = rstype_config::system_info::detect_distro();
    let urls = resolve_update_urls(&cfg, url_arg, &distro.update_key());

    if auto && !auto_check_due(cfg.check_update, &state, now) {
        if json {
            let status = if !cfg.check_update || auto_check_disabled_by_env() {
                "disabled"
            } else {
                "not_due"
            };
            println!("{}", update_json(status, current, None, ""));
        }
        return Ok(());
    }
    if urls.is_empty() {
        if json {
            println!("{}", update_json("no_source", current, None, ""));
        } else if !auto {
            println!("当前版本 v{current}：暂无可用更新检查地址（开发版本，待发布后自动提供）。");
            println!("调试可临时使用 --url <update.json 地址> 或环境变量 RSTYPE_UPDATE_URL。");
        }
        return Ok(());
    }
    if !auto && !json {
        println!("检查更新：{}", urls[0]);
    }

    let arch = current_arch();
    let manifest = match fetch_update_manifest(&urls, arch, &distro) {
        Ok((m, matched_url, fallback_note)) => {
            if !fallback_note.is_empty() && !json && !auto {
                println!("{fallback_note}");
            }
            state.source = matched_url;
            m
        }
        Err(e) => {
            state.last_attempt = now;
            state.last_day = now / 86400;
            state.last_success = 0;
            state.clear_available();
            state.error = e.clone();
            state.source = urls[0].clone();
            let _ = state.save(&state_path);
            if json {
                println!("{}", update_json("error", current, None, &e));
                return Ok(());
            }
            if auto {
                return Ok(());
            }
            return Err(e);
        }
    };

    state.last_attempt = now;
    state.last_day = now / 86400;
    state.last_success = now;
    state.error.clear();
    let newer = evaluate(current, &manifest);
    if newer {
        if state.version != manifest.version {
            state.downloaded.clear();
        }
        state.version = manifest.version.clone();
        state.url = manifest.url.clone();
        state.sha256 = manifest.sha256.clone();
        state.notes = manifest.notes.clone();
        state.published_at = manifest.published_at.clone();
    } else {
        state.clear_available();
    }
    let _ = state.save(&state_path);

    if notify && newer && state.notified_version != manifest.version {
        if notify_update_available(current, &manifest.version) {
            state.notified_version = manifest.version.clone();
            let _ = state.save(&state_path);
        }
    }

    if json {
        let status = if newer { "update_available" } else { "up_to_date" };
        println!("{}", update_json(status, current, Some(&manifest), ""));
        return Ok(());
    }

    println!("当前版本：v{current}    最新版本：v{}", manifest.version);
    if manifest.published_at.is_empty() {
        println!("发布时间：（未提供）");
    } else {
        println!("发布时间：{}", manifest.published_at);
    }
    if !manifest.notes.is_empty() {
        println!("更新说明：\n{}", manifest.notes);
    }
    if newer {
        println!("\n发现新版本 v{}（当前 v{current}）。", manifest.version);
        if !manifest.url.is_empty() {
            println!("下载地址：{}", manifest.url);
        }
        if !manifest.sha256.is_empty() {
            println!("SHA256：{}", manifest.sha256);
        }
        println!("可运行 rstype-config update --install 下载、校验并安装，或在 设置 → 高级 → 自动更新 中一键更新。");
    } else {
        println!("\n已是最新版本（v{current}）。");
    }
    Ok(())
}

/// 下载并校验更新包；`--install` 时通过系统包管理器（pkexec 授权）安装 .deb 并重启 fcitx5。
fn cmd_update(url_arg: Option<&str>, install: bool) -> Result<(), String> {
    use rstype_config::update::{
        current_arch, evaluate, is_valid_sha256, now_unix, package_filename, UpdateState,
    };

    let cfg = rstype_config::load_effective_config();
    let current = env!("CARGO_PKG_VERSION");
    let now = now_unix();
    let state_path = update_state_path();
    let mut state = UpdateState::load(&state_path);
    let distro = rstype_config::system_info::detect_distro();
    let urls = resolve_update_urls(&cfg, url_arg, &distro.update_key());
    if urls.is_empty() {
        return Err("暂无可用更新检查地址（开发版本）；调试可临时使用 --url <update.json 地址> 或环境变量 RSTYPE_UPDATE_URL。".into());
    }
    println!("检查更新：{}", urls[0]);
    let (manifest, matched_url, fallback_note) = fetch_update_manifest(&urls, current_arch(), &distro)?;
    if !fallback_note.is_empty() {
        println!("{fallback_note}");
    }
    state.last_attempt = now;
    state.last_day = now / 86400;
    state.last_success = now;
    state.error.clear();
    if !evaluate(current, &manifest) {
        state.clear_available();
        let _ = state.save(&state_path);
        println!("已是最新版本（v{current}）。");
        return Ok(());
    }
    if manifest.url.is_empty() {
        return Err("更新清单未提供安装包下载地址，请到发布页手动下载。".into());
    }
    if !is_valid_sha256(&manifest.sha256) {
        return Err("更新清单缺少有效的 SHA256，已拒绝自动下载/安装；请从发布页手动下载并核对校验和。".into());
    }

    let filename = package_filename(&manifest.url);
    let dir = paths::cache_dir().join("updates");
    fs::create_dir_all(&dir).map_err(|e| format!("创建更新缓存目录 {} 失败: {e}", dir.display()))?;
    let dest = dir.join(&filename);
    let reuse = dest.exists() && sha256_file(&dest).map(|d| d == manifest.sha256).unwrap_or(false);
    if !reuse {
        let tmp = dir.join(format!("{filename}.part"));
        println!("正在下载 v{}：{}", manifest.version, manifest.url);
        let _ = fs::remove_file(&tmp);
        if let Err(e) = download_to_file(&manifest.url, &tmp) {
            let _ = fs::remove_file(&tmp);
            state.last_success = 0;
            state.clear_available();
            state.error = e.clone();
            let _ = state.save(&state_path);
            return Err(e);
        }
        let got = sha256_file(&tmp)?;
        if got != manifest.sha256 {
            let _ = fs::remove_file(&tmp);
            let msg = format!("SHA256 校验失败（期望 {}，实际 {got}），已删除下载文件", manifest.sha256);
            state.last_success = 0;
            state.clear_available();
            state.error = msg.clone();
            state.source = matched_url.clone();
            let _ = state.save(&state_path);
            return Err(msg);
        }
        fs::rename(&tmp, &dest).map_err(|e| format!("保存更新包失败: {e}"))?;
    } else {
        println!("复用已下载且校验通过的更新包：{}", dest.display());
    }

    state.version = manifest.version.clone();
    state.url = manifest.url.clone();
    state.sha256 = manifest.sha256.clone();
    state.notes = manifest.notes.clone();
    state.published_at = manifest.published_at.clone();
    state.downloaded = dest.to_string_lossy().to_string();
    state.source = matched_url;
    let _ = state.save(&state_path);
    println!("已下载并校验更新包：{}", dest.display());

    if !install {
        println!("安装：rstype-config update --install（需要管理员授权），或手动安装该包。");
        return Ok(());
    }
    if !filename.ends_with(".deb") {
        return Err(format!(
            "自动安装仅支持 .deb 更新包；已下载：{}，请手动安装。",
            dest.display()
        ));
    }
    let has_apt = Command::new("sh")
        .args(["-c", "command -v apt-get >/dev/null 2>&1"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    println!("正在安装更新（需要管理员授权）…");
    let status = if has_apt {
        Command::new("pkexec")
            .args([
                "env", "DEBIAN_FRONTEND=noninteractive",
                "apt-get", "install", "-y", "--no-install-recommends",
            ])
            .arg(&dest)
            .status()
    } else {
        Command::new("pkexec").arg("dpkg").arg("-i").arg(&dest).status()
    };
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            return Err(format!(
                "安装失败（退出码 {:?}）。可手动执行：sudo apt-get install {}",
                s.code(),
                dest.display()
            ))
        }
        Err(e) => {
            return Err(format!(
                "无法启动 pkexec（{e}），请手动安装：{}",
                dest.display()
            ))
        }
    }
    if rstype_config::ime::fcitx_running().unwrap_or(false) {
        let ok = rstype_config::ime::dbus_restart();
        println!("重启 fcitx5: {}", if ok { "成功" } else { "请在设置中重新加载或重启输入法" });
    }
    state.clear_available();
    let _ = state.save(&state_path);
    println!("更新已安装（v{}）。", manifest.version);
    Ok(())
}

fn cmd_env(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("status");
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let value_of = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    match sub {
        "mode" => {
            println!("{}", env_switch::read_mode());
            Ok(())
        }
        "baseline" => {
            let out = value_of("--out")
                .map(PathBuf::from)
                .unwrap_or_else(|| paths::data_dir().join("env-baseline.json"));
            if out.exists() && !has("--force") {
                return Err(format!(
                    "系统基准已存在: {}（只读基准不随用户变化；如需重新生成请加 --force）",
                    out.display()
                ));
            }
            let b = env_switch::capture_baseline();
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
            }
            rstype_config::write_atomic(&out, &b.to_json_text())
                .map_err(|e| format!("写入 {} 失败: {e}", out.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&out, fs::Permissions::from_mode(0o644));
            }
            println!("已生成系统输入法环境基准（只读、仅配置与路径，不改全局自启动）");
            println!("  路径: {}", out.display());
            println!(
                "  原默认框架: {}（启动命令: {}）",
                b.framework,
                if b.framework_bin.is_empty() { "(无)" } else { &b.framework_bin }
            );
            println!("  系统自启动项: {} 项", b.autostart.len());
            for e in &b.autostart {
                println!("    {} — {}", e.name, e.exec);
            }
            let env_pairs: Vec<String> = env_switch::IM_ENV_KEYS
                .iter()
                .map(|k| {
                    let v = b.env.get(*k).map(|s| s.as_str()).unwrap_or("");
                    format!("{k}={}", if v.is_empty() { "(未设置)" } else { v })
                })
                .collect();
            println!("  环境变量: {}", env_pairs.join(" "));
            println!(
                "  im-config: 默认模式={}，首选规则={}",
                if b.im_config.default_mode.is_empty() { "(未读取)" } else { &b.im_config.default_mode },
                if b.im_config.preferred_rule.is_empty() { "(未读取)" } else { &b.im_config.preferred_rule }
            );
            Ok(())
        }
        "ensure-snapshot" => {
            env_switch::ensure_snapshot()?;
            Ok(())
        }
        "status" => {
            let _ = env_switch::ensure_snapshot();
            let st = env_switch::status();
            if !st.snapshot_error.is_empty() {
                eprintln!("rstype: {}", st.snapshot_error);
            }
            if has("--json") {
                print!("{}", st.to_json_text());
            } else {
                print!("{}", env_switch::render_status(&st));
            }
            Ok(())
        }
        "use-system" | "use-rstype" | "toggle" => {
            let mode = match sub {
                "use-system" => env_switch::MODE_SYSTEM,
                "use-rstype" => env_switch::MODE_RSTYPE,
                // 托盘菜单入口：按当前模式取反（rstype↔system），仅作用于当前用户
                _ => {
                    if env_switch::read_mode() == env_switch::MODE_SYSTEM {
                        env_switch::MODE_RSTYPE
                    } else {
                        env_switch::MODE_SYSTEM
                    }
                }
            };
            let report = env_switch::apply_mode(mode, false)?;
            if has("--json") {
                let esc = rstype_config::update::json_escape;
                println!(
                    "{{\"mode\":\"{}\",\"framework\":\"{}\",\"session\":{},\"actions\":[{}],\"warnings\":[{}]}}",
                    esc(&report.mode),
                    esc(&report.framework),
                    report.session,
                    report.actions.iter().map(|a| format!("\"{}\"", esc(a))).collect::<Vec<_>>().join(","),
                    report.warnings.iter().map(|w| format!("\"{}\"", esc(w))).collect::<Vec<_>>().join(","),
                );
                return Ok(());
            }
            println!("已切换到{}", env_switch::mode_display(&report.mode));
            println!(
                "  原输入法框架: {}{}",
                report.framework,
                if report.session { "" } else { "（当前无图形会话，仅更新配置）" }
            );
            for a in &report.actions {
                println!("  · {a}");
            }
            for w in &report.warnings {
                println!("  ! {w}");
            }
            println!("  模式文件: {}", env_switch::env_mode_path().display());
            println!("  用户快照: {}（仅当前用户生效；不调用 pkexec）", env_switch::env_snapshot_path().display());
            if report.mode == env_switch::MODE_RSTYPE {
                println!("提示: 已预热并通过名称队列原子交接，已打开的图形应用通常无需重启即可继续输入；如个别应用异常，重开该应用即可。");
            } else {
                println!("提示: 切回系统输入法后请重开已打开的图形应用或注销重新登录，跨框架环境切换才会彻底生效。");
            }
            Ok(())
        }
        "redetect" => {
            let (snap, report) = env_switch::redetect_snapshot()?;
            println!("已重新探测并重建用户快照: {}", env_switch::env_snapshot_path().display());
            println!(
                "  原输入法框架: {}（系统基准: {}，{}）",
                snap.framework,
                snap.baseline_path,
                if snap.baseline_found { "可用" } else { "缺失或无效" }
            );
            println!("  已按当前模式（{}）重新应用配置", env_switch::mode_display(&report.mode));
            for a in &report.actions {
                println!("  · {a}");
            }
            for w in &report.warnings {
                println!("  ! {w}");
            }
            Ok(())
        }
        "stop-services" => {
            let actions = env_switch::stop_rs_type_services();
            if !has("--quiet") {
                for a in actions {
                    println!("{a}");
                }
            }
            Ok(())
        }
        "ensure-services" => {
            let actions = env_switch::ensure_rs_type_services();
            if !has("--quiet") {
                for a in actions {
                    println!("{a}");
                }
            }
            Ok(())
        }
        _ => Err(
            "用法: rstype-config env [status [--json] | mode | baseline [--out 路径] [--force] | ensure-snapshot | use-system | use-rstype | toggle | redetect | stop-services | ensure-services]"
                .into(),
        ),
    }
}

fn cmd_shortcuts() -> Result<(), String> {
    let cfg = rstype_config::load_effective_config();
    let shift = match cfg.shift_toggle {
        rstype_config::ShiftToggle::Both => "左右 Shift",
        rstype_config::ShiftToggle::Left => "仅左 Shift",
        rstype_config::ShiftToggle::Right => "仅右 Shift",
        rstype_config::ShiftToggle::Off => "已关闭",
    };
    let sections: &[(&str, &[(&str, &str)])] = &[
        ("中英文与输入模式", &[
            ("单按 Shift", "切换中英文"),
            ("Ctrl+Space", "fcitx5 输入法切换（中英文 / 输入法间切换）"),
            ("Shift+Space", "切换全角 / 半角字符模式（未组合时）"),
            ("Shift+字母", "全拼中文状态进入候选条并保留大小写（如 RsType）；英文模式直出大写；双拼/五笔保持直出大写"),
            ("u / Shift+U", "u 模式：全拼单打 u；双拼/五笔按 Shift+U 进入（笔画 / 部件拆字）"),
        ]),
        ("组合键与功能键", &[
            ("Ctrl+Delete", "忘词：删除当前候选的学习记录"),
            ("上屏后 Tab", "显示联想后续词（需开启联想，再用数字 / 方向键选择）"),
            ("[ / ]", "以词定字：当前候选首字 / 尾字上屏"),
            ("↓ / ↑", "未展开按 ↓ 或点击候选条右侧向下箭头展开 6 列网格；第一行按 ↑ 收起；网格内方向键移动、数字键选当前行、Esc 直接关闭"),
        ]),
        ("v 工具栏与面板", &[
            ("v / Shift+V", "打开 v 工具栏（双拼/五笔按 Shift+V）：1 计算 / 2 剪贴板 / 3 常用语 / 4 表情 / 5 符号"),
            ("关键词", "面板内直接输入拼音 / 英文 / 编码搜索；v 主菜单输入关键词同时搜表情和符号"),
            ("Ctrl+P", "剪贴板面板：置顶 / 取消置顶（★）"),
            ("Delete", "剪贴板面板：删除当前条目"),
            ("Shift+Delete", "剪贴板面板：清空全部历史"),
        ]),
        ("计算器与快捷转换（v 工具栏）", &[
            ("v1 / v=", "进入计算器；空表达式显示使用提示框"),
            ("Shift+=", "计算器中输入加号（小键盘运算符可用）"),
            ("sj", "当前日期时间"),
            ("12.19", "日期转换（十二月十九日 / 12月19日）"),
            ("123", "金额大小写（壹佰贰拾叁元整 / 一百二十三元整）"),
        ]),
        ("表情与符号", &[
            ("Super+.", "直接打开表情面板（等同 v → 4 表情）"),
            ("关键词", "表情 / 符号面板内直接输入关键词搜索，最近使用自动置顶"),
        ]),
    ];
    fn display_width(s: &str) -> usize {
        s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
    }
    println!("RsType 快捷键速查（设置窗口左侧「快捷键」页支持搜索）");
    println!("常规按键：空格上屏当前候选、回车上屏原始字母、1–9 选词、Esc 取消、←→ 移动候选、- = / PgUp PgDn / Tab 翻页、标点直接输出。\n");
    for (title, entries) in sections {
        println!("【{title}】");
        for (keys, desc) in *entries {
            let pad = 34usize.saturating_sub(display_width(keys)).max(1);
            println!("  {keys}{}{desc}", " ".repeat(pad));
        }
        println!();
    }
    println!("当前配置：单按 Shift = {shift}");
    println!("更多设置：rstype-settings（或运行 rstype-config open）");
    Ok(())
}

fn cmd_open() -> Result<(), String> {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from));
    if let Some(dir) = exe_dir {
        let local = dir.join("rstype-settings");
        if local.exists() {
            Command::new(local)
                .spawn()
                .map_err(|e| format!("打开设置窗口失败: {e}"))?;
            return Ok(());
        }
    }
    Command::new("rstype-settings")
        .spawn()
        .map_err(|e| format!("找不到 rstype-settings（{e}），请先运行安装脚本"))?;
    Ok(())
}

/// 平台适配层命令（供设置窗口/脚本调用，避免它们直接操作 fcitx5）：
///   ime reload [addon] | ime theme <auto|light|dark> | ime status
fn cmd_ime(args: &[String]) -> Result<(), String> {
    match args.first().map(|s| s.as_str()) {
        Some("reload") => {
            let name = args.get(1).map(|s| s.as_str()).unwrap_or("rstype");
            if rstype_config::ime::reload_addon(name) {
                println!("reload={name} ok");
                Ok(())
            } else {
                Err(format!("重载 {name} 失败（fcitx5 未运行或接口不可用）"))
            }
        }
        Some("theme") => {
            let mode = match args.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
                None | Some("auto") | Some("system") => "System",
                Some("light") => "Light",
                Some("dark") => "Dark",
                Some(other) => return Err(format!("未知主题模式: {other}（可用 auto / light / dark）")),
            };
            let (dark, desc) = rstype_config::ime::apply_theme_config(mode);
            println!("dark={}", if dark { "true" } else { "false" });
            println!("mode={mode}");
            println!("desc={desc}");
            if rstype_config::ime::fcitx_running().unwrap_or(false) {
                let _ = rstype_config::ime::reload_addon("classicui");
            }
            Ok(())
        }
        Some("status") => {
            match rstype_config::ime::fcitx_running() {
                Some(v) => println!("running={}", if v { "true" } else { "false" }),
                None => println!("running=unknown"),
            }
            Ok(())
        }
        _ => Err("用法: rstype-config ime reload [addon] | ime theme <auto|light|dark> | ime status".into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("help");
    let res = match cmd {
        "doctor" => doctor::run(),
        "setup" => cmd_setup(args.iter().any(|a| a == "--no-restart")),
        "reload" => cmd_reload(),
        "theme" => cmd_theme(args.get(1).map(|s| s.as_str())),
        "ime" => cmd_ime(&args[1..]),
        "stats" => cmd_stats(&args[1..]),
        "env" => cmd_env(&args[1..]),
        "shortcuts" | "keys" => cmd_shortcuts(),
        "check-update" => {
            let url = args.iter().position(|a| a == "--url").and_then(|i| args.get(i + 1));
            let auto = args.iter().any(|a| a == "--auto");
            let notify = args.iter().any(|a| a == "--notify");
            let json = args.iter().any(|a| a == "--json");
            cmd_check_update(url.map(|s| s.as_str()), auto, notify, json)
        }
        "update" => {
            let url = args.iter().position(|a| a == "--url").and_then(|i| args.get(i + 1));
            let install = args.iter().any(|a| a == "--install");
            cmd_update(url.map(|s| s.as_str()), install)
        }
        "logs" => cmd_logs(),
        "open" => cmd_open(),
        "version" | "--version" => {
            println!("rstype-config {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => {
            eprintln!("用法:\n  rstype-config doctor\n  rstype-config setup [--no-restart]\n  rstype-config reload\n  rstype-config theme [auto|light|dark]\n  rstype-config ime reload [addon] | ime theme <auto|light|dark> | ime status\n  rstype-config stats [summary] [--json] | stats clear\n  rstype-config env status [--json] | mode | baseline [--out 路径] [--force] | ensure-snapshot | use-system | use-rstype | toggle | redetect | stop-services | ensure-services\n  rstype-config shortcuts\n  rstype-config check-update [--auto] [--notify] [--json] [--url URL]\n  rstype-config update [--install] [--url URL]\n  rstype-config logs\n  rstype-config open");
            return ExitCode::FAILURE;
        }
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("错误: {e}");
            ExitCode::FAILURE
        }
    }
}
