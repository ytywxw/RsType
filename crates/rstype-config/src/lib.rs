//! rsType 配置：`~/.config/fcitx5/conf/rstype.conf` 的 INI 读写。
//!
//! 设计目标（与文档 §6.8 一致）：
//! - 开关只认 `True` / `False`；枚举值区分大小写；未知值回退默认值；
//! - 数字越界夹取；
//! - 未知键 / 未知分组在写回时原样保留；
//! - 注释只支持整行 `#`；
//! - 不使用任何第三方依赖。

use std::fs;
use std::io;
use std::path::Path;

use rstype_core::{CandidateLayout, FuzzyOptions, Options};

pub mod doctor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrowKeys {
    Candidates,
    Caret,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PunctuationStyle {
    Fullwidth,
    Halfwidth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectKeys {
    Off,
    Semicolon,
    SemicolonQuote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputScheme {
    Quanpin,
    Shuangpin,
    Wubi86,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShuangpinScheme {
    Ziranma,
    Xiaohe,
    Microsoft,
    Sogou,
    Abc,
    Ziguang,
    PinyinJiajia,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccentColor {
    Green,
    Blue,
    Purple,
    Orange,
}

/// 全部配置项（字段名与 INI 键一一对应）。
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub candidate_layout: CandidateLayout,
    pub page_size: usize,
    pub arrow_keys: ArrowKeys,
    pub fuzzy: bool,
    pub fuzzy_groups: FuzzyOptions,
    pub typo_correction: bool,
    pub traditional: bool,
    pub punctuation_style: PunctuationStyle,
    pub auto_pair_punct: bool,
    pub date_time: bool,
    pub calculator: bool,
    pub toolbar: bool,
    pub clipboard_history: bool,
    pub clipboard_retention_days: u32,
    pub select_keys: SelectKeys,
    pub input_scheme: InputScheme,
    pub shuangpin_scheme: ShuangpinScheme,
    pub shift_toggle: ShiftToggle,
    pub toggle_key: String,
    pub emoji_suggest: bool,
    pub associate: bool,
    pub theme_mode: ThemeMode,
    pub accent_color: AccentColor,
    pub candidate_font_size: u8,
    pub show_status_bar: bool,
    pub offline_mode: bool,
    pub check_update: bool,
    pub typing_stats: bool,
    pub developer_mode: bool,
    /// 写回时原样保留的未知行（含未知分组与键）。
    extra: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            candidate_layout: CandidateLayout::Horizontal,
            page_size: 7,
            arrow_keys: ArrowKeys::Candidates,
            fuzzy: true,
            fuzzy_groups: FuzzyOptions::default(),
            typo_correction: true,
            traditional: false,
            punctuation_style: PunctuationStyle::Fullwidth,
            auto_pair_punct: false,
            date_time: true,
            calculator: true,
            toolbar: true,
            clipboard_history: true,
            clipboard_retention_days: 7,
            select_keys: SelectKeys::Off,
            input_scheme: InputScheme::Quanpin,
            shuangpin_scheme: ShuangpinScheme::Ziranma,
            shift_toggle: ShiftToggle::Both,
            toggle_key: String::new(),
            emoji_suggest: true,
            associate: true,
            theme_mode: ThemeMode::System,
            accent_color: AccentColor::Green,
            candidate_font_size: 16,
            show_status_bar: true,
            offline_mode: true,
            check_update: false,
            typing_stats: false,
            developer_mode: false,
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
            "CandidateLayout" => {
                self.candidate_layout = match val {
                    "Horizontal" => CandidateLayout::Horizontal,
                    "Vertical" => CandidateLayout::Vertical,
                    _ => d.candidate_layout,
                };
            }
            "PageSize" => {
                self.page_size = val.parse::<usize>().map(|v| v.clamp(3, 9)).unwrap_or(d.page_size);
            }
            "ArrowKeys" => {
                self.arrow_keys = match val {
                    "Candidates" => ArrowKeys::Candidates,
                    "Caret" => ArrowKeys::Caret,
                    _ => d.arrow_keys,
                };
            }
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
            "Traditional" => b!(traditional),
            "PunctuationStyle" => {
                self.punctuation_style = match val {
                    "Fullwidth" => PunctuationStyle::Fullwidth,
                    "Halfwidth" => PunctuationStyle::Halfwidth,
                    _ => d.punctuation_style,
                };
            }
            "AutoPairPunct" => b!(auto_pair_punct),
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
            "SelectKeys" => {
                self.select_keys = match val {
                    "Off" => SelectKeys::Off,
                    "Semicolon" => SelectKeys::Semicolon,
                    "SemicolonQuote" => SelectKeys::SemicolonQuote,
                    _ => d.select_keys,
                };
            }
            "InputScheme" => {
                self.input_scheme = match val {
                    "Quanpin" => InputScheme::Quanpin,
                    "Shuangpin" => InputScheme::Shuangpin,
                    "Wubi86" => InputScheme::Wubi86,
                    _ => d.input_scheme,
                };
            }
            "ShuangpinScheme" => {
                self.shuangpin_scheme = match val {
                    "Ziranma" => ShuangpinScheme::Ziranma,
                    "Xiaohe" => ShuangpinScheme::Xiaohe,
                    "Microsoft" => ShuangpinScheme::Microsoft,
                    "Sogou" => ShuangpinScheme::Sogou,
                    "ABC" => ShuangpinScheme::Abc,
                    "Ziguang" => ShuangpinScheme::Ziguang,
                    "PinyinJiajia" => ShuangpinScheme::PinyinJiajia,
                    _ => d.shuangpin_scheme,
                };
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
            "ToggleKey" => self.toggle_key = val.to_string(),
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
            "AccentColor" => {
                self.accent_color = match val {
                    "Green" => AccentColor::Green,
                    "Blue" => AccentColor::Blue,
                    "Purple" => AccentColor::Purple,
                    "Orange" => AccentColor::Orange,
                    _ => d.accent_color,
                };
            }
            "CandidateFontSize" => {
                self.candidate_font_size = val
                    .parse::<u8>()
                    .map(|v| v.clamp(10, 28))
                    .unwrap_or(d.candidate_font_size);
            }
            "ShowStatusBar" => b!(show_status_bar),
            "OfflineMode" => b!(offline_mode),
            "CheckUpdate" => b!(check_update),
            "TypingStats" => b!(typing_stats),
            "DeveloperMode" => b!(developer_mode),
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
        s.push_str(&format!(
            "CandidateLayout={}\n",
            match self.candidate_layout {
                CandidateLayout::Horizontal => "Horizontal",
                CandidateLayout::Vertical => "Vertical",
            }
        ));
        s.push_str(&format!("PageSize={}\n", self.page_size));
        s.push_str(&format!(
            "ArrowKeys={}\n",
            match self.arrow_keys {
                ArrowKeys::Candidates => "Candidates",
                ArrowKeys::Caret => "Caret",
            }
        ));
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
        s.push_str(&format!("Traditional={}\n", b(self.traditional)));
        s.push_str(&format!(
            "PunctuationStyle={}\n",
            match self.punctuation_style {
                PunctuationStyle::Fullwidth => "Fullwidth",
                PunctuationStyle::Halfwidth => "Halfwidth",
            }
        ));
        s.push_str(&format!("AutoPairPunct={}\n", b(self.auto_pair_punct)));
        s.push_str(&format!("DateTime={}\n", b(self.date_time)));
        s.push_str(&format!("Calculator={}\n", b(self.calculator)));
        s.push_str(&format!("Toolbar={}\n", b(self.toolbar)));
        s.push_str(&format!("ClipboardHistory={}\n", b(self.clipboard_history)));
        s.push_str(&format!("ClipboardRetentionDays={}\n", self.clipboard_retention_days));
        s.push_str(&format!(
            "SelectKeys={}\n",
            match self.select_keys {
                SelectKeys::Off => "Off",
                SelectKeys::Semicolon => "Semicolon",
                SelectKeys::SemicolonQuote => "SemicolonQuote",
            }
        ));
        s.push_str(&format!(
            "InputScheme={}\n",
            match self.input_scheme {
                InputScheme::Quanpin => "Quanpin",
                InputScheme::Shuangpin => "Shuangpin",
                InputScheme::Wubi86 => "Wubi86",
            }
        ));
        s.push_str(&format!(
            "ShuangpinScheme={}\n",
            match self.shuangpin_scheme {
                ShuangpinScheme::Ziranma => "Ziranma",
                ShuangpinScheme::Xiaohe => "Xiaohe",
                ShuangpinScheme::Microsoft => "Microsoft",
                ShuangpinScheme::Sogou => "Sogou",
                ShuangpinScheme::Abc => "ABC",
                ShuangpinScheme::Ziguang => "Ziguang",
                ShuangpinScheme::PinyinJiajia => "PinyinJiajia",
            }
        ));
        s.push_str(&format!(
            "ShiftToggle={}\n",
            match self.shift_toggle {
                ShiftToggle::Both => "Both",
                ShiftToggle::Left => "Left",
                ShiftToggle::Right => "Right",
                ShiftToggle::Off => "Off",
            }
        ));
        s.push_str(&format!("ToggleKey={}\n", self.toggle_key));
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
        s.push_str(&format!(
            "AccentColor={}\n",
            match self.accent_color {
                AccentColor::Green => "Green",
                AccentColor::Blue => "Blue",
                AccentColor::Purple => "Purple",
                AccentColor::Orange => "Orange",
            }
        ));
        s.push_str(&format!("CandidateFontSize={}\n", self.candidate_font_size));
        s.push_str(&format!("ShowStatusBar={}\n", b(self.show_status_bar)));
        s.push_str(&format!("OfflineMode={}\n", b(self.offline_mode)));
        s.push_str(&format!("CheckUpdate={}\n", b(self.check_update)));
        s.push_str(&format!("TypingStats={}\n", b(self.typing_stats)));
        s.push_str(&format!("DeveloperMode={}\n", b(self.developer_mode)));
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
            page_size: self.page_size.clamp(3, 9),
            candidate_layout: self.candidate_layout,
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
        assert_eq!(d.page_size, 7);
        assert!(d.offline_mode, "MVP 默认单机模式开启");
        assert!(d.fuzzy, "模糊音默认开启");
        assert!(d.associate, "联想默认开启");
        assert!(d.clipboard_history, "剪贴板历史默认开启");
        assert_eq!(d.clipboard_retention_days, 7);
        assert_eq!(d.candidate_layout, CandidateLayout::Horizontal);
        let ini = d.to_ini();
        let parsed = Config::parse(&ini);
        assert_eq!(parsed, d);

        // 越界/非法值回退
        let c = Config::parse("PageSize=99\nFuzzy=yes\nCandidateLayout=horizontal\nCandidateFontSize=1\n");
        assert_eq!(c.page_size, 9);
        // 非法布尔值回退到默认（默认模糊音开启）
        assert!(c.fuzzy);
        assert_eq!(c.candidate_layout, CandidateLayout::Horizontal);
        assert_eq!(c.candidate_font_size, 10);
    }

    #[test]
    fn unknown_keys_preserved() {
        let text = "PageSize=5\n[Hotkey]\nTriggerKey=Control+space\nCustomThing=hello\n";
        let mut c = Config::parse(text);
        assert_eq!(c.page_size, 5);
        c.page_size = 6;
        let out = c.to_ini();
        assert!(out.contains("CustomThing=hello"));
        assert!(out.contains("[Hotkey]"));
        assert!(out.contains("TriggerKey=Control+space"));
        // 再解析一次结果稳定（幂等）
        assert_eq!(Config::parse(&out).to_ini(), out);
    }

    #[test]
    fn to_options_maps_page_size_and_fuzzy() {
        let c = Config::parse("PageSize=5\nFuzzy=True\nFuzzyZh=False\n");
        let o = c.to_options();
        assert_eq!(o.page_size, 5);
        assert!(o.fuzzy_enabled);
        assert!(!o.fuzzy.zh_z);
    }
}
