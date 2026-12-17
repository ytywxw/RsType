//! 环境自检（`rstype-cli doctor` / `rstype-config doctor`）。
//!
//! 只读检查，不修改任何文件；输出不包含用户输入内容。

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

fn fcitx5_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RSTYPE_FCITX5_BIN").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    let cands = [
        home().join(".local/bin/fcitx5"),
        PathBuf::from("/usr/local/bin/fcitx5"),
        PathBuf::from("/usr/bin/fcitx5"),
    ];
    for p in cands {
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(out) = Command::new("sh").arg("-c").arg("command -v fcitx5").output() {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !s.is_empty() {
            return Some(PathBuf::from(s));
        }
    }
    None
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

fn busctl_has_fcitx() -> Option<bool> {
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
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    Some(s.trim().ends_with("true"))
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

    // 1) 配置文件与数据路径
    let conf_path = paths::fcitx5_config_dir().join("conf/rstype.conf");
    if conf_path.exists() {
        let cfg = Config::load(&conf_path);
        r.ok(
            "配置文件",
            format!(
                "{}（标点={}）",
                conf_path.display(),
                match cfg.punctuation_style {
                    PunctuationStyle::Fullwidth => "全角",
                    PunctuationStyle::Halfwidth => "半角",
                },
            ),
        );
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

    // 3) fcitx5 与插件
    match fcitx5_bin() {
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
        paths::fcitx5_config_dir().join("conf/classicui.conf"),
        PathBuf::from("/etc/xdg/fcitx5/conf/classicui.conf"),
        PathBuf::from("/usr/share/fcitx5/conf/classicui.conf"),
    ]
    .into_iter()
    .find(|p| p.exists())
    .unwrap_or_else(|| paths::fcitx5_config_dir().join("conf/classicui.conf"));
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
    let fcitx_cfg = paths::fcitx5_config_dir();
    let user_profile = fcitx_cfg.join("profile");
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
    match busctl_has_fcitx() {
        Some(true) => r.ok("运行状态", "org.fcitx.Fcitx5 已在会话总线运行"),
        Some(false) => r.warn("运行状态", "fcitx5 未运行（可运行 fcitx5 -r -d 或 rstype-config setup）"),
        None => r.line("[·] 运行状态: 无法查询（缺少 busctl）"),
    }

    // 5) 桌面会话
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into());
    let wayland = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    let display = std::env::var("DISPLAY").unwrap_or_default();
    let mut session_desc = format!("类型={session}");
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
    let builtin_url = crate::update::default_update_url(crate::update::current_arch());
    let configured = upd_cfg.update_url.trim();
    let source = if !configured.is_empty() {
        format!("配置文件覆盖：{configured}")
    } else if builtin_url.is_empty() {
        "内置 GitHub Releases 更新源尚未配置（开发版本）".to_string()
    } else {
        format!("内置 GitHub Releases：{builtin_url}")
    };
    r.line(format!(
        "[·] 自动更新: CheckUpdate={}，更新源={}（默认开启，后台每天最多检查一次，失败约 1 小时后重试；发现新版本只提示，由用户在设置中确认后下载并安装；安全方案见 docs/自动更新方案.md）",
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
