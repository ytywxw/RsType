//! rstype-config：环境自检、一键配置（加入 fcitx5 输入法列表）、重载、导出诊断日志、打开设置窗口。
//!
//! 用法：
//!   rstype-config doctor
//!   rstype-config setup [--no-restart]
//!   rstype-config reload
//!   rstype-config shortcuts
//!   rstype-config logs
//!   rstype-config open

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use rstype_config::{doctor, Config};
use rstype_core::paths;

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn fcitx5_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RSTYPE_FCITX5_BIN").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    for p in [
        home().join(".local/bin/fcitx5"),
        PathBuf::from("/usr/local/bin/fcitx5"),
        PathBuf::from("/usr/bin/fcitx5"),
    ] {
        if p.exists() {
            return Some(p);
        }
    }
    let out = Command::new("sh").arg("-c").arg("command -v fcitx5").output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

fn busctl(args: &[&str]) -> bool {
    Command::new("busctl")
        .arg("--user")
        .args(args)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn fcitx_running() -> bool {
    let out = Command::new("busctl")
        .args([
            "--user",
            "call",
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            "s",
            "org.fcitx.Fcitx5",
        ])
        .output()
        .ok();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().ends_with("true"))
        .unwrap_or(false)
}

fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

fn set_ini_value_preserve(text: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let s = line.trim();
        if !s.is_empty() && !s.starts_with('#') && !s.starts_with('[') {
            if let Some((k, _)) = s.split_once('=') {
                if k.trim() == key {
                    lines.push(format!("{key}={value}"));
                    found = true;
                    continue;
                }
            }
        }
        lines.push(line.to_string());
    }
    if !found {
        lines.push(format!("{key}={value}"));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// 解析 fcitx5 profile 的分段结构，更新后原样保留其他分组/条目。
struct Section {
    header: String,
    lines: Vec<String>,
}

fn parse_sections(text: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            sections.push(Section { header: t.to_string(), lines: Vec::new() });
        } else if let Some(last) = sections.last_mut() {
            last.lines.push(line.to_string());
        } else if !t.is_empty() {
            // 顶部注释/空行：用空 header 的伪段承载
            sections.push(Section { header: String::new(), lines: vec![line.to_string()] });
        }
    }
    sections
}

fn render_sections(sections: &[Section]) -> String {
    let mut out = String::new();
    for s in sections {
        if !s.header.is_empty() {
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(&s.header);
            out.push('\n');
        }
        for l in &s.lines {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

fn get_key(section: &Section, key: &str) -> Option<String> {
    for l in &section.lines {
        let s = l.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            if k.trim() == key {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

fn set_key(section: &mut Section, key: &str, value: &str) {
    for l in section.lines.iter_mut() {
        let s = l.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if let Some((k, _)) = s.split_once('=') {
            if k.trim() == key {
                *l = format!("{key}={value}");
                return;
            }
        }
    }
    section.lines.push(format!("{key}={value}"));
}

fn group_index(header: &str) -> Option<usize> {
    let inner = header.trim().strip_prefix('[')?.strip_suffix(']')?;
    let rest = inner.strip_prefix("Groups/")?;
    if rest.contains('/') {
        return None;
    }
    rest.parse::<usize>().ok()
}

fn update_profile(existing: Option<&str>) -> (String, Vec<String>) {
    let mut changes = Vec::new();
    let mut sections = existing.map(parse_sections).unwrap_or_default();
    let group = sections
        .iter()
        .filter_map(|s| group_index(&s.header))
        .min()
        .unwrap_or(0);
    let group_header = format!("[Groups/{group}]");
    if !sections.iter().any(|s| s.header == group_header) {
        sections.push(Section {
            header: group_header.clone(),
            lines: vec!["Name=Default".into(), "Default Layout=us".into(), "DefaultIM=rstype".into()],
        });
        changes.push(format!("新建 {group_header}"));
    } else {
        let sec = sections.iter_mut().find(|s| s.header == group_header).unwrap();
        if get_key(sec, "Name").is_none() {
            set_key(sec, "Name", "Default");
            changes.push("补充组名 Default".into());
        }
        if get_key(sec, "Default Layout").is_none() {
            set_key(sec, "Default Layout", "us");
        }
        if get_key(sec, "DefaultIM").as_deref() != Some("rstype") {
            set_key(sec, "DefaultIM", "rstype");
            changes.push("默认输入法设为 rstype".into());
        }
    }
    // 查找组内条目
    let item_prefix = format!("[Groups/{group}/Items/");
    let has_item = sections.iter().any(|s| {
        s.header.starts_with(&item_prefix)
            && get_key(s, "Name").as_deref() == Some("rstype")
    });
    if !has_item {
        let next = sections
            .iter()
            .filter_map(|s| {
                let inner = s.header.strip_prefix(&item_prefix)?.strip_suffix(']')?;
                inner.parse::<usize>().ok()
            })
            .max()
            .map(|m| m + 1)
            .unwrap_or(0);
        let item_sec = Section {
            header: format!("{item_prefix}{next}]"),
            lines: vec!["Name=rstype".into(), "Layout=".into()],
        };
        match sections.iter().position(|s| s.header == "[GroupOrder]") {
            Some(idx) => sections.insert(idx, item_sec),
            None => sections.push(item_sec),
        }
        changes.push(format!("加入输入法条目 [{}{}]", item_prefix, next));
    }
    // GroupOrder
    let go = sections.iter().position(|s| s.header == "[GroupOrder]");
    let group_name = sections
        .iter()
        .find(|s| s.header == group_header)
        .and_then(|s| get_key(s, "Name"))
        .unwrap_or_else(|| "Default".into());
    match go {
        Some(idx) => {
            let key = group.to_string();
            let sec = &mut sections[idx];
            let has = sec.lines.iter().any(|l| l.trim().starts_with(&format!("{key}=")));
            if !has {
                set_key(sec, &key, &group_name);
                changes.push("补充 GroupOrder".into());
            }
        }
        None => {
            sections.push(Section {
                header: "[GroupOrder]".into(),
                lines: vec![format!("{group}={group_name}")],
            });
            changes.push("新建 [GroupOrder]".into());
        }
    }
    (render_sections(&sections), changes)
}

fn cmd_setup(no_restart: bool) -> Result<(), String> {
    println!("RsType 一键配置");
    let lex = paths::lexicon_candidates().into_iter().find(|p| p.exists());
    if lex.is_none() {
        return Err(format!(
            "未找到词库 lexicon.bin（已查找: {:?}）。请先安装词库，例如 cp data/lexicon.bin {}",
            paths::lexicon_candidates(),
            paths::data_dir().join("lexicon.bin").display()
        ));
    }
    println!("  词库: {}", lex.unwrap().display());

    let cfg_dir = paths::fcitx5_config_dir();
    let conf_path = cfg_dir.join("conf/rstype.conf");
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
    let theme_mode = read_ini_key(&conf_path, "ThemeMode").unwrap_or_else(|| "System".into());
    let classic_path = cfg_dir.join("conf/classicui.conf");
    if !classic_path.exists() {
        let conf = "Vertical Candidate List=False\nPerScreenDPI=False\nFont=\"Noto Sans CJK SC 11\"\nMenuFont=\"Noto Sans CJK SC 11\"\nTooltipFont=\"Noto Sans CJK SC 10\"\nUseAccentColor=False\n";
        write_atomic(&classic_path, conf).map_err(|e| format!("写入 {} 失败: {e}", classic_path.display()))?;
    }
    let (_, theme_desc) = apply_theme_config(&theme_mode);
    println!("  主题: {}（{}）", theme_desc, classic_path.display());

    // fcitx5 profile
    let profile_path = cfg_dir.join("profile");
    let existing = fs::read_to_string(&profile_path).ok();
    let (new_profile, changes) = update_profile(existing.as_deref());
    if changes.is_empty() && profile_path.exists() {
        println!("  输入法列表: {} 已包含 RsType", profile_path.display());
    } else {
        write_atomic(&profile_path, &new_profile)
            .map_err(|e| format!("写入 {} 失败: {e}", profile_path.display()))?;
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
                if write_atomic(&wrapper, script).is_ok() {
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
        restart_fcitx5()?;
    }
    println!("完成。");
    Ok(())
}

fn restart_fcitx5() -> Result<(), String> {
    let was_running = fcitx_running();
    if was_running {
        busctl(&[
            "call",
            "org.fcitx.Fcitx5",
            "/controller",
            "org.fcitx.Fcitx.Controller1",
            "Exit",
        ]);
        std::thread::sleep(Duration::from_millis(500));
    }
    if fcitx_running() {
        println!("  输入法: fcitx5 已重新加载");
        return Ok(());
    }
    // 先试 D-Bus 激活（系统/打包安装会随服务启动）
    if was_running {
        busctl(&[
            "call",
            "org.fcitx.Fcitx5",
            "/controller",
            "org.fcitx.Fcitx.Controller1",
            "Activate",
        ]);
        std::thread::sleep(Duration::from_millis(300));
        if fcitx_running() {
            println!("  输入法: fcitx5 已重新启动");
            return Ok(());
        }
    }
    let bin = fcitx5_bin().ok_or("未找到 fcitx5 可执行文件")?;
    let mut cmd = Command::new(&bin);
    cmd.arg("-r").arg("-d");
    if let Some(lib) = home().join(".local/lib/x86_64-linux-gnu").to_str() {
        let old = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        cmd.env("LD_LIBRARY_PATH", format!("{lib}:{old}"));
    }
    match cmd.status() {
        Ok(st) if st.success() => {
            println!("  输入法: 已启动 {}", bin.display());
            Ok(())
        }
        Ok(st) => Err(format!("启动 {} 失败（退出码 {:?}）", bin.display(), st.code())),
        Err(e) => Err(format!("启动 {} 失败: {e}", bin.display())),
    }
}

fn cmd_reload() -> Result<(), String> {
    if !fcitx_running() {
        return Err("fcitx5 未运行".into());
    }
    for addon in ["rstype", "classicui"] {
        let ok = busctl(&[
            "call",
            "org.fcitx.Fcitx5",
            "/controller",
            "org.fcitx.Fcitx.Controller1",
            "ReloadAddonConfig",
            "s",
            addon,
        ]);
        println!("重载 {addon}: {}", if ok { "成功" } else { "失败" });
    }
    Ok(())
}


fn read_ini_key(path: &Path, key: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with('[') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            if k.trim() == key {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// 根据主题模式更新 classicui.conf（Light/Dark 固定主题；System 交给 classicui 跟随系统色）。
/// 返回 (是否深色, 说明)。不存在的键会补齐，其余键原样保留。
fn apply_theme_config(mode: &str) -> (bool, String) {
    let classic = paths::fcitx5_config_dir().join("conf/classicui.conf");
    let base = fs::read_to_string(&classic).unwrap_or_else(|_| {
        "Vertical Candidate List=False\nPerScreenDPI=False\nFont=\"Noto Sans CJK SC 11\"\nMenuFont=\"Noto Sans CJK SC 11\"\nTooltipFont=\"Noto Sans CJK SC 10\"\n".to_string()
    });
    // 已有用户自定义主题（非 rstype 系列）时不覆盖 Theme
    let cur_theme = read_ini_key(&classic, "Theme").unwrap_or_default();
    let custom_theme = !cur_theme.is_empty()
        && cur_theme != "default"
        && cur_theme != "rstype"
        && cur_theme != "rstype-dark";
    let (dark, desc) = match mode {
        "Dark" => (true, "固定暗色（rstype-dark）".to_string()),
        "Light" => (false, "固定浅色（rstype）".to_string()),
        _ => (false, "跟随系统（UseDarkTheme=True，暗色时自动切换 rstype-dark）".to_string()),
    };
    let mut text = base;
    let mut set = |k: &str, v: &str| {
        text = set_ini_value_preserve(&text, k, v);
    };
    if !custom_theme {
        set("Theme", if mode == "Dark" { "rstype-dark" } else { "rstype" });
    }
    set("DarkTheme", "rstype-dark");
    set("UseDarkTheme", if mode == "System" { "True" } else { "False" });
    if let Some(parent) = classic.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = write_atomic(&classic, &text);
    (dark, desc)
}

fn cmd_theme(arg: Option<&str>) -> Result<(), String> {
    let conf = paths::fcitx5_config_dir().join("conf/rstype.conf");
    let mode = match arg {
        Some(a) => match a.to_ascii_lowercase().as_str() {
            "auto" | "system" => "System",
            "light" => "Light",
            "dark" => "Dark",
            other => return Err(format!("未知主题模式: {other}（可用 auto / light / dark）")),
        },
        None => match read_ini_key(&conf, "ThemeMode").as_deref() {
            Some("Dark") => "Dark",
            Some("Light") => "Light",
            _ => "System",
        },
    };
    if arg.is_some() {
        let base = fs::read_to_string(&conf).unwrap_or_else(|_| {
            Config::default().to_ini()
        });
        let text = set_ini_value_preserve(&base, "ThemeMode", mode);
        if let Some(parent) = conf.parent() {
            let _ = fs::create_dir_all(parent);
        }
        write_atomic(&conf, &text).map_err(|e| format!("写入 {} 失败: {e}", conf.display()))?;
    }
    let (_dark, desc) = apply_theme_config(mode);
    println!("主题模式: {}（{}）", mode, desc);
    println!("已更新 {}", paths::fcitx5_config_dir().join("conf/classicui.conf").display());
    if fcitx_running() {
        let ok = busctl(&[
            "call", "org.fcitx.Fcitx5", "/controller",
            "org.fcitx.Fcitx.Controller1", "ReloadAddonConfig", "s", "classicui",
        ]);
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
    write_atomic(&path, &text).map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    println!("已导出诊断日志（不含输入内容）: {}", path.display());
    Ok(())
}

fn cmd_check_update(url_arg: Option<&str>) -> Result<(), String> {
    let conf = paths::fcitx5_config_dir().join("conf/rstype.conf");
    let cfg = Config::load(&conf);
    if cfg.offline_mode {
        println!("单机模式已开启（OfflineMode=True），未发起网络请求。");
        println!("如需检查更新，请先在 设置 → 关于 中关闭单机模式，并配置 UpdateUrl。");
        return Ok(());
    }
    let url = url_arg
        .map(|s| s.to_string())
        .or_else(|| std::env::var("RSTYPE_UPDATE_URL").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| cfg.update_url.trim().to_string());
    if url.is_empty() {
        println!("未配置更新源：请在 rstype.conf 设置 UpdateUrl=<update.json 地址>，或使用 --url。");
        return Ok(());
    }
    println!("检查更新：{url}");
    let body = if let Some(path) = url.strip_prefix("file://") {
        fs::read_to_string(path).map_err(|e| format!("读取更新清单 {path} 失败: {e}"))?
    } else if url.starts_with("https://") || url.starts_with("http://") {
        let out = Command::new("curl")
            .args([
                "--fail", "--silent", "--show-error", "--location", "--max-time", "10",
                "--user-agent", &format!("RsType/{}", env!("CARGO_PKG_VERSION")),
                &url,
            ])
            .output()
            .map_err(|e| format!("无法执行 curl: {e}（请安装 curl）"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("获取更新清单失败: {}", err.trim()));
        }
        String::from_utf8(out.stdout).map_err(|_| "更新清单不是 UTF-8 文本".to_string())?
    } else {
        return Err("更新源仅支持 http(s):// 或 file:// 地址".into());
    };
    let manifest = rstype_config::update::parse_manifest(&body)
        .ok_or_else(|| "更新清单格式无效（需要包含 version 字段的 JSON）".to_string())?;
    let current = env!("CARGO_PKG_VERSION");
    println!("当前版本：v{current}    最新版本：v{}", manifest.version);
    if manifest.published_at.is_empty() {
        println!("发布时间：（未提供）");
    } else {
        println!("发布时间：{}", manifest.published_at);
    }
    if !manifest.notes.is_empty() {
        println!("更新说明：\n{}", manifest.notes);
    }
    if rstype_config::update::evaluate(current, &manifest) {
        println!("\n发现新版本 v{}（当前 v{current}）。", manifest.version);
        if !manifest.url.is_empty() {
            println!("下载地址：{}", manifest.url);
        }
        if !manifest.sha256.is_empty() {
            println!("SHA256：{}", manifest.sha256);
        }
        println!("当前仅提示更新，不会自动下载或静默安装；请确认来源与校验和后手动安装。");
    } else {
        println!("\n已是最新版本（v{current}）。");
    }
    Ok(())
}

fn cmd_shortcuts() -> Result<(), String> {
    let conf = paths::fcitx5_config_dir().join("conf/rstype.conf");
    let cfg = Config::load(&conf);
    let shift = match cfg.shift_toggle {
        rstype_config::ShiftToggle::Both => "左右 Shift",
        rstype_config::ShiftToggle::Left => "仅左 Shift",
        rstype_config::ShiftToggle::Right => "仅右 Shift",
        rstype_config::ShiftToggle::Off => "已关闭",
    };
    let toggle = if cfg.toggle_key.trim().is_empty() {
        "未设置（在设置 → 输入页填写，如 Ctrl+Shift+Space、Alt+A、F9）".to_string()
    } else {
        cfg.toggle_key.trim().to_string()
    };
    let sections: &[(&str, &[(&str, &str)])] = &[
        ("中英文与标点", &[
            ("单按 Shift", "切换中英文"),
            ("Ctrl+Space", "fcitx5 输入法切换（中英文 / 输入法间切换）"),
            ("自定义切中英", "在设置 → 输入页配置 ToggleKey"),
            ("Shift+Space", "切换全角 / 半角字符模式（未组合时）"),
            ("状态栏「中/英」「全/半角标点」", "鼠标点击立即切换（需开启状态栏）"),
            ("( [ { < \" '", "中英文自动配对括号引号，光标停在中间；再按右半键跳过"),
            ("\\", "中文模式输出顿号「、」"),
            ("'", "组合中作隔音符（xi'an）；未组合时输出引号并配对"),
            ("数字后 . , : ; _", "保持半角（3.14、12:30）"),
        ]),
        ("输入与选词", &[
            ("字母", "全拼 / 简拼 / 全拼+首字母 / 中英混打"),
            ("1 – 9", "选择当前页对应候选"),
            ("空格", "上屏当前选中候选（v 主菜单中确认分类）"),
            ("回车", "直接上屏原始输入字母（不选词）"),
            ("退格", "删除上一个拼音字母 / 回退联想"),
            ("Esc", "取消本次组合并关闭候选框"),
            ("← / →", "移动候选光标"),
            ("↑", "上一页（常规候选条）"),
            ("↓", "展开候选网格（未展开时）；网格内上下移动"),
            ("- = / PgUp PgDn / Tab Shift+Tab", "上一页 / 下一页"),
            ("[ / ]", "以词定字：当前候选首字 / 尾字上屏"),
            ("Ctrl+Delete", "忘词：删除当前候选学习记录"),
            ("标点键", "组合中先上屏当前候选，再输出中文标点"),
            ("Super+.", "直接打开表情面板"),
            ("鼠标左键", "点击候选直接上屏（无悬浮高亮）"),
        ]),
        ("候选展开网格", &[
            ("↓", "展开为 6 列网格（长候选自动跨列）"),
            ("方向键", "在网格内上下左右移动"),
            ("1 – 6", "选择当前选中行第 N 个候选（仅选中行显示序号）"),
            ("↑（第一行）", "收起网格回普通候选条"),
            ("PgUp PgDn / Tab / - =", "网格翻页"),
            ("Esc", "直接关闭候选框并取消组合"),
            ("滚轮", "在候选框上滚动翻页"),
        ]),
        ("v 工具栏与面板", &[
            ("v", "打开 v 工具栏：1 计算 / 2 剪贴板 / 3 常用语 / 4 表情 / 5 符号"),
            ("1 – 5", "在 v 主菜单选择分类（v1 进入计算器）"),
            ("字母关键词", "进入面板后直接输入拼音 / 英文 / 编码搜索；v 主菜单直接输入关键词搜表情和符号"),
            ("Ctrl+P", "剪贴板面板：置顶 / 取消置顶（★）"),
            ("Delete", "剪贴板面板：删除当前条目"),
            ("Shift+Delete", "剪贴板面板：清空全部历史"),
            ("Esc", "关闭面板并取消本次组合"),
        ]),
        ("计算器与快捷转换（v 工具栏）", &[
            ("v1 / v=", "进入计算器，空表达式显示提示框"),
            ("数字与 + - * / % ( ) .", "输入算式；Shift+= 输入加号，小键盘运算符可用"),
            ("sj", "当前日期时间"),
            ("12.19", "日期转换（十二月十九日 / 12月19日）"),
            ("123", "金额大小写（壹佰贰拾叁元整 / 一百二十三元整）"),
            ("空格 / 1 – 9", "上屏计算结果或转换结果"),
        ]),
        ("联想与表情", &[
            ("Tab（上屏后）", "显示后续联想词（需开启联想）"),
            ("1 – 9 / 方向键 / 鼠标左键", "选择联想词继续上屏"),
            ("Esc / 退格", "关闭联想"),
            ("Super+.", "直接打开表情面板；v 表情 / 符号面板支持最近使用置顶与搜索"),
        ]),
    ];
    fn display_width(s: &str) -> usize {
        s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
    }
    println!("RsType 快捷键速查（设置窗口左侧「快捷键」页支持搜索）\n");
    for (title, entries) in sections {
        println!("【{title}】");
        for (keys, desc) in *entries {
            let pad = 34usize.saturating_sub(display_width(keys)).max(1);
            println!("  {keys}{}{desc}", " ".repeat(pad));
        }
        println!();
    }
    println!("当前配置：单按 Shift = {shift}；自定义切中英 = {toggle}");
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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("help");
    let res = match cmd {
        "doctor" => doctor::run(),
        "setup" => cmd_setup(args.iter().any(|a| a == "--no-restart")),
        "reload" => cmd_reload(),
        "theme" => cmd_theme(args.get(1).map(|s| s.as_str())),
        "shortcuts" | "keys" => cmd_shortcuts(),
        "check-update" => {
            let url = args.iter().position(|a| a == "--url").and_then(|i| args.get(i + 1));
            cmd_check_update(url.map(|s| s.as_str()))
        }
        "logs" => cmd_logs(),
        "open" => cmd_open(),
        "version" | "--version" => {
            println!("rstype-config {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => {
            eprintln!("用法:\n  rstype-config doctor\n  rstype-config setup [--no-restart]\n  rstype-config reload\n  rstype-config theme [auto|light|dark]\n  rstype-config shortcuts\n  rstype-config check-update [--url URL]\n  rstype-config logs\n  rstype-config open");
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
