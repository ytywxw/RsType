//! 用户模型（词频学习，带时间衰减）与自定义词 / 常用语。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::syllable;

fn today() -> u32 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (secs / 86_400) as u32
}

/// 用户词频模型。
///
/// 文件格式（TSV，一行一条）：`词<TAB>次数<TAB>最后使用日(自 1970-01-01 起的天数)`。
#[derive(Debug, Default, Clone)]
pub struct UserModel {
    counts: HashMap<String, (f64, u32)>, // text -> (decayed weight, last_day)
    dirty: bool,
}

impl UserModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// 读取用户模型；文件不存在或损坏时返回空模型（不报错）。
    pub fn load(path: &Path) -> Self {
        let mut m = Self::new();
        let Ok(text) = fs::read_to_string(path) else {
            return m;
        };
        let now = today();
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let (Some(word), Some(cnt)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Ok(cnt) = cnt.parse::<f64>() else { continue };
            let last = parts.next().and_then(|x| x.parse::<u32>().ok()).unwrap_or(now);
            if word.is_empty() || cnt <= 0.0 {
                continue;
            }
            let weight = decay(cnt, now.saturating_sub(last));
            m.merge(word, weight, last);
        }
        m
    }

    fn merge(&mut self, word: &str, weight: f64, last_day: u32) {
        match self.counts.get_mut(word) {
            Some((w, d)) => {
                if last_day >= *d {
                    *d = last_day;
                }
                *w = w.max(weight);
            }
            None => {
                self.counts.insert(word.to_string(), (weight, last_day));
            }
        }
    }

    /// 记录一次选词。
    pub fn record(&mut self, word: &str) {
        if word.is_empty() {
            return;
        }
        let now = today();
        let e = self.counts.entry(word.to_string()).or_insert((0.0, now));
        e.0 = (e.0 * 0.98).min(50.0) + 1.0;
        e.1 = now;
        self.dirty = true;
    }

    /// 对候选词的对数加成（上限 12，避免长期累积把其他同音词彻底压死）。
    pub fn boost(&self, word: &str, k: f64) -> f64 {
        match self.counts.get(word) {
            Some((w, _)) if *w > 0.0 => ((1.0 + w).ln() * k).min(12.0),
            _ => 0.0,
        }
    }

    /// 忘记某个词（`Ctrl+Delete` 等）。
    pub fn forget(&mut self, word: &str) {
        if self.counts.remove(word).is_some() {
            self.dirty = true;
        }
    }

    pub fn clear(&mut self) {
        self.counts.clear();
        self.dirty = true;
    }

    pub fn len(&self) -> usize {
        self.counts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    /// 保存到文件（原子写：先写临时文件再重命名）。没有改动时不写。
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut lines = String::new();
        for (word, (w, last)) in &self.counts {
            if *w >= 0.05 {
                lines.push_str(&format!("{word}\t{w:.3}\t{last}\n"));
            }
        }
        let tmp = path.with_extension("tmp");
        // 崩溃/断电不丢数据：先 write + fsync 临时文件，再原子 rename 覆盖正式文件
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)?;
            f.write_all(lines.as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp, path)?;
        if let Some(parent) = path.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        self.dirty = false;
        Ok(())
    }
}

fn decay(count: f64, days: u32) -> f64 {
    if days == 0 {
        return count;
    }
    count * 0.5_f64.powf(days as f64 / 30.0)
}

/// 自定义词 / 常用语。
///
/// 文件格式同 WowType：`编码<TAB>词[<TAB>频次]`，编码一般是拼音（可带空格）或纯字母编码；
/// 词里支持 `\n`、`\t` 转义。
#[derive(Debug, Clone)]
pub struct Phrase {
    /// 原始编码（可能是拼音，也可能是 `mail` 之类字母码）。
    pub code: String,
    /// 若编码是合法拼音音节序列，则为对应音节 ID。
    pub syllables: Vec<u16>,
    pub text: String,
    pub weight: u32,
}

#[derive(Debug, Default, Clone)]
pub struct Phrases {
    entries: Vec<Phrase>,
}

impl Phrases {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::new();
        };
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Self {
        let mut entries = Vec::new();
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 2 || parts[0].trim().is_empty() || parts[1].is_empty() {
                continue;
            }
            let code = parts[0].trim().to_string();
            let text = unescape(parts[1]);
            if text.is_empty() {
                continue;
            }
            let weight = parts.get(2).and_then(|x| x.trim().parse().ok()).unwrap_or(100);
            let syllables = parse_pinyin_code(&code).unwrap_or_default();
            entries.push(Phrase { code, syllables, text, weight });
        }
        Self { entries }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries(&self) -> &[Phrase] {
        &self.entries
    }

    pub fn add(&mut self, code: &str, text: &str, weight: u32) {
        let code = code.trim().to_string();
        let syllables = parse_pinyin_code(&code).unwrap_or_default();
        self.entries.push(Phrase { code, syllables, text: text.to_string(), weight });
    }

    /// 输入匹配到的自定义词，返回 `(text, score_bonus)`，按匹配强度与权重排序。
    pub fn match_input(&self, normalized_input: &str) -> Vec<(&Phrase, f64)> {
        let mut out: Vec<(&Phrase, f64)> = Vec::new();
        for p in &self.entries {
            let mut score = 0.0f64;
            // 1) 纯字母编码（如 mail、addr）直接相等
            if p.code.chars().all(|c| c.is_ascii_alphabetic()) && p.code.eq_ignore_ascii_case(normalized_input) {
                score = score.max(100.0);
            }
            // 2) 编码去空格后与输入完全相同
            let flat: String = p.code.chars().filter(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase();
            if !flat.is_empty() && flat == normalized_input {
                score = score.max(90.0);
            }
            // 3) 拼音音节前缀匹配（支持简拼：zjtd → zi jie tiao dong）
            if !p.syllables.is_empty() && syllables_match(&p.syllables, normalized_input) {
                score = score.max(50.0);
            }
            if score > 0.0 {
                score += p.weight as f64 / 1_000_000.0;
                out.push((p, score));
            }
        }
        out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        out
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 将 "zi jie tiao dong" / "zijietiaodong" 解析为音节 ID 序列；不是合法拼音则返回 None。
pub fn parse_pinyin_code(code: &str) -> Option<Vec<u16>> {
    let flat: String = code.chars().filter(|c| !c.is_whitespace() && *c != '\'').collect::<String>().to_ascii_lowercase();
    if flat.is_empty() || !flat.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let bytes = flat.as_bytes();
    let n = bytes.len();
    // dp[i] = 到达位置 i 的音节序列
    let mut dp: Vec<Option<Vec<u16>>> = vec![None; n + 1];
    dp[0] = Some(Vec::new());
    for i in 0..n {
        let Some(prefix) = dp[i].clone() else { continue };
        for s in syllable::SYLLABLES {
            let len = s.len();
            if i + len <= n && &bytes[i..i + len] == s.as_bytes() {
                if dp[i + len].is_none() {
                    let mut v = prefix.clone();
                    v.push(syllable::id_of(s).unwrap());
                    dp[i + len] = Some(v);
                }
            }
        }
    }
    dp[n].take()
}

/// 判断输入（小写字母）能否按顺序匹配给定音节序列（每段可以是音节的任意前缀，至少 1 个字母）。
pub fn syllables_match(syllables: &[u16], input: &str) -> bool {
    let b = input.as_bytes();
    fn rec(syls: &[u16], pos: usize, b: &[u8]) -> bool {
        if pos == b.len() {
            return syls.is_empty();
        }
        if syls.is_empty() {
            return false;
        }
        let name = syllable::name_of(syls[0]).as_bytes();
        let max = name.len().min(b.len() - pos);
        for l in 1..=max {
            if &b[pos..pos + l] == &name[..l] && rec(&syls[1..], pos + l, b) {
                return true;
            }
        }
        false
    }
    !syllables.is_empty() && rec(syllables, 0, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_model_record_boost_forget() {
        let mut m = UserModel::new();
        assert_eq!(m.boost("你好", 0.8), 0.0);
        m.record("你好");
        let b1 = m.boost("你好", 0.8);
        assert!(b1 > 0.0);
        m.record("你好");
        assert!(m.boost("你好", 0.8) > b1);
        m.forget("你好");
        assert_eq!(m.boost("你好", 0.8), 0.0);
    }

    #[test]
    fn phrases_exact_and_abbr() {
        let ps = Phrases::parse("zi jie tiao dong\t字节跳动\nmail\thello@example.com\ndi zhi\t四川省\\n宜宾市\n");
        assert_eq!(ps.len(), 3);
        assert_eq!(ps.entries()[2].text, "四川省\n宜宾市");

        let r = ps.match_input("zijietiaodong");
        assert!(r.iter().any(|(p, _)| p.text == "字节跳动"));
        let r = ps.match_input("zjtd");
        assert!(r.iter().any(|(p, _)| p.text == "字节跳动"));
        let r = ps.match_input("mail");
        assert!(r.iter().any(|(p, _)| p.code == "mail"));
        let r = ps.match_input("hello");
        assert!(r.is_empty());
    }

    #[test]
    fn parse_pinyin_code_works() {
        assert_eq!(parse_pinyin_code("nihao").map(|v| v.len()), Some(2));
        assert!(parse_pinyin_code("xian").map(|v| v.len() == 1 || v.len() == 2).unwrap_or(false));
        assert!(parse_pinyin_code("mail").is_none());
    }
}
