//! rsType 配置：自有配置文件 `~/.config/rstype/rstype.conf` 的 INI 读写与旧路径迁移。
//!
//! 设计目标（与文档 §6.8、Phase R RF-03 一致）：
//! - 开关只认 `True` / `False`；枚举值区分大小写；未知值回退默认值；
//! - 数字越界夹取；
//! - 未知键 / 未知分组在写回时原样保留；
//! - 注释只支持整行 `#`；
//! - 规范路径 `~/.config/rstype/rstype.conf`；旧路径 `~/.config/fcitx5/conf/rstype.conf`
//!   只读迁移（原样复制、保留未知键、不删除旧文件）；
//! - 不使用任何第三方依赖。

use std::fs;
use std::io;
use std::path::Path;

use rstype_core::paths;
use rstype_core::{FuzzyOptions, Options};

pub mod doctor;
pub mod ime;
pub mod update;

/// 旧配置迁移结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationStatus {
    /// 新路径已存在，无需迁移。
    AlreadyExists,
    /// 已从旧路径原样复制到新路径（旧文件保留）。
    Migrated,
    /// 新旧路径都不存在（使用默认配置）。
    NoLegacy,
}

/// 若新配置不存在而旧配置存在，则把旧文件原样只读迁移到新路径。
///
/// - 保留原文件全部内容（包括未知键、注释与废弃键）；
/// - 不删除、不修改旧文件；
/// - 新文件通过同目录临时文件原子替换写入。
pub fn migrate_legacy_config_if_needed() -> io::Result<MigrationStatus> {
    let new_path = paths::config_path();
    if new_path.exists() {
        return Ok(MigrationStatus::AlreadyExists);
    }
    let legacy = paths::legacy_config_path();
    let text = match fs::read_to_string(&legacy) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(MigrationStatus::NoLegacy),
        Err(e) => return Err(e),
    };
    write_atomic(&new_path, &text)?;
    Ok(MigrationStatus::Migrated)
}

/// 读取生效配置：优先新路径；新路径不存在时先尝试从旧路径迁移。
pub fn load_effective_config() -> Config {
    let _ = migrate_legacy_config_if_needed();
    let path = paths::config_path();
    if path.exists() {
        Config::load(&path)
    } else {
        Config::default()
    }
}

/// 原子写入文本文件（自动创建父目录）。
pub fn write_atomic(path: &Path, content: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut f = fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// 新建 `classicui.conf` 时的默认内容（`rstype-config setup` 与主题写入共用）。
pub const DEFAULT_CLASSICUI_CONF: &str = "\
Vertical Candidate List=False
PerScreenDPI=False
Font=\"Noto Sans CJK SC 11\"
MenuFont=\"Noto Sans CJK SC 11\"
TrayFont=\"Noto Sans CJK SC 10\"
TrayLabelFont=\"Noto Sans CJK SC 10\"
NotificationFont=\"Noto Sans CJK SC 10\"
TooltipFont=\"Noto Sans CJK SC 10\"
UseDarkTheme=False
UseAccentColor=False
Theme=rstype
";

/// 已废弃的配置键：写回时保留但不再生效，设置窗口恢复默认时会清理。
pub const OBSOLETE_KEYS: &[&str] = &["PageSize", "CandidateLayout", "OfflineMode", "ToggleKey"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PunctuationStyle {
    Fullwidth,
    Halfwidth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftToggle {
    Both,
    Left,
    Right,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

/// 全部配置项（字段名与 INI 键一一对应）。
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub fuzzy: bool,
    pub fuzzy_groups: FuzzyOptions,
    pub typo_correction: bool,
    pub punctuation_style: PunctuationStyle,
    pub date_time: bool,
    pub calculator: bool,
    pub toolbar: bool,
    pub clipboard_history: bool,
    pub clipboard_retention_days: u32,
    /// 打字统计（默认关；只按天聚合计数，不含任何输入内容，见 `rstype_core::stats`）。
    pub stats_enabled: bool,
    pub stats_retention_days: u32,
    pub shift_toggle: ShiftToggle,
    pub emoji_suggest: bool,
    pub associate: bool,
    pub theme_mode: ThemeMode,
    pub show_status_bar: bool,
    pub check_update: bool,
    /// 可选：覆盖更新清单地址（内部/镜像调试用；默认走内置 GitHub Releases 更新源，普通用户无需配置）。
    pub update_url: String,
    /// 写回时原样保留的未知行（含未知分组与键）。
    extra: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            fuzzy: true,
            fuzzy_groups: FuzzyOptions::default(),
            typo_correction: true,
            punctuation_style: PunctuationStyle::Fullwidth,
            date_time: true,
            calculator: true,
            toolbar: true,
            clipboard_history: true,
            clipboard_retention_days: 7,
            stats_enabled: false,
            stats_retention_days: 90,
            shift_toggle: ShiftToggle::Both,
            emoji_suggest: true,
            associate: true,
            theme_mode: ThemeMode::System,
            show_status_bar: true,
            check_update: true,
            update_url: String::new(),
            extra: String::new(),
        }
    }
}

fn parse_bool(s: &str, default: bool) -> bool {
    match s {
        "True" => true,
        "False" => false,
        _ => default,
    }
}

impl Config {
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Config::default();
        let d = Config::default();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                cfg.extra.push_str(line);
                cfg.extra.push('\n');
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                cfg.extra.push_str(line);
                cfg.extra.push('\n');
                continue;
            };
            let key = k.trim();
            let val = unquote(v.trim());
            if !cfg.apply(key, &val, &d) {
                cfg.extra.push_str(key);
                cfg.extra.push('=');
                cfg.extra.push_str(v.trim());
                cfg.extra.push('\n');
            }
        }
        cfg
    }

    /// 应用一个键；返回 false 表示未知键（保留原样）。
    fn apply(&mut self, key: &str, val: &str, d: &Config) -> bool {
        macro_rules! b {
            ($field:ident) => {{
                self.$field = parse_bool(val, d.$field);
                return true;
            }};
        }
        match key {
            "Fuzzy" => b!(fuzzy),
            "FuzzyZh" => {
                self.fuzzy_groups.zh_z = parse_bool(val, d.fuzzy_groups.zh_z);
            }
            "FuzzyCh" => {
                self.fuzzy_groups.ch_c = parse_bool(val, d.fuzzy_groups.ch_c);
            }
            "FuzzySh" => {
                self.fuzzy_groups.sh_s = parse_bool(val, d.fuzzy_groups.sh_s);
            }
            "FuzzyNL" => {
                self.fuzzy_groups.n_l = parse_bool(val, d.fuzzy_groups.n_l);
            }
            "FuzzyFH" => {
                self.fuzzy_groups.f_h = parse_bool(val, d.fuzzy_groups.f_h);
            }
            "FuzzyRL" => {
                self.fuzzy_groups.r_l = parse_bool(val, d.fuzzy_groups.r_l);
            }
            "FuzzyAn" => {
                self.fuzzy_groups.an_ang = parse_bool(val, d.fuzzy_groups.an_ang);
            }
            "FuzzyEn" => {
                self.fuzzy_groups.en_eng = parse_bool(val, d.fuzzy_groups.en_eng);
            }
            "FuzzyIn" => {
                self.fuzzy_groups.in_ing = parse_bool(val, d.fuzzy_groups.in_ing);
            }
            "FuzzyIan" => {
                self.fuzzy_groups.ian_iang = parse_bool(val, d.fuzzy_groups.ian_iang);
            }
            "FuzzyUan" => {
                self.fuzzy_groups.uan_uang = parse_bool(val, d.fuzzy_groups.uan_uang);
            }
            "FuzzyUn" => {
                self.fuzzy_groups.un_ong = parse_bool(val, d.fuzzy_groups.un_ong);
            }
            "FuzzyAnAi" => {
                self.fuzzy_groups.an_ai = parse_bool(val, d.fuzzy_groups.an_ai);
            }
            "FuzzyHuangWang" => {
                self.fuzzy_groups.huang_wang = parse_bool(val, d.fuzzy_groups.huang_wang);
            }
            "FuzzyUnIong" => {
                self.fuzzy_groups.un_iong = parse_bool(val, d.fuzzy_groups.un_iong);
            }
            "FuzzyEngOng" => {
                self.fuzzy_groups.eng_ong = parse_bool(val, d.fuzzy_groups.eng_ong);
            }
            "TypoCorrection" => b!(typo_correction),
            "PunctuationStyle" => {
                self.punctuation_style = match val {
                    "Fullwidth" => PunctuationStyle::Fullwidth,
                    "Halfwidth" => PunctuationStyle::Halfwidth,
                    _ => d.punctuation_style,
                };
            }
            "DateTime" => b!(date_time),
            "Calculator" => b!(calculator),
            "Toolbar" => b!(toolbar),
            "ClipboardHistory" => b!(clipboard_history),
            "ClipboardRetentionDays" => {
                self.clipboard_retention_days = val
                    .parse::<u32>()
                    .map(|v| v.clamp(1, 90))
                    .unwrap_or(d.clipboard_retention_days);
            }
            "StatsEnabled" => b!(stats_enabled),
            "StatsRetentionDays" => {
                self.stats_retention_days = val
                    .parse::<u32>()
                    .map(|v| v.clamp(1, 365))
                    .unwrap_or(d.stats_retention_days);
            }
            "ShiftToggle" => {
                self.shift_toggle = match val {
                    "Both" => ShiftToggle::Both,
                    "Left" => ShiftToggle::Left,
                    "Right" => ShiftToggle::Right,
                    "Off" => ShiftToggle::Off,
                    _ => d.shift_toggle,
                };
            }
            "EmojiSuggest" => b!(emoji_suggest),
            "Associate" => b!(associate),
            "ThemeMode" => {
                self.theme_mode = match val {
                    "System" => ThemeMode::System,
                    "Light" => ThemeMode::Light,
                    "Dark" => ThemeMode::Dark,
                    _ => d.theme_mode,
                };
            }
            "ShowStatusBar" => b!(show_status_bar),
            "CheckUpdate" => b!(check_update),
            "UpdateUrl" => self.update_url = val.trim().to_string(),
            _ => return false,
        }
        true
    }

    /// 序列化为 INI 文本。
    pub fn to_ini(&self) -> String {
        let mut s = String::new();
        let b = |v: bool| if v { "True" } else { "False" };
        s.push_str("# RsType 配置文件（由 RsType 设置窗口或手动编辑）\n");
        s.push_str("# 开关只认 True / False；改完保存后立即生效。\n\n");
        s.push_str(&format!("Fuzzy={}\n", b(self.fuzzy)));
        s.push_str(&format!("FuzzyZh={}\n", b(self.fuzzy_groups.zh_z)));
        s.push_str(&format!("FuzzyCh={}\n", b(self.fuzzy_groups.ch_c)));
        s.push_str(&format!("FuzzySh={}\n", b(self.fuzzy_groups.sh_s)));
        s.push_str(&format!("FuzzyNL={}\n", b(self.fuzzy_groups.n_l)));
        s.push_str(&format!("FuzzyFH={}\n", b(self.fuzzy_groups.f_h)));
        s.push_str(&format!("FuzzyRL={}\n", b(self.fuzzy_groups.r_l)));
        s.push_str(&format!("FuzzyAn={}\n", b(self.fuzzy_groups.an_ang)));
        s.push_str(&format!("FuzzyEn={}\n", b(self.fuzzy_groups.en_eng)));
        s.push_str(&format!("FuzzyIn={}\n", b(self.fuzzy_groups.in_ing)));
        s.push_str(&format!("FuzzyIan={}\n", b(self.fuzzy_groups.ian_iang)));
        s.push_str(&format!("FuzzyUan={}\n", b(self.fuzzy_groups.uan_uang)));
        s.push_str(&format!("FuzzyUn={}\n", b(self.fuzzy_groups.un_ong)));
        s.push_str(&format!("FuzzyAnAi={}\n", b(self.fuzzy_groups.an_ai)));
        s.push_str(&format!("FuzzyHuangWang={}\n", b(self.fuzzy_groups.huang_wang)));
        s.push_str(&format!("FuzzyUnIong={}\n", b(self.fuzzy_groups.un_iong)));
        s.push_str(&format!("FuzzyEngOng={}\n", b(self.fuzzy_groups.eng_ong)));
        s.push_str(&format!("TypoCorrection={}\n", b(self.typo_correction)));
        s.push_str(&format!(
            "PunctuationStyle={}\n",
            match self.punctuation_style {
                PunctuationStyle::Fullwidth => "Fullwidth",
                PunctuationStyle::Halfwidth => "Halfwidth",
            }
        ));
        s.push_str(&format!("DateTime={}\n", b(self.date_time)));
        s.push_str(&format!("Calculator={}\n", b(self.calculator)));
        s.push_str(&format!("Toolbar={}\n", b(self.toolbar)));
        s.push_str(&format!("ClipboardHistory={}\n", b(self.clipboard_history)));
        s.push_str(&format!("ClipboardRetentionDays={}\n", self.clipboard_retention_days));
        s.push_str(&format!("StatsEnabled={}\n", b(self.stats_enabled)));
        s.push_str(&format!("StatsRetentionDays={}\n", self.stats_retention_days));
        s.push_str(&format!(
            "ShiftToggle={}\n",
            match self.shift_toggle {
                ShiftToggle::Both => "Both",
                ShiftToggle::Left => "Left",
                ShiftToggle::Right => "Right",
                ShiftToggle::Off => "Off",
            }
        ));
        s.push_str(&format!("EmojiSuggest={}\n", b(self.emoji_suggest)));
        s.push_str(&format!("Associate={}\n", b(self.associate)));
        s.push_str(&format!(
            "ThemeMode={}\n",
            match self.theme_mode {
                ThemeMode::System => "System",
                ThemeMode::Light => "Light",
                ThemeMode::Dark => "Dark",
            }
        ));
        s.push_str(&format!("ShowStatusBar={}\n", b(self.show_status_bar)));
        s.push_str(&format!("CheckUpdate={}\n", b(self.check_update)));
        s.push_str(&format!("UpdateUrl={}\n", self.update_url));
        if !self.extra.is_empty() {
            s.push('\n');
            s.push_str(&self.extra);
        }
        s
    }

    /// 原子写入文件。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("conf.tmp");
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)?;
            f.write_all(self.to_ini().as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// 转换为引擎运行时选项。
    pub fn to_options(&self) -> Options {
        Options {
            fuzzy_enabled: self.fuzzy,
            fuzzy: self.fuzzy_groups,
            typo_correction: self.typo_correction,
            date_time: self.date_time,
            calculator: self.calculator,
            toolbar: self.toolbar,
            associate: self.associate,
            emoji_suggest: self.emoji_suggest,
            clipboard_history: self.clipboard_history,
            ..Options::default()
        }
    }
}

fn unquote(s: &str) -> String {
    let Some(inner) = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) else {
        return s.to_string();
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_roundtrip() {
        let d = Config::default();
        assert!(d.check_update, "默认开启自动检查更新");
        assert!(d.fuzzy, "模糊音默认开启");
        assert!(d.associate, "联想默认开启");
        assert!(d.clipboard_history, "剪贴板历史默认开启");
        assert_eq!(d.clipboard_retention_days, 7);
        assert!(!d.stats_enabled, "打字统计默认关闭");
        assert_eq!(d.stats_retention_days, 90);
        let ini = d.to_ini();
        let parsed = Config::parse(&ini);
        assert_eq!(parsed, d);

        // 非法布尔值回退到默认（默认模糊音开启）
        let c = Config::parse("Fuzzy=yes\nCandidateLayout=Vertical\nCandidateFontSize=1\n");
        assert!(c.fuzzy);
        // 已移除的预留/旧配置键作为未知键原样保留，不再写入默认配置
        let ini = c.to_ini();
        assert!(ini.contains("CandidateLayout=Vertical"));
        assert!(ini.contains("CandidateFontSize=1"));
        let d_ini = Config::default().to_ini();
        assert!(!d_ini.contains("CandidateLayout="));
        assert!(!d_ini.contains("CandidateFontSize="));
        assert!(!d_ini.contains("AccentColor="));
    }

    #[test]
    fn unknown_keys_preserved() {
        let text = "[Hotkey]\nTriggerKey=Control+space\nCustomThing=hello\n";
        let c = Config::parse(text);
        let out = c.to_ini();
        assert!(out.contains("CustomThing=hello"));
        assert!(out.contains("[Hotkey]"));
        assert!(out.contains("TriggerKey=Control+space"));
        // 再解析一次结果稳定（幂等）
        assert_eq!(Config::parse(&out).to_ini(), out);
    }

    #[test]
    fn to_options_maps_fuzzy() {
        let c = Config::parse("Fuzzy=True\nFuzzyZh=False\n");
        let o = c.to_options();
        assert!(o.fuzzy_enabled);
        assert!(!o.fuzzy.zh_z);
    }

    #[test]
    fn legacy_config_migrates_readonly_and_preserves_all_keys() {
        // 独立临时 XDG 目录，不触碰真实用户配置
        let tmp = std::env::temp_dir().join(format!("rstype-config-migrate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let legacy = tmp.join("fcitx5/conf/rstype.conf");
        let new_path = tmp.join("rstype/rstype.conf");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        let legacy_text = "# 旧注释\nThemeMode=Dark\nCustomKey=保留\nCandidateLayout=Vertical\n";
        fs::write(&legacy, legacy_text).unwrap();
        // 注意：paths 读 XDG_CONFIG_HOME 环境变量；本用例仅验证迁移底层行为，
        // 通过 XDG_CONFIG_HOME 指向临时目录后调用。
        let old_xdg = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", &tmp);
        let status = migrate_legacy_config_if_needed().unwrap();
        assert_eq!(status, MigrationStatus::Migrated);
        assert_eq!(fs::read_to_string(&new_path).unwrap(), legacy_text);
        // 旧文件保留且未被修改
        assert_eq!(fs::read_to_string(&legacy).unwrap(), legacy_text);
        // 再次调用幂等
        assert_eq!(migrate_legacy_config_if_needed().unwrap(), MigrationStatus::AlreadyExists);
        let cfg = load_effective_config();
        assert_eq!(cfg.theme_mode, ThemeMode::Dark);
        // 新文件已存在时不覆盖，即使旧文件变化
        fs::write(&legacy, "ThemeMode=Light\n").unwrap();
        assert_eq!(migrate_legacy_config_if_needed().unwrap(), MigrationStatus::AlreadyExists);
        assert_eq!(fs::read_to_string(&new_path).unwrap(), legacy_text);
        match old_xdg {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
        let _ = fs::remove_dir_all(&tmp);
    }
}
