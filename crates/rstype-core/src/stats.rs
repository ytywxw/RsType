//! 打字统计内核（R-45a / Phase R RF-07）。
//!
//! 只做**按天聚合**的计数，不记录任何输入内容、候选、应用名、按键顺序或精确时刻：
//! - 各键计数（`keys`：键标签 -> 次数，仅计数不含序列）；
//! - 总按键数 `total_keys`、上屏字数 `committed_chars`、活跃时长 `active_seconds`。
//!
//! 文件格式为可人工审计的 JSON（单文件单日）：
//! `{"version":1,"date":"YYYY-MM-DD","total_keys":0,"committed_chars":0,"active_seconds":0,"keys":{"a":0}}`
//!
//! 字段集合是封闭的：`StatsDay` 只有上述五个字段，未知字段在解析时被忽略且不会写回，
//! 因此任何版本的文件都可以直接人工检查确认不含内容。

use std::collections::BTreeMap;

/// 文件格式版本。
pub const STATS_JSON_VERSION: u32 = 1;

/// 活跃时长累计的最大间隔（秒）：相邻两次按键间隔超过该值不计入活跃时长。
pub const ACTIVE_GAP_MAX_SECS: u64 = 60;

// 非 ASCII 键的抽象键码（平台无关；addon 只做键符号到抽象键码的翻译）。
pub const KEY_ENTER: u32 = 0x100;
pub const KEY_BACKSPACE: u32 = 0x101;
pub const KEY_DELETE: u32 = 0x102;
pub const KEY_TAB: u32 = 0x103;
pub const KEY_ESC: u32 = 0x104;
pub const KEY_LEFT: u32 = 0x105;
pub const KEY_RIGHT: u32 = 0x106;
pub const KEY_UP: u32 = 0x107;
pub const KEY_DOWN: u32 = 0x108;
pub const KEY_SHIFT: u32 = 0x109;
pub const KEY_CAPSLOCK: u32 = 0x10a;
/// 旧版左右 Shift 独立标签（仅兼容旧统计文件；新数据左右 Shift 合并到 `shift`）。
pub const KEY_SHIFT_L: u32 = 0x10b;
pub const KEY_SHIFT_R: u32 = 0x10c;
/// 修饰键不区分左右：左右 Ctrl / Alt / Win（Super/Meta）与 Menu 各自合并计数。
pub const KEY_CTRL: u32 = 0x10d;
pub const KEY_WIN: u32 = 0x10e;
pub const KEY_ALT: u32 = 0x10f;
pub const KEY_MENU: u32 = 0x110;

/// 某个抽象键码对应的计数标签（封闭集合：a-z、0-9、可见 ASCII 符号、space 与固定功能键名、other）。
pub fn key_label(code: u32) -> &'static str {
    match code {
        KEY_ENTER => "enter",
        KEY_BACKSPACE => "backspace",
        KEY_DELETE => "delete",
        KEY_TAB => "tab",
        KEY_ESC => "esc",
        KEY_LEFT => "left",
        KEY_RIGHT => "right",
        KEY_UP => "up",
        KEY_DOWN => "down",
        KEY_SHIFT => "shift",
        KEY_CAPSLOCK => "capslock",
        KEY_SHIFT_L => "shift",
        KEY_SHIFT_R => "shift",
        KEY_CTRL => "ctrl",
        KEY_WIN => "win",
        KEY_ALT => "alt",
        KEY_MENU => "menu",
        0x20 => "space",
        // 可见 ASCII 按物理键位归并：大写字母归小写；Shift 组合符号归到底键
        // （`!`→`1`、`?`→`/`、`"`→`'`、`:`→`;` 等），保证键盘热力图按物理键着色。
        0x21 => "1",
        0x22 => "'",
        0x23 => "3",
        0x24 => "4",
        0x25 => "5",
        0x26 => "7",
        0x27 => "'",
        0x28 => "9",
        0x29 => "0",
        0x2a => "8",
        0x2b => "=",
        0x2c => ",",
        0x2d => "-",
        0x2e => ".",
        0x2f => "/",
        0x30 => "0",
        0x31 => "1",
        0x32 => "2",
        0x33 => "3",
        0x34 => "4",
        0x35 => "5",
        0x36 => "6",
        0x37 => "7",
        0x38 => "8",
        0x39 => "9",
        0x3a => ";",
        0x3b => ";",
        0x3c => ",",
        0x3d => "=",
        0x3e => ".",
        0x3f => "/",
        0x40 => "2",
        0x41..=0x5a => {
            const LOWER: [&str; 26] = [
                "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p",
                "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
            ];
            LOWER[(code - 0x41) as usize]
        }
        0x5b => "[",
        0x5c => "\\",
        0x5d => "]",
        0x5e => "6",
        0x5f => "-",
        0x60 => "`",
        0x61..=0x7a => {
            const LOWER: [&str; 26] = [
                "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p",
                "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
            ];
            LOWER[(code - 0x61) as usize]
        }
        0x7b => "[",
        0x7c => "\\",
        0x7d => "]",
        0x7e => "`",
        _ => "other",
    }
}

/// 单日聚合计数。字段封闭（只有以下五个），不含任何内容类字段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatsDay {
    pub date: String,
    pub total_keys: u64,
    pub committed_chars: u64,
    pub active_seconds: u64,
    pub keys: BTreeMap<String, u64>,
}

impl StatsDay {
    pub fn new(date: &str) -> Self {
        Self {
            date: date.to_string(),
            total_keys: 0,
            committed_chars: 0,
            active_seconds: 0,
            keys: BTreeMap::new(),
        }
    }

    /// 记一次按键：总按键数 +1，对应键标签计数 +1。
    pub fn record_key(&mut self, code: u32) {
        self.total_keys = self.total_keys.saturating_add(1);
        let label = key_label(code);
        let entry = self.keys.entry(label.to_string()).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    /// 记一次上屏字数（按 Unicode 字符计；只取长度，不保存文本）。
    pub fn record_committed_chars(&mut self, chars: u64) {
        self.committed_chars = self.committed_chars.saturating_add(chars);
    }

    /// 记活跃时长（秒）。
    pub fn record_active_seconds(&mut self, secs: u64) {
        self.active_seconds = self.active_seconds.saturating_add(secs);
    }

    /// 速度（字/分钟），活跃时长不足 1 秒按 1 秒估算；无活跃时间返回 0。
    pub fn chars_per_minute(&self) -> u64 {
        if self.active_seconds == 0 {
            return 0;
        }
        (self.committed_chars.saturating_mul(60)) / self.active_seconds
    }

    pub fn to_json(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!(
            "{{\"version\":{},\"date\":\"{}\",\"total_keys\":{},\"committed_chars\":{},\"active_seconds\":{},\"keys\":{{",
            STATS_JSON_VERSION, escape_json(&self.date), self.total_keys, self.committed_chars,
            self.active_seconds
        ));
        for (i, (k, v)) in self.keys.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push('"');
            s.push_str(&escape_json(k));
            s.push_str("\":");
            s.push_str(&v.to_string());
        }
        s.push_str("}}\n");
        s
    }

    /// 解析单日 JSON；缺字段按 0/空处理，版本或 date 非法返回 `None`。
    pub fn from_json(text: &str) -> Option<Self> {
        let version = json_u64_field(text, "version")?;
        if version != STATS_JSON_VERSION as u64 {
            return None;
        }
        let date = json_string_field(text, "date")?;
        if !is_valid_date(&date) {
            return None;
        }
        let total_keys = json_u64_field(text, "total_keys").unwrap_or(0);
        let committed_chars = json_u64_field(text, "committed_chars").unwrap_or(0);
        let active_seconds = json_u64_field(text, "active_seconds").unwrap_or(0);
        let mut keys = BTreeMap::new();
        if let Some(pos) = text.find("\"keys\":") {
            let rest = &text[pos + 7..];
            if let Some(start) = rest.find('{') {
                let body = &rest[start + 1..];
                if let Some(end) = body.find('}') {
                    parse_keys_object(&body[..end], &mut keys);
                }
            }
        }
        Some(Self {
            date,
            total_keys,
            committed_chars,
            active_seconds,
            keys,
        })
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn find_field_start<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("\"{}\"", name);
    let idx = text.find(&needle)?;
    let rest = &text[idx + needle.len()..];
    let rest = rest.trim_start();
    rest.strip_prefix(':').map(|r| r.trim_start())
}

fn json_u64_field(text: &str, name: &str) -> Option<u64> {
    let rest = find_field_start(text, name)?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse::<u64>().ok()
}

fn json_string_field(text: &str, name: &str) -> Option<String> {
    let rest = find_field_start(text, name)?;
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                let esc = chars.next()?;
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        let code = u32::from_str_radix(&hex, 16).ok()?;
                        out.push(char::from_u32(code)?);
                    }
                    _ => return None,
                }
            }
            c => out.push(c),
        }
    }
    None
}

fn parse_keys_object(body: &str, keys: &mut BTreeMap<String, u64>) {
    let mut rest = body;
    loop {
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            break;
        }
        let trimmed = trimmed.strip_prefix(',').unwrap_or(trimmed).trim_start();
        let Some(after_quote) = trimmed.strip_prefix('"') else {
            break;
        };
        // 逐字符解析标签（处理 \" 与 \\ 转义），返回 (标签, 结束后的剩余串)
        let mut label = String::new();
        let mut chars = after_quote.char_indices();
        let mut consumed = None;
        while let Some((idx, c)) = chars.next() {
            match c {
                '"' => {
                    consumed = Some(idx + 1);
                    break;
                }
                '\\' => match chars.next() {
                    Some((_, '"')) => label.push('"'),
                    Some((_, '\\')) => label.push('\\'),
                    Some((_, 'n')) => label.push('\n'),
                    Some((_, 't')) => label.push('\t'),
                    Some((_, other)) => label.push(other),
                    None => break,
                },
                c => label.push(c),
            }
        }
        let Some(label_end) = consumed else {
            break;
        };
        let label = label.as_str();
        let after = after_quote[label_end..].trim_start();
        let Some(after_colon) = after.strip_prefix(':') else {
            break;
        };
        let after_colon = after_colon.trim_start();
        let end = after_colon
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_colon.len());
        if end == 0 {
            break;
        }
        if let Ok(v) = after_colon[..end].parse::<u64>() {
            *keys.entry(label.to_string()).or_insert(0) += v;
        }
        rest = &after_colon[end..];
    }
}

/// 校验 `YYYY-MM-DD` 且日期真实存在。
pub fn is_valid_date(date: &str) -> bool {
    date_to_days(date).is_some()
}

/// 把 `YYYY-MM-DD` 转为自 1970-01-01 起的天数（Howard Hinnant civil_from_days 逆算法）。
pub fn date_to_days(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = date[0..4].parse().ok()?;
    let m: i64 = date[5..7].parse().ok()?;
    let d: i64 = date[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let mdays = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if d > mdays[(m - 1) as usize] {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

/// 活跃时长累计器：只依赖调用方传入的单调秒数，便于单元测试。
#[derive(Clone, Debug, Default)]
pub struct ActiveClock {
    last_secs: Option<u64>,
}

impl ActiveClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次活动，返回本次应计入活跃时长的秒数（间隔 1..=ACTIVE_GAP_MAX_SECS 才计）。
    pub fn touch(&mut self, now_secs: u64) -> u64 {
        let add = match self.last_secs {
            Some(prev) if now_secs > prev && now_secs - prev <= ACTIVE_GAP_MAX_SECS => {
                now_secs - prev
            }
            _ => 0,
        };
        self.last_secs = Some(now_secs);
        add
    }

    pub fn reset(&mut self) {
        self.last_secs = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_labels_are_fixed_and_normalized() {
        assert_eq!(key_label(0x61), "a");
        assert_eq!(key_label(0x41), "a");
        assert_eq!(key_label(0x20), "space");
        assert_eq!(key_label(KEY_ENTER), "enter");
        assert_eq!(key_label(KEY_SHIFT), "shift");
        assert_eq!(key_label(KEY_CAPSLOCK), "capslock");
        // 左右修饰键合并到同一标签（兼容旧 KEY_SHIFT_L/R 码）
        assert_eq!(key_label(KEY_SHIFT_L), "shift");
        assert_eq!(key_label(KEY_SHIFT_R), "shift");
        assert_eq!(key_label(KEY_CTRL), "ctrl");
        assert_eq!(key_label(KEY_WIN), "win");
        assert_eq!(key_label(KEY_ALT), "alt");
        assert_eq!(key_label(KEY_MENU), "menu");
        // Shift 组合符号归到物理底键
        assert_eq!(key_label(0x21), "1"); // !
        assert_eq!(key_label(0x22), "'"); // "
        assert_eq!(key_label(0x28), "9"); // (
        assert_eq!(key_label(0x29), "0"); // )
        assert_eq!(key_label(0x2b), "="); // +
        assert_eq!(key_label(0x3a), ";"); // :
        assert_eq!(key_label(0x3f), "/"); // ?
        assert_eq!(key_label(0x5f), "-"); // _
        assert_eq!(key_label(0x7b), "["); // {
        assert_eq!(key_label(0x7e), "`"); // ~
        assert_eq!(key_label(0x1f600), "other");
    }

    #[test]
    fn day_aggregates_without_content_fields() {
        let mut d = StatsDay::new("2026-12-19");
        for _ in 0..10 {
            d.record_key(0x6e); // n
        }
        for _ in 0..5 {
            d.record_key(0x69); // i
        }
        d.record_key(1); // 未映射码 -> other
        d.record_key(KEY_BACKSPACE);
        d.record_committed_chars(3);
        d.record_active_seconds(6);
        assert_eq!(d.total_keys, 17);
        assert_eq!(d.keys.get("n"), Some(&10));
        assert_eq!(d.keys.get("i"), Some(&5));
        assert_eq!(d.keys.get("other"), Some(&1));
        assert_eq!(d.keys.get("backspace"), Some(&1));
        assert_eq!(d.committed_chars, 3);
        assert_eq!(d.chars_per_minute(), 30);
        let json = d.to_json();
        for forbidden in ["nihao", "应用", "候选", "pid", "time"] {
            assert!(!json.contains(forbidden), "统计文件不应含 {forbidden}: {json}");
        }
        let back = StatsDay::from_json(&json).expect("roundtrip");
        assert_eq!(back, d);
    }

    #[test]
    fn json_parser_is_strict_about_version_and_date() {
        assert!(StatsDay::from_json("{\"version\":2,\"date\":\"2026-12-19\"}").is_none());
        assert!(StatsDay::from_json("{\"version\":1,\"date\":\"2026-02-30\"}").is_none());
        assert!(StatsDay::from_json("{\"version\":1}").is_none());
        let d = StatsDay::from_json(
            "{\"version\":1,\"date\":\"2026-12-19\",\"unknown_field\":\"ignore\",\"total_keys\":7}",
        )
        .unwrap();
        assert_eq!(d.total_keys, 7);
        assert_eq!(d.committed_chars, 0);
        // 未知字段不会写回
        assert!(!d.to_json().contains("unknown_field"));
    }

    #[test]
    fn json_roundtrip_escapes_labels() {
        let mut d = StatsDay::new("2026-01-02");
        d.record_key(0x5c); // \
        let json = d.to_json();
        assert!(json.contains("\"\\\\\":1"), "{json}");
        let back = StatsDay::from_json(&json).unwrap();
        assert_eq!(back.keys.get("\\"), Some(&1));
        // 旧统计文件可能含引号标签（旧版 Shift+'），解析转义保持兼容
        let old = StatsDay::from_json(
            "{\"version\":1,\"date\":\"2026-01-02\",\"keys\":{\"\\\"\":2}}",
        )
        .unwrap();
        assert_eq!(old.keys.get("\""), Some(&2));
    }

    #[test]
    fn date_conversion_and_validation() {
        assert_eq!(date_to_days("1970-01-01"), Some(0));
        assert_eq!(date_to_days("2026-12-19"), Some(20806));
        assert_eq!(date_to_days("2024-02-29"), Some(19782));
        assert!(date_to_days("2025-02-29").is_none());
        assert!(date_to_days("2026-13-01").is_none());
        assert!(date_to_days("bad").is_none());
    }

    #[test]
    fn active_clock_counts_only_small_gaps() {
        let mut c = ActiveClock::new();
        assert_eq!(c.touch(100), 0);
        assert_eq!(c.touch(103), 3);
        assert_eq!(c.touch(110), 7);
        assert_eq!(c.touch(1000), 0); // 间隔超过 60s 不计
        assert_eq!(c.touch(1010), 10);
        c.reset();
        assert_eq!(c.touch(1050), 0);
    }
}
