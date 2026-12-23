//! 环境自检（`rstype-cli doctor` / `rstype-config doctor`）。
//!
//! 只读检查，不修改任何文件；输出不包含用户输入内容。

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use rstype_core::{paths, Lexicon};

use crate::{Config, PunctuationStyle};

struct Report {
    out: String,
    issues: usize,
}

impl Report {
    fn new() -> Self {
        Self { out: String::new(), issues: 0 }
    }

    fn line(&mut self, s: impl AsRef<str>) {
        self.out.push_str(s.as_ref());
        self.out.push('\n');
    }

    fn ok(&mut self, title: &str, detail: impl std::fmt::Display) {
        self.line(format!("[✓] {title}: {detail}"));
    }

    fn warn(&mut self, title: &str, detail: impl std::fmt::Display) {
        self.issues += 1;
        self.line(format!("[!] {title}: {detail}"));
    }

    fn bad(&mut self, title: &str, detail: impl std::fmt::Display) {
        self.issues += 1;
        self.line(format!("[✗] {title}: {detail}"));
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn plugin_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(p) = std::env::var_os("RSTYPE_ADDON_LIB").filter(|v| !v.is_empty()) {
        v.push(PathBuf::from(p));
    }
    let home = home();
    v.push(home.join(".local/lib/x86_64-linux-gnu/fcitx5/librstype.so"));
    v.push(home.join(".local/lib/aarch64-linux-gnu/fcitx5/librstype.so"));
    v.push(home.join(".local/lib/fcitx5/librstype.so"));
    v.push(PathBuf::from("/usr/lib/x86_64-linux-gnu/fcitx5/librstype.so"));
    v.push(PathBuf::from("/usr/lib/aarch64-linux-gnu/fcitx5/librstype.so"));
    v.push(PathBuf::from("/usr/local/lib/fcitx5/librstype.so"));
    v
}

fn theme_dirs_named(name: &str) -> Vec<PathBuf> {
    let home = home();
    vec![
        home.join(".local/share/fcitx5/themes").join(name),
        PathBuf::from("/usr/share/fcitx5/themes").join(name),
        PathBuf::from("/usr/local/share/fcitx5/themes").join(name),
    ]
}

fn find_theme(name: &str) -> Option<PathBuf> {
    theme_dirs_named(name).into_iter().find(|p| p.exists())
}

fn ini_value(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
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

fn profile_has_rstype(path: &Path) -> (bool, bool) {
    // (profile 存在且含 rstype, DefaultIM 是 rstype)
    let Ok(text) = std::fs::read_to_string(path) else {
        return (false, false);
    };
    let has = text.lines().any(|l| l.trim().eq_ignore_ascii_case("Name=rstype"));
    let default = text
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case("DefaultIM=rstype"));
    (has, default)
}

/// 生成自检报告文本与问题数量。
pub fn collect() -> (String, usize) {
    let mut r = Report::new();
    r.line("RsType 环境自检");
    r.line("================");
    r.ok(
        "引擎版本",
        format!(
            "{}（C ABI v{}，{}/{}）",
            rstype_core::VERSION,
            rstype_core::ABI_VERSION,
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    );
    let distro = crate::system_info::detect_distro();
    if distro.id.is_empty() {
        r.line("[·] 系统发行版: 未知（未读取到 /etc/os-release；更新检查将使用通用清单）");
    } else {
        let fam = match distro.package_family() {
            "deb" => "deb 系",
            "rpm" => "rpm 系",
            "arch" => "Arch 系",
            _ => "未归类",
        };
        r.ok("系统发行版", format!("{} · {} · {}", distro.display(), fam, std::env::consts::ARCH));
    }

    // 1) 配置文件与数据路径
    let conf_path = paths::config_path();
    let legacy_conf_path = paths::legacy_config_path();
    let effective_conf = if conf_path.exists() {
        Some(conf_path.clone())
    } else if legacy_conf_path.exists() {
        r.line(format!(
            "[·] 配置迁移: 检测到旧配置 {}；运行时将自动只读迁移到 {}（保留未知键、不删除旧文件）",
            legacy_conf_path.display(),
            conf_path.display()
        ));
        Some(legacy_conf_path.clone())
    } else {
        None
    };
    if let Some(effective) = effective_conf {
        let cfg = Config::load(&effective);
        let scheme_label = if cfg.scheme == "full" {
            "全拼".to_string()
        } else {
            cfg.scheme.clone()
        };
        r.ok(
            "配置文件",
            format!(
                "{}（方案={}，标点={}，繁体={}，u 模式={}，五笔自动上屏/余码={}/{}，打字统计={}，开发者模式={}）",
                effective.display(),
                scheme_label,
                match cfg.punctuation_style {
                    PunctuationStyle::Fullwidth => "全角",
                    PunctuationStyle::Halfwidth => "半角",
                },
                if cfg.traditional_output { "开" } else { "关" },
                if cfg.umode_enabled { "开" } else { "关" },
                if cfg.wubi_auto_commit { "开" } else { "关" },
                if cfg.wubi_show_remaining { "开" } else { "关" },
                if cfg.stats_enabled { "开" } else { "关" },
                if cfg.developer_mode { "开" } else { "关" },
            ),
        );
        let text = std::fs::read_to_string(&effective).unwrap_or_default();
        let obsolete: Vec<&str> = crate::OBSOLETE_KEYS
            .iter()
            .copied()
            .filter(|key| {
                text.lines().any(|line| {
                    let s = line.trim();
                    !s.starts_with('#')
                        && s.split_once('=').is_some_and(|(k, _)| k.trim() == *key)
                })
            })
            .collect();
        if !obsolete.is_empty() {
            r.line(format!(
                "[·] 配置清理: 检测到已废弃配置键 {}（已不生效，可手动删除或运行设置窗口「恢复默认设置」清理）",
                obsolete.join("、")
            ));
        }
    } else {
        r.warn(
            "配置文件",
            format!("{} 不存在（将使用默认配置，可运行 rstype-config setup 生成）", conf_path.display()),
        );
    }
    let data_dir = paths::data_dir();
    if data_dir.exists() {
        r.ok("数据目录", data_dir.display());
    } else {
        r.warn("数据目录", format!("{} 不存在", data_dir.display()));
    }
    for (title, p) in [
        ("常用语文件", paths::phrases_path()),
        ("用户词库", paths::user_model_path()),
    ] {
        if p.exists() {
            r.ok(title, p.display());
        } else {
            r.line(format!("[·] {title}: {}（尚未创建）", p.display()));
        }
    }

    // 2) 词库
    let cands = paths::lexicon_candidates();
    match cands.iter().find(|p| p.exists()) {
        Some(p) => match Lexicon::load(p) {
            Ok(lex) => r.ok(
                "词库",
                format!(
                    "{}（节点 {}，词条 {}，英文 {}，二元语法 {}，{}，约 {:.1} MB）",
                    p.display(),
                    lex.node_count(),
                    lex.entry_count(),
                    lex.en_count(),
                    lex.bigram_count(),
                    if lex.is_mmap() { "mmap 按需分页" } else { "已读入内存" },
                    lex.mem_size() as f64 / 1_048_576.0,
                ),
            ),
            Err(e) => r.bad("词库", format!("{} 加载失败: {e}", p.display())),
        },
        None => r.bad(
            "词库",
            format!("未找到 lexicon.bin（已查找: {}）", cands.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")),
        ),
    }

    // 2.5) 输入方案 / 简繁映射 / u 模式字库 / 打字统计目录
    let mut scheme_ok: Vec<String> = Vec::new();
    let mut scheme_bad: Vec<String> = Vec::new();
    let builtin_ids = rstype_core::scheme::BUILTIN_SCHEMES
        .iter()
        .copied()
        .chain(rstype_core::scheme::CODETABLE_SCHEMES.iter().copied());
    for (id, _name) in builtin_ids {
        match rstype_core::scheme::load_scheme_any(id, None) {
            Ok(s) => scheme_ok.push(format!("{}（{}）", s.name(), s.id())),
            Err(e) => scheme_bad.push(format!("{id}: {e}")),
        }
    }
    if scheme_bad.is_empty() {
        r.ok(
            "输入方案数据",
            format!(
                "{} 套均可用：{}（查找顺序: RSTYPE_SCHEMES → {} → /usr/share/rstype/schemes → /usr/local/share/rstype/schemes）",
                scheme_ok.len(),
                scheme_ok.join("、"),
                data_dir.join("schemes").display()
            ),
        );
    } else {
        r.warn(
            "输入方案数据",
            format!(
                "{}/{} 套可用；不可用项在设置中置灰并回退全拼：{}",
                scheme_ok.len(),
                scheme_ok.len() + scheme_bad.len(),
                scheme_bad.join("；")
            ),
        );
    }
    match rstype_core::traditional::load_trad_default(None) {
        Ok(t) => r.ok(
            "简繁映射表",
            format!(
                "trad.bin（字表 {}，词组 {}，{} KB）",
                t.char_count(),
                t.phrase_count(),
                t.file_len() / 1024
            ),
        ),
        Err(e) => r.line(format!(
            "[·] 简繁映射表: 未安装或不可用（{e}）；开启繁体输出时自动回退简体"
        )),
    }
    match rstype_core::glyph::load_glyph_default(None) {
        Ok(g) => r.ok(
            "u 模式字库",
            format!("glyph.bin（{} 字，{} KB）", g.len(), g.file_len() / 1024),
        ),
        Err(e) => r.warn(
            "u 模式字库",
            format!("{e}；u 模式自动禁用，全拼不受影响"),
        ),
    }
    let stats_cfg = Config::load(&conf_path);
    let stats_dir = paths::stats_dir();
    let mut stats_files = 0usize;
    let mut stats_bad = 0usize;
    if stats_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&stats_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !rstype_core::stats::is_valid_date(stem) {
                    continue;
                }
                stats_files += 1;
                let ok = std::fs::read_to_string(&p)
                    .ok()
                    .and_then(|t| rstype_core::stats::StatsDay::from_json(&t))
                    .is_some_and(|day| day.date == stem);
                if !ok {
                    stats_bad += 1;
                }
            }
        }
    }
    if stats_bad > 0 {
        r.warn(
            "打字统计",
            format!(
                "目录 {} 中有 {} 个统计文件无法解析或已损坏（不计入汇总；可在设置「统计」页清空）",
                stats_dir.display(),
                stats_bad
            ),
        );
    } else if stats_cfg.stats_enabled {
        r.ok(
            "打字统计",
            format!(
                "已开启（保留 {} 天，已记录 {} 天；只统计计数与字数，不记录输入内容）；目录 {}",
                stats_cfg.stats_retention_days,
                stats_files,
                stats_dir.display()
            ),
        );
    } else if stats_files > 0 {
        r.ok(
            "打字统计",
            format!(
                "已关闭（历史记录 {} 天，保留 {} 天，可一键清空）；目录 {}",
                stats_files,
                stats_cfg.stats_retention_days,
                stats_dir.display()
            ),
        );
    } else {
        r.line(format!(
            "[·] 打字统计: 默认关闭（启用后按天写入 {}，只统计计数与字数，不记录输入内容）",
            stats_dir.display()
        ));
    }

    // R-84 输入法环境切换状态（只读检查，不创建快照）
    let env_snap_path = crate::env_switch::env_snapshot_path();
    if env_snap_path.exists() {
        match crate::env_switch::Snapshot::load(&env_snap_path) {
            Ok(snap) => {
                let meta = std::fs::metadata(&env_snap_path).ok();
                let mode_bits = meta
                    .as_ref()
                    .map(|m| m.permissions().mode() & 0o777)
                    .unwrap_or(0);
                let mode_now = crate::env_switch::read_mode();
                let desc = format!(
                    "当前模式={}，原框架={}，系统基准={}（{}），快照={}",
                    mode_now,
                    snap.framework,
                    snap.baseline_path,
                    if snap.baseline_found { "可用" } else { "缺失或无效" },
                    env_snap_path.display()
                );
                if mode_bits != 0o600 {
                    r.warn(
                        "输入法环境",
                        format!("{desc}；快照权限应为 0600，实际 {:04o}（可重新运行 rstype-config env redetect）", mode_bits),
                    );
                } else {
                    r.ok("输入法环境", desc);
                }
                if !snap.baseline_found && !snap.baseline_error.is_empty() {
                    r.line(format!("[·] 输入法环境基准说明: {}", snap.baseline_error));
                }
            }
            Err(e) => r.warn(
                "输入法环境",
                format!("{e}；可运行 rstype-config env redetect 重新生成"),
            ),
        }
    } else {
        r.line(format!(
            "[·] 输入法环境: 尚未生成用户快照（默认 rstype 接管模式；首次启用或运行 rstype-config env status 时生成 {}）",
            env_snap_path.display()
        ));
    }

    // 3) fcitx5 与插件
    match crate::ime::fcitx5_bin() {
        Some(bin) => {
            let ver = Command::new(&bin)
                .arg("--version")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_string())
                .unwrap_or_default();
            if ver.contains("4.9") {
                r.bad(
                    "fcitx5",
                    format!("{} 版本过低/是 4.99 快照（{}），RsType 需要 fcitx5 5.1.x", bin.display(), ver),
                );
            } else if ver.is_empty() {
                r.warn("fcitx5", format!("{} 无法获取版本号", bin.display()));
            } else {
                r.ok("fcitx5", format!("{}（{}）", bin.display(), ver));
            }
        }
        None => r.bad("fcitx5", "未找到 fcitx5 可执行文件（~/.local/bin/fcitx5 或 /usr/bin/fcitx5）"),
    }
    match plugin_candidates().iter().find(|p| p.exists()) {
        Some(p) => r.ok("RsType 插件", p.display()),
        None => r.bad(
            "RsType 插件",
            "未找到 librstype.so（需要先安装插件到 ~/.local/lib/x86_64-linux-gnu/fcitx5/）",
        ),
    }
    let light_theme = find_theme("rstype");
    let dark_theme = find_theme("rstype-dark");
    match (&light_theme, &dark_theme) {
        (Some(l), Some(d)) => r.ok("候选窗主题", format!("{}（浅色），{}（暗色）", l.display(), d.display())),
        (Some(l), None) => {
            r.line(format!("[✓] 候选窗主题: {}（浅色）", l.display()));
            r.warn("暗色主题", "未找到 rstype-dark 主题目录，跟随系统/暗色模式时会回退为浅色");
        }
        (None, Some(d)) => {
            r.line(format!("[✓] 候选窗主题: {}（暗色）", d.display()));
            r.warn("浅色主题", "未找到 rstype 主题目录（候选窗会回退为 classicui 默认皮肤）");
        }
        (None, None) => r.warn("候选窗主题", "未找到 rstype / rstype-dark 主题目录（候选窗会回退为 classicui 默认皮肤）"),
    }
    // 主题模式与 classicui 配置是否一致（跟随系统依赖 UseDarkTheme=True + DarkTheme=rstype-dark）
    let theme_mode = ini_value(&conf_path, "ThemeMode").unwrap_or_else(|| "System".into());
    let classic_conf = [
        crate::ime::classicui_conf_path(),
        PathBuf::from("/etc/xdg/fcitx5/conf/classicui.conf"),
        PathBuf::from("/usr/share/fcitx5/conf/classicui.conf"),
    ]
    .into_iter()
    .find(|p| p.exists())
    .unwrap_or_else(crate::ime::classicui_conf_path);
    let classic_theme = ini_value(&classic_conf, "Theme").unwrap_or_else(|| "rstype".into());
    let classic_dark = ini_value(&classic_conf, "DarkTheme").unwrap_or_else(|| "default-dark".into());
    let use_dark = ini_value(&classic_conf, "UseDarkTheme").unwrap_or_else(|| "False".into());
    let follow = use_dark.eq_ignore_ascii_case("true");
    let desc = format!(
        "ThemeMode={theme_mode}，Theme={classic_theme}，DarkTheme={classic_dark}，UseDarkTheme={use_dark}"
    );
    if theme_mode == "System" && !follow {
        r.warn(
            "主题配置",
            format!("{desc}；跟随系统需要 UseDarkTheme=True（可运行 rstype-config theme auto 修复）"),
        );
    } else if follow && classic_dark != "rstype-dark" {
        r.warn("主题配置", format!("{desc}；跟随系统时暗色主题应为 rstype-dark"));
    } else {
        r.ok("主题配置", desc);
    }

    // 4) fcitx5 配置与运行状态
    let user_profile = crate::ime::profile_path();
    let system_profile = [
        PathBuf::from("/etc/xdg/fcitx5/profile"),
        PathBuf::from("/usr/share/fcitx5/profile"),
    ]
    .into_iter()
    .find(|p| p.exists());
    let (profile_path, is_system_default) = if user_profile.exists() {
        (Some(user_profile.clone()), false)
    } else {
        (system_profile, true)
    };
    if let Some(profile) = profile_path {
        let (has, default) = profile_has_rstype(&profile);
        if !has {
            r.warn("输入法列表", format!("{} 中没有 RsType（可运行 rstype-config setup 加入）", profile.display()));
        } else if !default {
            r.warn("输入法列表", "已包含 RsType，但 DefaultIM 不是 rstype（新窗口会先落到其他输入法）");
        } else if is_system_default {
            r.ok("输入法列表", format!("系统默认 profile 已包含 RsType 且为默认输入法（{}）", profile.display()));
        } else {
            r.ok("输入法列表", "profile 已包含 RsType 且为默认输入法");
        }
    } else {
        r.warn(
            "输入法列表",
            format!("{} 不存在（可运行 rstype-config setup 生成，或检查 /etc/xdg/fcitx5/profile）", user_profile.display()),
        );
    }
    match crate::ime::fcitx_running() {
        Some(true) => r.ok("运行状态", "org.fcitx.Fcitx5 已在会话总线运行"),
        Some(false) => r.warn("运行状态", "fcitx5 未运行（可运行 fcitx5 -r -d 或 rstype-config setup）"),
        None => r.line("[·] 运行状态: 无法查询（缺少 busctl）"),
    }

    // 5) 桌面会话
    let desktop = crate::system_info::detect_desktop();
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into());
    let wayland = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let display = std::env::var("DISPLAY").unwrap_or_default();
    let mut session_desc = format!(
        "桌面={}，类型={session}",
        if desktop.desktop.is_empty() { "未知" } else { desktop.desktop.as_str() }
    );
    if !display.is_empty() {
        session_desc.push_str(&format!("，DISPLAY={display}"));
    }
    if !wayland.is_empty() {
        session_desc.push_str(&format!("，WAYLAND_DISPLAY={wayland}"));
    }
    if session.eq_ignore_ascii_case("wayland") || !wayland.is_empty() {
        let xwayland = !display.is_empty();
        r.warn(
            "桌面会话",
            format!(
                "{session_desc}；候选窗与按键由 fcitx5 Wayland 前端处理{}；图像剪贴板写回/开始菜单定位依赖 X11/XWayland，失效时请确认 XWayland 正常",
                if xwayland { "（已发现 XWayland DISPLAY）" } else { "（未发现 XWayland DISPLAY）" }
            ),
        );
    } else {
        r.ok("桌面会话", session_desc);
    }
    let gtk = std::env::var("GTK_IM_MODULE").unwrap_or_default();
    let qt = std::env::var("QT_IM_MODULE").unwrap_or_default();
    let xmod = std::env::var("XMODIFIERS").unwrap_or_default();
    r.line(format!(
        "[·] 输入法环境变量: GTK_IM_MODULE={} QT_IM_MODULE={} XMODIFIERS={}",
        if gtk.is_empty() { "(未设置)" } else { &gtk },
        if qt.is_empty() { "(未设置)" } else { &qt },
        if xmod.is_empty() { "(未设置)" } else { &xmod }
    ));

    // 6) 更新检查
    let upd_cfg = Config::load(&conf_path);
    let builtin_urls = crate::update::default_update_urls(
        crate::update::current_arch(),
        &distro.update_key(),
    );
    let configured = upd_cfg.update_url.trim();
    let source = if !configured.is_empty() {
        format!("配置覆盖：{configured}")
    } else if builtin_urls.is_empty() {
        "暂无可用更新检查地址（开发版本）".to_string()
    } else if builtin_urls.len() > 1 {
        format!("内置地址：{}（取不到专用清单时回退通用清单）", builtin_urls.join(" → "))
    } else {
        format!("内置地址：{}", builtin_urls[0])
    };
    r.line(format!(
        "[·] 自动更新: CheckUpdate={}，更新检查地址={}（默认开启，后台每天最多检查一次，失败约 1 小时后重试；发现新版本只提示，由用户在设置中确认后下载并安装；安全方案见 docs/自动更新方案.md）",
        if upd_cfg.check_update { "True" } else { "False" },
        source
    ));

    let issues = r.issues;
    r.line(format!("自检完成：{} 个问题", issues));
    (r.out, issues)
}

/// 打印自检报告；有问题时返回 Err 以便命令行以非零退出（仍会完整输出）。
pub fn run() -> Result<(), String> {
    let (text, issues) = collect();
    print!("{text}");
    if issues > 0 {
        Err(format!("环境自检发现 {issues} 个问题"))
    } else {
        Ok(())
    }
}
