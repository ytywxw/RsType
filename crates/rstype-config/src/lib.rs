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
use rstype_core::{FuzzyOptions, Options, SyllableSeparator};

pub mod doctor;
pub mod env_switch;
pub mod keys;
pub mod ime;
pub mod system_info;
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

/// 互译目标语言：自动判断方向（中文→英文、非中文→简体中文）/ 始终英文 / 始终简体中文。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranslateTarget {
    Auto,
    English,
    Chinese,
}

/// 翻译后端：默认 BYOK（OpenAI 兼容接口，联网）；可选本地翻译器（本机离线，外部本地翻译器协议）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranslateBackend {
    Byok,
    Local,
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
    /// R-18 自动空格（默认关）：汉字↔字母 / 汉字↔数字分别开关。
    pub auto_space_cjk_alpha: bool,
    pub auto_space_cjk_digit: bool,
    /// R-20 分号/引号选词（默认关）。
    pub semicolon_select: bool,
    /// R-22 预编辑按音节显示分隔符（默认开）；关闭显示原始输入。
    pub pre_segment: bool,
    /// R-22 音节分隔符样式（默认 Apostrophe `'`，可选 Space 空格）。
    pub syllable_separator: SyllableSeparator,
    /// R-21 方向键在未完成拼音内移动插入光标（默认关）。
    pub cursor_move_mode: bool,
    /// R-12 繁体输出（简→繁转换，默认关；映射表缺失/损坏时回退简体）。
    pub traditional_output: bool,
    /// R-80 / N-06 开发者模式（默认关）：开启后仅把上屏事件以明文 JSONL 写入本机
    /// `~/.local/share/rstype/devlog.jsonl`（0600），用于排序专项错误归因与生成评测用例；
    /// 不记录未上屏按键与剪贴板内容，密码框不记录；关闭时不建文件、零开销。
    pub developer_mode: bool,
    /// v0.4 内置智能助手（默认全关）：语音转文字 / 翻译 / AI 润色。
    /// 开关与同意记录分开保存：开启前需用户确认（同意记为 True），关闭不丢同意。
    pub assist_voice_enabled: bool,
    pub assist_translate_enabled: bool,
    pub assist_polish_enabled: bool,
    pub assist_voice_consent: bool,
    pub assist_translate_consent: bool,
    pub assist_polish_consent: bool,
    /// 互译目标语言（默认 Auto：中文→英文、非中文→简体中文）与可选正式语气（默认关）。
    pub assist_translate_target: TranslateTarget,
    pub assist_translate_formal: bool,
    /// 互译快捷键：默认 `Shift`（单按 Shift 在 中→英→译→中 循环）；`off` 关闭单按 Shift 进入互译；
    /// 或自定义 F1–F24 / 修饰键等（见 `keys::normalize_translate_key`）。
    pub assist_translate_key: String,
    /// 翻译后端：默认 `Byok`（向配置的 BYOK 接口发送）；`Local` 使用本机本地翻译器（不联网）。
    pub assist_translate_backend: TranslateBackend,
    /// R-83 u 模式（笔画 / 部件拆字，默认开；数据缺失/损坏时启用禁用且全拼正常）。
    pub umode_enabled: bool,
    /// WP-08 五笔等码表方案：四码唯一自动上屏（默认开）。
    pub wubi_auto_commit: bool,
    /// WP-08 五笔等码表方案：候选后显示余码（默认开）。
    pub wubi_show_remaining: bool,
    /// R-32 输入方案：`full`（默认全拼）、内置双拼方案 id
    ///（natural / flypy / mspy / sogou / abc / ziguang / jiajia）或码表型
    /// `wubi86`（五笔 86）/ `wubi98`（五笔 98）；数据缺失/损坏时回退 full。
    pub scheme: String,
    /// 可选：覆盖更新清单地址（内部/镜像调试用；默认走内置地址，普通用户无需配置）。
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
            auto_space_cjk_alpha: false,
            auto_space_cjk_digit: false,
            semicolon_select: false,
            pre_segment: true,
            syllable_separator: SyllableSeparator::Apostrophe,
            cursor_move_mode: false,
            traditional_output: false,
            developer_mode: false,
            assist_voice_enabled: false,
            assist_translate_enabled: false,
            assist_polish_enabled: false,
            assist_voice_consent: false,
            assist_translate_consent: false,
            assist_polish_consent: false,
            assist_translate_target: TranslateTarget::Auto,
            assist_translate_formal: false,
            assist_translate_key: "Shift".to_string(),
            assist_translate_backend: TranslateBackend::Byok,
            umode_enabled: true,
            wubi_auto_commit: true,
            wubi_show_remaining: true,
            scheme: "full".to_string(),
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
            "AutoSpaceCJKAlpha" => b!(auto_space_cjk_alpha),
            "AutoSpaceCJKDigit" => b!(auto_space_cjk_digit),
            "SemicolonSelect" => b!(semicolon_select),
            "PreSegment" => b!(pre_segment),
            "SyllableSeparator" => {
                self.syllable_separator = match val {
                    "Apostrophe" => SyllableSeparator::Apostrophe,
                    "Space" => SyllableSeparator::Space,
                    _ => d.syllable_separator,
                };
            }
            "CursorMoveMode" => b!(cursor_move_mode),
            "TraditionalOutput" => b!(traditional_output),
            "DeveloperMode" => b!(developer_mode),
            "AssistVoiceEnabled" => b!(assist_voice_enabled),
            "AssistTranslateEnabled" => b!(assist_translate_enabled),
            "AssistPolishEnabled" => b!(assist_polish_enabled),
            "AssistVoiceConsent" => b!(assist_voice_consent),
            "AssistTranslateConsent" => b!(assist_translate_consent),
            "AssistPolishConsent" => b!(assist_polish_consent),
            "AssistTranslateTarget" => {
                self.assist_translate_target = match val.trim().to_ascii_lowercase().as_str() {
                    "auto" => TranslateTarget::Auto,
                    "english" | "en" => TranslateTarget::English,
                    "chinese" | "zh" | "zh-cn" | "simplifiedchinese" => TranslateTarget::Chinese,
                    _ => d.assist_translate_target,
                };
            }
            "AssistTranslateFormal" => b!(assist_translate_formal),
            "AssistTranslateKey" => {
                if let Ok(k) = keys::normalize_translate_key(val) {
                    self.assist_translate_key = k;
                }
            }
            "AssistTranslateBackend" => {
                self.assist_translate_backend = match val.trim().to_ascii_lowercase().as_str() {
                    "byok" | "openai" | "api" => TranslateBackend::Byok,
                    "local" | "offline" | "offline-local" => TranslateBackend::Local,
                    _ => d.assist_translate_backend,
                };
            }
            "UmodeEnabled" => b!(umode_enabled),
            "WubiAutoCommit" => b!(wubi_auto_commit),
            "WubiShowRemaining" => b!(wubi_show_remaining),
            "Scheme" => {
                let v = val.trim().to_ascii_lowercase();
                self.scheme = if rstype_core::scheme::is_known_scheme_id(&v) {
                    v
                } else {
                    d.scheme.clone()
                };
            }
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
        s.push_str(&format!("AutoSpaceCJKAlpha={}\n", b(self.auto_space_cjk_alpha)));
        s.push_str(&format!("AutoSpaceCJKDigit={}\n", b(self.auto_space_cjk_digit)));
        s.push_str(&format!("SemicolonSelect={}\n", b(self.semicolon_select)));
        s.push_str(&format!("PreSegment={}\n", b(self.pre_segment)));
        s.push_str(&format!(
            "SyllableSeparator={}\n",
            match self.syllable_separator {
                SyllableSeparator::Apostrophe => "Apostrophe",
                SyllableSeparator::Space => "Space",
            }
        ));
        s.push_str(&format!("CursorMoveMode={}\n", b(self.cursor_move_mode)));
        s.push_str(&format!("TraditionalOutput={}\n", b(self.traditional_output)));
        s.push_str(&format!("DeveloperMode={}\n", b(self.developer_mode)));
        s.push_str(&format!(
            "AssistVoiceEnabled={}\nAssistTranslateEnabled={}\nAssistPolishEnabled={}\n",
            b(self.assist_voice_enabled),
            b(self.assist_translate_enabled),
            b(self.assist_polish_enabled)
        ));
        s.push_str(&format!(
            "AssistVoiceConsent={}\nAssistTranslateConsent={}\nAssistPolishConsent={}\n",
            b(self.assist_voice_consent),
            b(self.assist_translate_consent),
            b(self.assist_polish_consent)
        ));
        s.push_str(&format!(
            "AssistTranslateTarget={}\nAssistTranslateFormal={}\nAssistTranslateKey={}\nAssistTranslateBackend={}\n",
            match self.assist_translate_target {
                TranslateTarget::Auto => "Auto",
                TranslateTarget::English => "English",
                TranslateTarget::Chinese => "Chinese",
            },
            b(self.assist_translate_formal),
            self.assist_translate_key,
            match self.assist_translate_backend {
                TranslateBackend::Byok => "Byok",
                TranslateBackend::Local => "Local",
            }
        ));
        s.push_str(&format!("UmodeEnabled={}\n", b(self.umode_enabled)));
        s.push_str(&format!("WubiAutoCommit={}\n", b(self.wubi_auto_commit)));
        s.push_str(&format!("WubiShowRemaining={}\n", b(self.wubi_show_remaining)));
        s.push_str(&format!("Scheme={}\n", self.scheme));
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
            auto_space_cjk_alpha: self.auto_space_cjk_alpha,
            auto_space_cjk_digit: self.auto_space_cjk_digit,
            semicolon_select: self.semicolon_select,
            pre_segment: self.pre_segment,
            syllable_separator: self.syllable_separator,
            cursor_move_mode: self.cursor_move_mode,
            traditional_output: self.traditional_output,
            umode_enabled: self.umode_enabled,
            wubi_auto_commit: self.wubi_auto_commit,
            wubi_show_remaining: self.wubi_show_remaining,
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
    fn auto_space_and_select_keys_default_off_and_roundtrip() {
        let d = Config::default();
        assert!(!d.auto_space_cjk_alpha);
        assert!(!d.auto_space_cjk_digit);
        assert!(!d.semicolon_select);
        let o = d.to_options();
        assert!(!o.auto_space_cjk_alpha);
        assert!(!o.auto_space_cjk_digit);
        assert!(!o.semicolon_select);
        // 两个自动空格开关彼此独立、默认关；非法布尔回退默认（False）
        let c = Config::parse(
            "AutoSpaceCJKAlpha=True\nAutoSpaceCJKDigit=bad\nSemicolonSelect=True\n",
        );
        assert!(c.auto_space_cjk_alpha);
        assert!(!c.auto_space_cjk_digit);
        assert!(c.semicolon_select);
        let o = c.to_options();
        assert!(o.auto_space_cjk_alpha);
        assert!(!o.auto_space_cjk_digit);
        assert!(o.semicolon_select);
        let back = Config::parse(&c.to_ini());
        assert_eq!(back, c);
    }

    #[test]
    fn preedit_cursor_options_defaults_and_roundtrip() {
        use rstype_core::SyllableSeparator;
        let d = Config::default();
        assert!(d.pre_segment, "分音节默认开启");
        assert_eq!(d.syllable_separator, SyllableSeparator::Apostrophe);
        assert!(!d.cursor_move_mode, "方向键编辑模式默认关闭");
        let o = d.to_options();
        assert!(o.pre_segment);
        assert_eq!(o.syllable_separator, SyllableSeparator::Apostrophe);
        assert!(!o.cursor_move_mode);

        let c = Config::parse(
            "PreSegment=False\nSyllableSeparator=Space\nCursorMoveMode=True\n",
        );
        assert!(!c.pre_segment);
        assert_eq!(c.syllable_separator, SyllableSeparator::Space);
        assert!(c.cursor_move_mode);
        let o = c.to_options();
        assert!(!o.pre_segment);
        assert_eq!(o.syllable_separator, SyllableSeparator::Space);
        assert!(o.cursor_move_mode);
        assert_eq!(Config::parse(&c.to_ini()), c);

        // 非法值回退默认
        let bad = Config::parse("SyllableSeparator=Comma\nPreSegment=yes\n");
        assert_eq!(bad.syllable_separator, SyllableSeparator::Apostrophe);
        assert!(bad.pre_segment);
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

    #[test]
    fn traditional_option_default_and_roundtrip() {
        let d = Config::default();
        assert!(!d.traditional_output, "繁体输出默认关闭");
        assert!(!d.to_options().traditional_output);
        let ini = d.to_ini();
        assert!(ini.contains("TraditionalOutput=False\n"));
        let c = Config::parse("TraditionalOutput=True\n");
        assert!(c.traditional_output);
        assert!(c.to_options().traditional_output);
        assert_eq!(Config::parse(&c.to_ini()), c);
        // 非法值回退默认（关闭）
        let bad = Config::parse("TraditionalOutput=1\n");
        assert!(!bad.traditional_output);
    }

    #[test]
    fn umode_option_default_and_roundtrip() {
        let d = Config::default();
        assert!(d.umode_enabled, "u 模式默认开启");
        assert!(d.to_options().umode_enabled);
        let ini = d.to_ini();
        assert!(ini.contains("UmodeEnabled=True\n"));
        let c = Config::parse("UmodeEnabled=False\n");
        assert!(!c.umode_enabled);
        assert!(!c.to_options().umode_enabled);
        assert_eq!(Config::parse(&c.to_ini()), c);
        // 非法值回退默认（开启）
        let bad = Config::parse("UmodeEnabled=0\n");
        assert!(bad.umode_enabled);
    }

    #[test]
    fn scheme_option_default_and_roundtrip() {
        let d = Config::default();
        assert_eq!(d.scheme, "full", "默认全拼");
        assert!(d.to_ini().contains("Scheme=full\n"));
        for id in ["natural", "flypy", "mspy", "sogou", "abc", "ziguang", "jiajia", "wubi86", "wubi98"] {
            let c = Config::parse(&format!("Scheme={id}\n"));
            assert_eq!(c.scheme, id);
            assert_eq!(Config::parse(&c.to_ini()), c);
        }
        // 大小写归一 + 非法/未知值回退默认（full）
        assert_eq!(Config::parse("Scheme=NATURAL\n").scheme, "natural");
        assert_eq!(Config::parse("Scheme=WUBI86\n").scheme, "wubi86");
        assert_eq!(Config::parse("Scheme=wubi98\n").scheme, "wubi98");
        assert_eq!(Config::parse("Scheme=WUBI98\n").scheme, "wubi98");
        assert_eq!(Config::parse("Scheme=unknown\n").scheme, "full");
        assert_eq!(Config::parse("Scheme=\n").scheme, "full");
    }

    #[test]
    fn wubi_rule_options_default_on_and_roundtrip() {
        let d = Config::default();
        assert!(d.wubi_auto_commit, "四码唯一自动上屏默认开");
        assert!(d.wubi_show_remaining, "余码提示默认开");
        let o = d.to_options();
        assert!(o.wubi_auto_commit);
        assert!(o.wubi_show_remaining);
        let ini = d.to_ini();
        assert!(ini.contains("WubiAutoCommit=True\n"));
        assert!(ini.contains("WubiShowRemaining=True\n"));
        // 关闭开关 / 非法值回退默认
        let c = Config::parse("WubiAutoCommit=False\nWubiShowRemaining=False\n");
        assert!(!c.wubi_auto_commit);
        assert!(!c.wubi_show_remaining);
        let o = c.to_options();
        assert!(!o.wubi_auto_commit);
        assert!(!o.wubi_show_remaining);
        assert_eq!(Config::parse(&c.to_ini()), c);
        let bad = Config::parse("WubiAutoCommit=off\nWubiShowRemaining=yes\n");
        assert!(bad.wubi_auto_commit);
        assert!(bad.wubi_show_remaining);
    }

    #[test]
    fn stats_options_defaults_clamp_and_roundtrip() {
        let d = Config::default();
        assert!(!d.stats_enabled, "打字统计默认关闭");
        assert_eq!(d.stats_retention_days, 90);
        let ini = d.to_ini();
        assert!(ini.contains("StatsEnabled=False\n"));
        assert!(ini.contains("StatsRetentionDays=90\n"));
        let c = Config::parse("StatsEnabled=True\nStatsRetentionDays=30\n");
        assert!(c.stats_enabled);
        assert_eq!(c.stats_retention_days, 30);
        assert_eq!(Config::parse(&c.to_ini()), c);
        // 保留期夹取到 1..=365；非法值回退默认 90
        assert_eq!(Config::parse("StatsRetentionDays=0\n").stats_retention_days, 1);
        assert_eq!(Config::parse("StatsRetentionDays=9999\n").stats_retention_days, 365);
        assert_eq!(Config::parse("StatsRetentionDays=abc\n").stats_retention_days, 90);
        assert!(Config::parse("StatsEnabled=yes\n").stats_enabled == false);
    }

    #[test]
    fn developer_mode_defaults_off_roundtrips() {
        let d = Config::default();
        assert!(!d.developer_mode, "开发者模式默认关闭");
        assert!(d.to_ini().contains("DeveloperMode=False\n"));
        let c = Config::parse("DeveloperMode=True\n");
        assert!(c.developer_mode);
        assert_eq!(Config::parse(&c.to_ini()), c);
        // 非法值回退默认关；未知旧配置不含该键时仍为关
        assert!(!Config::parse("DeveloperMode=yes\n").developer_mode);
        assert!(!Config::parse("Scheme=full\n").developer_mode);
    }


    #[test]
    fn assist_modules_default_off_and_keep_consent() {
        let d = Config::default();
        assert!(!d.assist_voice_enabled && !d.assist_translate_enabled && !d.assist_polish_enabled);
        assert!(
            !d.assist_voice_consent && !d.assist_translate_consent && !d.assist_polish_consent
        );
        let ini = d.to_ini();
        for k in [
            "AssistVoiceEnabled=False",
            "AssistTranslateEnabled=False",
            "AssistPolishEnabled=False",
            "AssistVoiceConsent=False",
            "AssistTranslateConsent=False",
            "AssistPolishConsent=False",
            "AssistTranslateTarget=Auto",
            "AssistTranslateFormal=False",
            "AssistTranslateKey=Shift",
            "AssistTranslateBackend=Byok",
        ] {
            assert!(ini.contains(k), "缺少 {k}");
        }
        let c = Config::parse(
            "AssistTranslateEnabled=True\nAssistTranslateConsent=True\nAssistPolishEnabled=True\n",
        );
        assert!(c.assist_translate_enabled && c.assist_translate_consent);
        assert!(c.assist_polish_enabled && !c.assist_polish_consent);
        assert!(!c.assist_voice_enabled && !c.assist_voice_consent);
        let off = Config::parse("AssistTranslateEnabled=False\nAssistTranslateConsent=True\n");
        assert!(!off.assist_translate_enabled && off.assist_translate_consent);
        let bad = Config::parse("AssistVoiceEnabled=yes\nAssistVoiceConsent=1\n");
        assert!(!bad.assist_voice_enabled && !bad.assist_voice_consent);
        // 翻译目标语言与正式语气：默认 Auto/False，解析别名与回退
        assert_eq!(d.assist_translate_target, TranslateTarget::Auto);
        assert!(!d.assist_translate_formal);
        assert_eq!(
            Config::parse("AssistTranslateTarget=English\nAssistTranslateFormal=True\n").assist_translate_target,
            TranslateTarget::English
        );
        let zh = Config::parse("AssistTranslateTarget=zh\nAssistTranslateFormal=True\n");
        assert_eq!(zh.assist_translate_target, TranslateTarget::Chinese);
        assert!(zh.assist_translate_formal);
        assert_eq!(
            Config::parse("AssistTranslateTarget=Japanese\n").assist_translate_target,
            TranslateTarget::Auto
        );
        assert!(!Config::parse("AssistTranslateFormal=yes\n").assist_translate_formal);
        let mut rt = Config::default();
        rt.assist_translate_target = TranslateTarget::Chinese;
        rt.assist_translate_formal = true;
        rt.assist_translate_key = "F9".to_string();
        assert_eq!(Config::parse(&rt.to_ini()), rt);
        // 互译快捷键：默认 Shift；可设 off 或 F1–F24/修饰键；非法值与保留键回退默认
        assert_eq!(d.assist_translate_key, "Shift");
        assert_eq!(Config::parse("AssistTranslateKey=off\n").assist_translate_key, "off");
        assert_eq!(Config::parse("AssistTranslateKey=ctrl_r\n").assist_translate_key, "Control_R");
        assert_eq!(Config::parse("AssistTranslateKey=0xffc6\n").assist_translate_key, "F9");
        for bad in ["", "Shift_L", "Escape", "a", "F25", "0x0", "bogus"] {
            let parsed = Config::parse(&format!("AssistTranslateKey={bad}\n"));
            assert_eq!(parsed.assist_translate_key, "Shift", "非法值应回退默认: {bad}");
        }
        // 翻译后端：默认 Byok；支持 Local 与别名；未知值回退 Byok
        assert_eq!(d.assist_translate_backend, TranslateBackend::Byok);
        assert_eq!(
            Config::parse("AssistTranslateBackend=local\n").assist_translate_backend,
            TranslateBackend::Local
        );
        assert_eq!(
            Config::parse("AssistTranslateBackend=offline\n").assist_translate_backend,
            TranslateBackend::Local
        );
        assert_eq!(
            Config::parse("AssistTranslateBackend=openai\n").assist_translate_backend,
            TranslateBackend::Byok
        );
        assert_eq!(
            Config::parse("AssistTranslateBackend=cloud-nope\n").assist_translate_backend,
            TranslateBackend::Byok
        );
        let mut rt_local = Config::default();
        rt_local.assist_translate_backend = TranslateBackend::Local;
        assert_eq!(Config::parse(&rt_local.to_ini()), rt_local);
    }

}
