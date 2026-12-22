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

/// 词库外新词需要连续/重复被选中多少次才转为正式用户词（对齐主流输入法的“两次确认”）。
pub const NEW_WORD_CONFIRM_HITS: u32 = 2;
/// 未确认的候选词超过该天数没有再次出现则丢弃，避免临时缓冲无限膨胀。
const PENDING_MAX_AGE_DAYS: u32 = 14;

/// 用户词频模型。
///
/// 文件格式（TSV，一行一条）：`词<TAB>次数<TAB>最后使用日(自 1970-01-01 起的天数)[<TAB>拼音][<TAB>p待确认次数]`。
/// 拼音列为可选扩展：记录用户选过的词/自动成词的拼音，让词库外的新词（如「禅道」）
/// 下次输入同样拼音时能直接作为候选出现。
/// 末尾 `pN` 列表示尚未确认的新词（已出现 N 次），不参与候选召回与词频加成。
#[derive(Debug, Default, Clone)]
pub struct UserModel {
    counts: HashMap<String, (f64, u32, Option<String>)>, // text -> (decayed weight, last_day, pinyin)
    pending: HashMap<String, (u32, String, u32)>,        // word -> (hits, pinyin, last_day)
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
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 2 || parts[0].is_empty() {
                continue;
            }
            let word = parts[0];
            let cnt = parts[1].trim().parse::<f64>().unwrap_or(0.0);
            let last = parts
                .get(2)
                .and_then(|x| x.trim().parse::<u32>().ok())
                .unwrap_or(now);
            let pinyin = parts
                .get(3)
                .map(|x| x.trim())
                .filter(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_lowercase()))
                .map(str::to_string);
            if let Some(hits) = parts
                .get(4)
                .and_then(|x| x.trim().strip_prefix('p'))
                .and_then(|x| x.parse::<u32>().ok())
                .filter(|h| *h > 0)
            {
                if now.saturating_sub(last) <= PENDING_MAX_AGE_DAYS {
                    m.pending
                        .insert(word.to_string(), (hits, pinyin.unwrap_or_default(), last));
                }
                continue;
            }
            if cnt <= 0.0 {
                continue;
            }
            // 读取时把权重衰减到“今天”，并把 last 一并更新为今天，避免下次保存/读取重复衰减。
            let weight = decay(cnt, now.saturating_sub(last));
            m.merge(word, weight, now, pinyin);
        }
        m
    }

    fn merge(&mut self, word: &str, weight: f64, last_day: u32, pinyin: Option<String>) {
        match self.counts.get_mut(word) {
            Some((w, d, py)) => {
                if last_day >= *d {
                    *d = last_day;
                }
                *w = w.max(weight);
                if py.is_none() && pinyin.is_some() {
                    *py = pinyin;
                }
            }
            None => {
                self.counts.insert(word.to_string(), (weight, last_day, pinyin));
            }
        }
    }

    /// 记录一次选词（先按经过天数衰减旧权重，再累加本次）。
    pub fn record(&mut self, word: &str) {
        if word.is_empty() {
            return;
        }
        let now = today();
        let e = self.counts.entry(word.to_string()).or_insert((0.0, now, None));
        if now > e.1 {
            e.0 = decay(e.0, now - e.1);
        }
        e.0 = (e.0 * 0.98).min(50.0) + 1.0;
        e.1 = now;
        self.dirty = true;
    }

    /// 记录选词并记住它的拼音（用于词库外新词的候选召回）。
    pub fn record_with_pinyin(&mut self, word: &str, pinyin: &str) {
        if word.is_empty() {
            return;
        }
        let py = pinyin
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect::<String>()
            .to_ascii_lowercase();
        self.record(word);
        if py.is_empty() {
            return;
        }
        if let Some(e) = self.counts.get_mut(word) {
            match &e.2 {
                Some(old) if old == &py => {}
                Some(_) => {}
                None => {
                    e.2 = Some(py);
                    self.dirty = true;
                }
            }
        }
    }

    /// 观察一次词库外新词候选：首次仅记入待确认缓冲，再次出现才转为正式用户词并记住拼音。
    /// 返回是否已确认（或被写入正式词条）。
    pub fn observe_new_word(&mut self, word: &str, pinyin: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        let py = pinyin
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect::<String>()
            .to_ascii_lowercase();
        if self
            .counts
            .get(word)
            .and_then(|e| e.2.as_ref())
            .is_some()
        {
            self.record_with_pinyin(word, &py);
            return true;
        }
        let now = today();
        let hits = {
            let e = self
                .pending
                .entry(word.to_string())
                .or_insert((0, String::new(), now));
            e.0 = e.0.saturating_add(1);
            e.2 = now;
            if !py.is_empty() {
                e.1 = py.clone();
            }
            e.0
        };
        self.dirty = true;
        if hits >= NEW_WORD_CONFIRM_HITS {
            let (_, pending_py, _) = self
                .pending
                .remove(word)
                .unwrap_or((hits, py.clone(), now));
            let final_py = if pending_py.is_empty() { py } else { pending_py };
            self.record_with_pinyin(word, &final_py);
            true
        } else {
            false
        }
    }

    /// 记录一次中文模式下回车原样上屏的英文词：前两次进入待确认缓冲，
    /// 达到确认次数后写入正式用户词库（无拼音），后续输入时作为英文候选推荐。
    pub fn record_raw_en_word(&mut self, word: &str) {
        let w = word.to_ascii_lowercase();
        if w.len() < 2 || !w.bytes().all(|b| b.is_ascii_alphabetic()) {
            return;
        }
        if self.counts.get(&w).is_some_and(|(_, _, py)| py.is_none()) {
            self.record(&w);
            return;
        }
        let now = today();
        let hits = {
            let e = self
                .pending
                .entry(w.clone())
                .or_insert((0, String::new(), now));
            e.0 = e.0.saturating_add(1);
            e.2 = now;
            e.0
        };
        self.dirty = true;
        if hits >= NEW_WORD_CONFIRM_HITS {
            self.pending.remove(&w);
            self.record(&w);
        }
    }

    /// 已确认的英文自造词（无拼音条目且全为 ASCII 字母），返回 `(词, 权重)`。
    pub fn learned_en_entries(&self) -> impl Iterator<Item = (&str, f64)> {
        self.counts.iter().filter_map(|(word, (w, _, py))| {
            if py.is_none() && *w >= 0.05 && word.len() >= 2 && word.bytes().all(|b| b.is_ascii_alphabetic()) {
                Some((word.as_str(), *w))
            } else {
                None
            }
        })
    }

    /// 某个新词当前处于待确认阶段的出现次数（0 表示不在待确认缓冲）。
    pub fn pending_hits(&self, word: &str) -> u32 {
        self.pending.get(word).map(|e| e.0).unwrap_or(0)
    }

    /// 按经过天数衰减全部词频（长时间不重启时也生效），并清理过期待确认词。
    pub fn apply_daily_decay(&mut self) {
        let now = today();
        let mut changed = false;
        let before = self.counts.len();
        for (w, last, _) in self.counts.values_mut() {
            if now > *last {
                *w = decay(*w, now - *last);
                *last = now;
                changed = true;
            }
        }
        self.counts.retain(|_, (w, _, _)| *w >= 0.05);
        if self.counts.len() != before {
            changed = true;
        }
        let pending_before = self.pending.len();
        self.pending
            .retain(|_, (_, _, last)| now.saturating_sub(*last) <= PENDING_MAX_AGE_DAYS);
        if self.pending.len() != pending_before {
            changed = true;
        }
        if changed {
            self.dirty = true;
        }
    }

    /// 负反馈：用户遇到已学候选却选择了别的词时降低其权重（比选词加成的幅度更明显），
    /// 多次跳过后会自动淡出并被清理。
    pub fn demote(&mut self, word: &str) {
        let now = today();
        let remove = if let Some((w, last, _)) = self.counts.get_mut(word) {
            if now > *last {
                *w = decay(*w, now - *last);
                *last = now;
            }
            *w = (*w * 0.8 - 0.35).max(0.0);
            *w < 0.05
        } else {
            false
        };
        if remove {
            self.counts.remove(word);
        }
        self.dirty = true;
    }

    /// 已记录拼音的词条（词, 拼音, 权重），供按拼音/首字母缩写召回用户新词。
    pub fn learned_entries(&self) -> impl Iterator<Item = (&str, &str, f64)> {
        self.counts.iter().filter_map(|(word, (w, last, py))| {
            let py = py.as_deref()?;
            if *w >= 0.05 {
                let _ = last;
                Some((word.as_str(), py, *w))
            } else {
                None
            }
        })
    }

    /// 某个词记录过的拼音。
    pub fn pinyin_of(&self, word: &str) -> Option<&str> {
        self.counts.get(word).and_then(|e| e.2.as_deref())
    }

    /// 对候选词的对数加成（上限 12，避免长期累积把其他同音词彻底压死）。
    pub fn boost(&self, word: &str, k: f64) -> f64 {
        match self.counts.get(word) {
            Some((w, _, _)) if *w > 0.0 => ((1.0 + w).ln() * k).min(12.0),
            _ => 0.0,
        }
    }

    /// 忘记某个词（`Ctrl+Delete` 等）。
    pub fn forget(&mut self, word: &str) {
        let a = self.counts.remove(word).is_some();
        let b = self.pending.remove(word).is_some();
        if a || b {
            self.dirty = true;
        }
    }

    pub fn clear(&mut self) {
        self.counts.clear();
        self.pending.clear();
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
        for (word, (w, last, pinyin)) in &self.counts {
            if *w >= 0.05 {
                match pinyin {
                    Some(py) => lines.push_str(&format!("{word}\t{w:.3}\t{last}\t{py}\n")),
                    None => lines.push_str(&format!("{word}\t{w:.3}\t{last}\n")),
                }
            }
        }
        for (word, (hits, py, last)) in &self.pending {
            if *hits > 0 {
                lines.push_str(&format!("{word}\t0.000\t{last}\t{py}\tp{hits}\n"));
            }
        }
        let tmp = path.with_extension("tmp");
        // 原子写：先写临时文件再 rename 覆盖正式文件。
        // 上屏热路径每次提交都会调用 save()，这里不做 fsync（避免每次上屏阻塞等待磁盘）；
        // 进程崩溃最多丢失最近一次学习记录，文件本身仍保持完整可读。
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)?;
            f.write_all(lines.as_bytes())?;
        }
        fs::rename(&tmp, path)?;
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
/// 文件格式：`编码<TAB>词[<TAB>频次]`，编码一般是拼音（可带空格）或纯字母编码；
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

/// 判断输入是否恰好是某个拼音串的声母缩写（如 chandao → cd）。
/// 允许拼音存在多种音节切分（xi'an → xa / xian → x），任一合法切分匹配即可。
pub fn initials_match(pinyin: &str, input: &str) -> bool {
    let py = pinyin.as_bytes();
    let inp = input.as_bytes();
    if inp.len() < 2 || !inp.iter().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    fn rec(py: &[u8], inp: &[u8], pos: usize, ipos: usize) -> bool {
        if pos == py.len() {
            return ipos == inp.len();
        }
        if ipos >= inp.len() {
            return false;
        }
        for s in syllable::SYLLABLES {
            let sb = s.as_bytes();
            if pos + sb.len() <= py.len()
                && &py[pos..pos + sb.len()] == sb
                && sb[0] == inp[ipos]
                && rec(py, inp, pos + sb.len(), ipos + 1)
            {
                return true;
            }
        }
        false
    }
    rec(py, inp, 0, 0)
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
    fn user_model_remembers_pinyin_and_roundtrip() {
        let mut m = UserModel::new();
        m.record_with_pinyin("禅道", "chan dao");
        m.record_with_pinyin("禅道", "chandao");
        assert_eq!(m.pinyin_of("禅道"), Some("chandao"));
        assert!(m.boost("禅道", 0.8) > 0.0);
        let dir = std::env::temp_dir().join(format!("rstype-user-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("user.tsv");
        m.save(&path).unwrap();
        let loaded = UserModel::load(&path);
        assert_eq!(loaded.pinyin_of("禅道"), Some("chandao"));
        assert!(loaded.boost("禅道", 0.8) > 0.0);
        loaded.learned_entries().find(|(w, _, _)| *w == "禅道").expect("learned pinyin");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn pending_new_word_needs_two_hits_and_roundtrips() {
        let mut m = UserModel::new();
        assert!(!m.observe_new_word("禅道", "chan dao"));
        assert_eq!(m.pending_hits("禅道"), 1);
        assert_eq!(m.pinyin_of("禅道"), None);
        assert!(!m.learned_entries().any(|(w, _, _)| w == "禅道"));
        let dir = std::env::temp_dir().join(format!("rstype-user-pending-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("user.tsv");
        m.save(&path).unwrap();
        let mut loaded = UserModel::load(&path);
        assert_eq!(loaded.pending_hits("禅道"), 1);
        assert_eq!(loaded.pinyin_of("禅道"), None);
        assert!(loaded.observe_new_word("禅道", "chandao"));
        assert_eq!(loaded.pending_hits("禅道"), 0);
        assert_eq!(loaded.pinyin_of("禅道"), Some("chandao"));
        assert!(loaded.learned_entries().any(|(w, p, _)| w == "禅道" && p == "chandao"));
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn initials_match_handles_ambiguous_syllables() {
        assert!(initials_match("chandao", "cd"));
        assert!(!initials_match("chandao", "cdx"));
        assert!(initials_match("xian", "xa"));
        assert!(initials_match("zhongguo", "zg"));
        assert!(!initials_match("chandao", "c"));
    }

    #[test]
    fn demote_lowers_weight() {
        let mut m = UserModel::new();
        m.record_with_pinyin("禅道", "chandao");
        let before = m.boost("禅道", 7.0);
        m.demote("禅道");
        let after = m.boost("禅道", 7.0);
        assert!(after < before, "{before} -> {after}");
    }

    #[test]
    fn parse_pinyin_code_works() {
        assert_eq!(parse_pinyin_code("nihao").map(|v| v.len()), Some(2));
        assert!(parse_pinyin_code("xian").map(|v| v.len() == 1 || v.len() == 2).unwrap_or(false));
        assert!(parse_pinyin_code("mail").is_none());
    }
}
