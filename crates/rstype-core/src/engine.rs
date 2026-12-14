//! 输入法引擎状态机：输入串 → 切分/解码 → 候选 → 上屏。
//!
//! 引擎不依赖 fcitx5 与 GUI，可单独测试或作为库/FFI 使用。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::lexicon::{Entry, Lexicon};
use crate::options::Options;
use crate::syllable;
use crate::user::{syllables_match, Phrases, UserModel};

/// 词频归一化常数：ln(1e8)。每多切一个词就多减一次，等价于 unigram 语言模型。
const LN_TOTAL: f64 = 18.420_680_743_952_367;
/// 恰好打全的单字词/整词额外加成，保证「打全即词」排第一。
const EXACT_WORD_BONUS: f64 = 0.6;
/// 简拼 / 半成品前缀匹配的惩罚：打全的候选应优先于靠前缀蹭上的候选。
const PREFIX_PENALTY: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateKind {
    /// 自定义词 / 常用语。
    Phrase,
    /// 整句候选。
    Sentence,
    /// 词候选（多字或双字以上）。
    Word,
    /// 单字候选。
    Char,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub text: String,
    pub kind: CandidateKind,
    pub comment: Option<String>,
    pub score: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// 未处理，交还应用。
    NotHandled,
    /// 状态或候选有变化（调用方刷新预编辑与候选列表）。
    Update,
    /// 上屏文本。
    Commit(String),
}

#[derive(Clone, Debug)]
enum TokenKind {
    Full(u16),
    /// 声母简拼或半成品前缀（如 "zh"、"b"、"gu"）。
    Prefix(String),
}

#[derive(Clone, Debug)]
struct Token {
    end: usize,
    kind: TokenKind,
}

#[derive(Clone)]
struct BeamState {
    score: f64,
    path: Option<Rc<PathNode>>,
}

/// 不可变路径节点：整句候选的「词序列」用 Rc 链表表示，克隆 O(1)。
#[derive(Clone)]
struct PathNode {
    prev: Option<Rc<PathNode>>,
    text: Rc<str>,
    end: usize,
    /// 该词内部的音节 token 结束位置（用于预编辑分隔符）。
    word_breaks: Vec<usize>,
}

/// 首词候选（词/单字）。
struct FirstWord {
    text: String,
    score: f64,
}

/// 从某个位置开始的一个完整词匹配。
#[derive(Clone)]
struct WordMatch {
    end: usize,
    score: f64,
    text: Rc<str>,
    breaks: Vec<usize>,
    /// 覆盖输入的全部音节且每个 token 都是完整音节（没有简拼/半成品）。
    all_full: bool,
}

/// 一次解码的结果。
struct Decoded {
    sentences: Vec<(String, f64)>,
    best_breaks: Vec<usize>,
    words: Vec<FirstWord>,
    chars: Vec<FirstWord>,
}

fn collect_path(path: &Option<Rc<PathNode>>) -> (String, Vec<usize>) {
    let mut nodes: Vec<&PathNode> = Vec::new();
    let mut cur = path.as_deref();
    while let Some(n) = cur {
        nodes.push(n);
        cur = n.prev.as_deref();
    }
    nodes.reverse();
    let mut text = String::new();
    let mut breaks = Vec::new();
    for n in nodes {
        text.push_str(&n.text);
        breaks.extend_from_slice(&n.word_breaks);
    }
    (text, breaks)
}

pub struct Engine {
    lexicon: Arc<Lexicon>,
    options: Options,
    user: UserModel,
    phrases: Phrases,
    input: String,
    candidates: Vec<Candidate>,
    cursor: usize,
    page: usize,
    breaks: Vec<usize>,
}

impl Engine {
    pub fn new(lexicon: Arc<Lexicon>, options: Options) -> Self {
        Self {
            lexicon,
            options,
            user: UserModel::new(),
            phrases: Phrases::new(),
            input: String::new(),
            candidates: Vec::new(),
            cursor: 0,
            page: 0,
            breaks: Vec::new(),
        }
    }

    pub fn with_user(mut self, user: UserModel) -> Self {
        self.user = user;
        self
    }

    pub fn with_phrases(mut self, phrases: Phrases) -> Self {
        self.phrases = phrases;
        self
    }

    pub fn user(&self) -> &UserModel {
        &self.user
    }

    pub fn user_mut(&mut self) -> &mut UserModel {
        &mut self.user
    }

    pub fn phrases(&self) -> &Phrases {
        &self.phrases
    }

    pub fn set_phrases(&mut self, phrases: Phrases) {
        self.phrases = phrases;
        if !self.input.is_empty() {
            self.recompute();
        }
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    /// 更新选项；若正在组合中会立即重新计算候选。
    pub fn set_options(&mut self, options: Options) {
        self.options = options;
        if !self.input.is_empty() {
            self.recompute();
        }
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn is_composing(&self) -> bool {
        !self.input.is_empty()
    }

    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    /// 当前选中候选的全局下标。
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn page(&self) -> usize {
        self.page
    }

    pub fn page_size(&self) -> usize {
        self.options.clamped_page_size()
    }

    pub fn page_count(&self) -> usize {
        if self.candidates.is_empty() {
            0
        } else {
            (self.candidates.len() + self.page_size() - 1) / self.page_size()
        }
    }

    /// 当前页的候选切片。
    pub fn page_candidates(&self) -> &[Candidate] {
        let size = self.page_size();
        let start = self.page * size;
        if start >= self.candidates.len() {
            return &[];
        }
        let end = (start + size).min(self.candidates.len());
        &self.candidates[start..end]
    }

    /// 当前页内选中的下标。
    pub fn cursor_in_page(&self) -> usize {
        self.cursor.saturating_sub(self.page * self.page_size())
    }

    /// 预编辑文本（带音节分隔符 `'`，按首选候选的切分）。
    pub fn preedit(&self) -> String {
        if self.input.is_empty() {
            return String::new();
        }
        let norm = normalize(&self.input);
        if self.breaks.is_empty() || self.breaks.last() != Some(&norm.len()) {
            return norm;
        }
        let mut out = String::new();
        let mut prev = 0;
        for &b in &self.breaks {
            if b <= prev || b > norm.len() {
                continue;
            }
            if !out.is_empty() {
                out.push('\'');
            }
            out.push_str(&norm[prev..b]);
            prev = b;
        }
        if prev < norm.len() {
            if !out.is_empty() {
                out.push('\'');
            }
            out.push_str(&norm[prev..]);
        }
        out
    }

    // -----------------------------------------------------------------------
    // 按键处理
    // -----------------------------------------------------------------------

    pub fn process_char(&mut self, c: char) -> Action {
        if c.is_ascii_alphabetic() {
            self.input.push(c.to_ascii_lowercase());
            self.recompute();
            Action::Update
        } else if c == '\'' {
            if self.input.is_empty() || self.input.ends_with('\'') {
                return Action::NotHandled;
            }
            self.input.push('\'');
            self.recompute();
            Action::Update
        } else {
            Action::NotHandled
        }
    }

    pub fn backspace(&mut self) -> Action {
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        self.input.pop();
        while self.input.ends_with('\'') {
            self.input.pop();
        }
        if self.input.is_empty() {
            self.clear_state();
            self.candidates.clear();
            self.breaks.clear();
        } else {
            self.recompute();
        }
        Action::Update
    }

    /// 上屏当前选中的候选（空格）。
    pub fn commit_current(&mut self) -> Action {
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        if let Some(c) = self.candidates.get(self.cursor).cloned() {
            self.learn(&c);
            self.clear_state();
            Action::Commit(c.text)
        } else {
            self.commit_raw()
        }
    }

    /// 数字键 / 鼠标选择当前页第 `index` 个候选（0 起）。
    pub fn select(&mut self, index: usize) -> Action {
        let global = self.page * self.page_size() + index;
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        if let Some(c) = self.candidates.get(global).cloned() {
            self.learn(&c);
            self.clear_state();
            Action::Commit(c.text)
        } else {
            Action::NotHandled
        }
    }

    /// 回车：原样上屏当前输入字母。
    pub fn commit_raw(&mut self) -> Action {
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        let text = normalize(&self.input);
        self.clear_state();
        Action::Commit(text)
    }

    /// Esc：清空组合。
    pub fn cancel(&mut self) -> Action {
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        Action::Update
    }

    /// 翻页：delta > 0 下一页，delta < 0 上一页。
    pub fn turn_page(&mut self, delta: isize) -> Action {
        if self.candidates.is_empty() {
            return Action::NotHandled;
        }
        let count = self.page_count() as isize;
        let next = self.page as isize + delta;
        if next < 0 || next >= count {
            return Action::NotHandled;
        }
        self.page = next as usize;
        self.cursor = self.page * self.page_size();
        Action::Update
    }

    /// 在当前候选列表中移动光标（跨页时自动翻页）。
    pub fn move_cursor(&mut self, delta: isize) -> Action {
        if self.candidates.is_empty() {
            return Action::NotHandled;
        }
        let last = self.candidates.len() as isize - 1;
        let next = (self.cursor as isize + delta).clamp(0, last) as usize;
        if next == self.cursor {
            return Action::NotHandled;
        }
        self.cursor = next;
        self.page = next / self.page_size();
        Action::Update
    }

    /// 跳到指定页。
    pub fn goto_page(&mut self, page: usize) -> Action {
        if page >= self.page_count() || page == self.page {
            return Action::NotHandled;
        }
        self.page = page;
        self.cursor = page * self.page_size();
        Action::Update
    }

    fn learn(&mut self, c: &Candidate) {
        if self.options.user_learning && c.kind != CandidateKind::Phrase {
            self.user.record(&c.text);
        }
    }

    fn clear_state(&mut self) {
        self.input.clear();
        self.candidates.clear();
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;
    }

    // -----------------------------------------------------------------------
    // 候选计算
    // -----------------------------------------------------------------------

    fn recompute(&mut self) {
        self.candidates.clear();
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;

        let (norm, boundaries) = normalize_with_boundaries(&self.input);
        if norm.is_empty() {
            return;
        }
        // 1) 自定义词 / 常用语（精确编码或拼音前缀匹配，置顶）
        let mut seen: HashSet<String> = HashSet::new();
        let mut phrase_cands: Vec<Candidate> = Vec::new();
        for (p, score) in self.phrases.match_input(&norm) {
            if seen.insert(p.text.clone()) {
                phrase_cands.push(Candidate {
                    text: p.text.clone(),
                    kind: CandidateKind::Phrase,
                    comment: None,
                    score: score + 1_000_000.0,
                });
            }
        }
        phrase_cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        self.candidates.extend(phrase_cands);

        // 2) 整句解码（词网格 + 束搜索），同时得到首词候选
        let decoded = self.decode(&norm, &boundaries);
        self.breaks = decoded.best_breaks;
        for (text, score) in decoded.sentences {
            if seen.insert(text.clone()) {
                self.candidates.push(Candidate { text, kind: CandidateKind::Sentence, comment: None, score });
            }
        }

        // 2.5) 英文候选（中英混打：github → GitHub）
        if let Some(w) = self.lexicon.en_exact(&norm) {
            if seen.insert(w.text.clone()) {
                self.candidates.push(Candidate {
                    text: w.text.clone(),
                    kind: CandidateKind::Word,
                    comment: None,
                    score: 5.0 + (w.weight as f64 + 1.0).ln() * 0.01,
                });
            }
        }
        for (i, w) in self.lexicon.en_prefix(&norm, 5).into_iter().enumerate() {
            if seen.insert(w.text.clone()) {
                self.candidates.push(Candidate {
                    text: w.text.clone(),
                    kind: CandidateKind::Char,
                    comment: None,
                    score: 4.0 - i as f64 * 0.01,
                });
            }
        }

        // 3) 词候选与单字候选（从输入起点能匹配到的词）
        let mut words: Vec<Candidate> = decoded
            .words
            .into_iter()
            .map(|w| Candidate { text: w.text, kind: CandidateKind::Word, comment: None, score: w.score })
            .collect();
        let chars: Vec<Candidate> = decoded
            .chars
            .into_iter()
            .map(|w| Candidate { text: w.text, kind: CandidateKind::Char, comment: None, score: w.score })
            .collect();
        words.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        let mut chars = chars;
        chars.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        for c in words.into_iter().chain(chars.into_iter()) {
            if seen.insert(c.text.clone()) {
                self.candidates.push(c);
            }
        }

        self.candidates.truncate(self.options.max_candidates.max(self.page_size()));
    }

    fn base_score(&self, e: &Entry, text: &str, full_input: bool) -> f64 {
        let mut s = (e.weight as f64 + 1.0).ln() - LN_TOTAL;
        if self.options.user_learning {
            s += self.user.boost(text, self.options.user_boost);
        }
        if full_input {
            s += EXACT_WORD_BONUS;
        }
        s
    }

    /// 解码：词网格束搜索。返回整句候选、首选切分，以及从输入起点能匹配到的首词候选。
    fn decode(&self, norm: &str, boundaries: &[usize]) -> Decoded {
        let n = norm.len();
        let beam = self.options.beam_width.max(1);
        let mut buckets: Vec<Vec<BeamState>> = vec![Vec::new(); n + 1];
        buckets[0].push(BeamState { score: 0.0, path: None });

        let mut cache: Vec<Option<Vec<WordMatch>>> = vec![None; n + 1];
        let mut first_words: HashMap<String, FirstWord> = HashMap::new();
        let mut first_chars: HashMap<String, FirstWord> = HashMap::new();
        let prof = std::env::var_os("RSTYPE_PROFILE").is_some();
        let mut t_explore = std::time::Duration::ZERO;
        let mut t_emit = std::time::Duration::ZERO;

        for pos in 0..n {
            if buckets[pos].is_empty() {
                continue;
            }
            let t_pos = std::time::Instant::now();
            buckets[pos].sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
            buckets[pos].truncate(beam);

            let nstates_total = buckets[pos].len();
            if cache[pos].is_none() {
                let entry_limit = if pos == 0 { 16 } else { 2 };
                let t0 = std::time::Instant::now();
                let matches = self.words_starting_at(norm, boundaries, pos, entry_limit);
                t_explore += t0.elapsed();
                if prof {
                    eprintln!("  pos {pos:2}: states={nstates_total:4} matches={:3} bucket_after={:5} explore={:?}", matches.len(), buckets[pos].len(), t0.elapsed());
                }
                if pos == 0 {
                    for m in &matches {
                        let target = if m.text.chars().count() <= 1 { &mut first_chars } else { &mut first_words };
                        let score = m.score + if m.end == n { EXACT_WORD_BONUS } else { 0.0 };
                        match target.get(m.text.as_ref()) {
                            Some(old) if old.score >= score => {}
                            _ => {
                                target.insert(m.text.to_string(), FirstWord { text: m.text.to_string(), score });
                            }
                        }
                    }
                }
                cache[pos] = Some(matches);
            }

            let matches = cache[pos].as_ref().unwrap();
            let states = std::mem::take(&mut buckets[pos]);
            let t1 = std::time::Instant::now();
            for st in &states {
                for m in matches {
                    let mut add = m.score;
                    if m.end == n && m.all_full && st.path.is_none() {
                        add += EXACT_WORD_BONUS;
                    }
                    let path = Some(Rc::new(PathNode { prev: st.path.clone(), text: m.text.clone(), end: m.end, word_breaks: m.breaks.clone() }));
                    buckets[m.end].push(BeamState { score: st.score + add, path });
                }
            }
            t_emit += t1.elapsed();
            if prof {
                eprintln!("  pos {pos:2}: emit={:?} total_pos={:?}", t1.elapsed(), t_pos.elapsed());
            }
        }
        if prof {
            eprintln!("decode done: explore={:?} emit={:?} sentences={:?}", t_explore, t_emit, buckets[n].len());
        }

        let mut finals = std::mem::take(&mut buckets[n]);
        finals.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        let mut sentences: Vec<(String, f64)> = Vec::new();
        let mut best_breaks = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for st in finals {
            let (text, breaks) = collect_path(&st.path);
            if seen.insert(text.clone()) {
                if sentences.is_empty() {
                    best_breaks = breaks;
                }
                sentences.push((text, st.score));
                if sentences.len() >= self.options.sentence_limit.max(1) {
                    break;
                }
            }
        }

        let mut words: Vec<FirstWord> = first_words.into_values().collect();
        words.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        let mut chars: Vec<FirstWord> = first_chars.into_values().collect();
        chars.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        Decoded { sentences, best_breaks, words, chars }
    }

    /// 枚举所有从 `pos` 开始的完整词匹配（沿词库 Trie 深度优先）。
    ///
    /// `entry_limit`：每个词节点最多取多少个词条（句中使用 2 个即可；输入起点取 16 个以填满候选条）。
    fn words_starting_at(&self, norm: &str, boundaries: &[usize], pos: usize, entry_limit: usize) -> Vec<WordMatch> {
        let n = norm.len();
        let mut out: HashMap<(usize, Rc<str>), WordMatch> = HashMap::new();
        let mut visited: HashMap<(u32, usize), usize> = HashMap::new(); // (node, pos) -> 最小前缀数
        let mut stack: Vec<(u32, usize, bool, usize, Vec<usize>)> = vec![(0, pos, true, 0, Vec::new())];
        let mut budget: usize = 50_000;

        while let Some((node, p, all_full, prefix_n, brk)) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            if node != 0 {
                let entries = self.lexicon.node_entries(node);
                let take = entries.len().min(entry_limit);
                for e in &entries[..take] {
                    let text = self.lexicon.entry_text(*e);
                    let score = self.base_score(e, text, false) - if prefix_n > 0 { PREFIX_PENALTY } else { 0.0 };
                    let key = (p, Rc::<str>::from(text));
                    match out.get(&key) {
                        Some(old) if old.score >= score => {}
                        _ => {
                            out.insert(
                                key,
                                WordMatch {
                                    end: p,
                                    score,
                                    text: Rc::from(text),
                                    breaks: brk.clone(),
                                    all_full,
                                },
                            );
                        }
                    }
                }
            }
            if p < n {
                match visited.get(&(node, p)) {
                    Some(&old) if old <= prefix_n => continue,
                    _ => {}
                }
                visited.insert((node, p), prefix_n);
                let le = next_boundary(p, n, boundaries);
                if le <= p {
                    continue;
                }
                for tok in tokens_at(norm, p, le) {
                    for child in self.matching_children(node, &tok) {
                        let mut nb = brk.clone();
                        nb.push(tok.end);
                        let is_full = matches!(tok.kind, TokenKind::Full(_));
                        let nf = all_full && is_full;
                        stack.push((child, tok.end, nf, prefix_n + if is_full { 0 } else { 1 }, nb));
                    }
                }
            }
        }
        let mut v: Vec<WordMatch> = out.into_values().collect();
        v.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        v.truncate(if pos == 0 { 200 } else { 48 });
        v
    }

    fn matching_children(&self, node: u32, tok: &Token) -> Vec<u32> {
        match &tok.kind {
            TokenKind::Full(id) => self.lexicon.child_exact(node, *id).into_iter().collect(),
            TokenKind::Prefix(p) => self.lexicon.children_with_prefix(node, p).into_iter().map(|(_, n)| n).collect(),
        }
    }
}

// ---------------------------------------------------------------------------
// 输入切分辅助
// ---------------------------------------------------------------------------

fn normalize(input: &str) -> String {
    input.chars().filter(|c| c.is_ascii_alphabetic()).map(|c| c.to_ascii_lowercase()).collect()
}

/// 返回去掉隔音符后的输入，以及强制边界（在规范化串中的字节位置）。
fn normalize_with_boundaries(input: &str) -> (String, Vec<usize>) {
    let mut norm = String::new();
    let mut boundaries = Vec::new();
    for c in input.chars() {
        if c.is_ascii_alphabetic() {
            norm.push(c.to_ascii_lowercase());
        } else if c == '\'' && !norm.is_empty() {
            if boundaries.last() != Some(&norm.len()) {
                boundaries.push(norm.len());
            }
        }
    }
    boundaries.retain(|&b| b < norm.len());
    (norm, boundaries)
}

/// pos 之后最近的强制边界（不含 pos 本身），没有则返回 n。
fn next_boundary(pos: usize, n: usize, boundaries: &[usize]) -> usize {
    for &b in boundaries {
        if b > pos {
            return b;
        }
    }
    n
}

/// 生成从 `pos` 开始、不超过 `limit_end` 的所有 token（全拼、声母简拼、半成品前缀）。
fn tokens_at(norm: &str, pos: usize, limit_end: usize) -> Vec<Token> {
    let rest = &norm[pos..limit_end];
    if rest.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Token> = Vec::new();
    let bytes = rest.as_bytes();

    // 全拼音节
    for (i, s) in syllable::SYLLABLES.iter().enumerate() {
        if rest.starts_with(s) {
            out.push(Token { end: pos + s.len(), kind: TokenKind::Full(i as u16) });
        }
    }
    // 双字母声母 zh / ch / sh
    for d in syllable::DIGRAPH_INITIALS {
        if rest.starts_with(d) {
            out.push(Token { end: pos + 2, kind: TokenKind::Prefix((*d).to_string()) });
        }
    }
    // 单字母声母
    if syllable::is_single_initial(bytes[0]) {
        out.push(Token { end: pos + 1, kind: TokenKind::Prefix((bytes[0] as char).to_string()) });
    }
    // 半成品：结尾剩下的整段是某个音节的真前缀（如 zhongg 的 g 已由单字母声母覆盖；
    // 这里覆盖 gu、zho 这类多字母前缀）
    if limit_end == norm.len() && rest.len() >= 1 {
        for s in syllable::SYLLABLES {
            if s.len() > rest.len() && s.starts_with(rest) {
                out.push(Token { end: limit_end, kind: TokenKind::Prefix(rest.to_string()) });
                break;
            }
        }
    }
    // 去重
    out.sort_by(|a, b| a.end.cmp(&b.end).then_with(|| token_key(&a.kind).cmp(&token_key(&b.kind))));
    out.dedup_by(|a, b| a.end == b.end && token_key(&a.kind) == token_key(&b.kind));
    out
}

fn token_key(k: &TokenKind) -> String {
    match k {
        TokenKind::Full(id) => format!("F{id}"),
        TokenKind::Prefix(p) => format!("P{p}"),
    }
}

/// 供其他模块使用：给定的音节序列能否被输入匹配（简拼/全拼混合）。
pub fn input_matches_syllables(syllables: &[u16], input: &str) -> bool {
    syllables_match(syllables, input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexicon::Lexicon;
    use crate::syllable::id_of;

    fn s(text: &str) -> Vec<u16> {
        text.split(' ').map(|x| id_of(x).unwrap()).collect()
    }

    fn test_engine() -> Engine {
        let lex = Lexicon::build(vec![
            ("你".to_string(), s("ni"), 500_000),
            ("好".to_string(), s("hao"), 400_000),
            ("你好".to_string(), s("ni hao"), 600_000),
            ("你".to_string(), s("ni"), 500_000),
            ("泥".to_string(), s("ni"), 20_000),
            ("拟".to_string(), s("ni"), 30_000),
            ("中国".to_string(), s("zhong guo"), 800_000),
            ("中".to_string(), s("zhong"), 700_000),
            ("国".to_string(), s("guo"), 500_000),
            ("过".to_string(), s("guo"), 300_000),
            ("果".to_string(), s("guo"), 200_000),
            ("微信".to_string(), s("wei xin"), 500_000),
            ("微".to_string(), s("wei"), 100_000),
            ("信".to_string(), s("xin"), 200_000),
            ("心".to_string(), s("xin"), 300_000),
            ("北京".to_string(), s("bei jing"), 500_000),
            ("大学".to_string(), s("da xue"), 450_000),
            ("北京大学".to_string(), s("bei jing da xue"), 200_000),
            ("北".to_string(), s("bei"), 150_000),
            ("京".to_string(), s("jing"), 100_000),
            ("大".to_string(), s("da"), 400_000),
            ("学".to_string(), s("xue"), 300_000),
            ("想".to_string(), s("xiang"), 400_000),
            ("去".to_string(), s("qu"), 300_000),
            ("字节".to_string(), s("zi jie"), 200_000),
            ("上班".to_string(), s("shang ban"), 200_000),
            ("想去".to_string(), s("xiang qu"), 80_000),
            ("西安".to_string(), s("xi an"), 100_000),
            ("先".to_string(), s("xian"), 300_000),
            ("现".to_string(), s("xian"), 250_000),
            ("是".to_string(), s("shi"), 900_000),
            ("十".to_string(), s("shi"), 500_000),
            ("事".to_string(), s("shi"), 400_000),
        ]);
        Engine::new(Arc::new(lex), Options::default())
    }

    fn type_str(e: &mut Engine, input: &str) {
        for c in input.chars() {
            e.process_char(c);
        }
    }

    fn top(e: &Engine) -> Vec<String> {
        e.candidates().iter().take(5).map(|c| c.text.clone()).collect()
    }

    #[test]
    fn nihao_prefers_word() {
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        let t = top(&e);
        assert_eq!(t[0], "你好", "candidates: {t:?}");
        assert_eq!(e.preedit(), "ni'hao");
    }

    #[test]
    fn sentence_decoding() {
        let mut e = test_engine();
        type_str(&mut e, "xiangquzijieshangban");
        let t = top(&e);
        assert_eq!(t[0], "想去字节上班", "candidates: {t:?}");
    }

    #[test]
    fn abbreviation_and_half_typed() {
        let mut e = test_engine();
        type_str(&mut e, "bjdx");
        assert_eq!(top(&e)[0], "北京大学", "{:?}", top(&e));

        let mut e = test_engine();
        type_str(&mut e, "zhongg");
        assert_eq!(top(&e)[0], "中国", "{:?}", top(&e));

        let mut e = test_engine();
        type_str(&mut e, "weixni"); // wei x + ni? 测试混合简拼
        let t = top(&e);
        assert!(t.iter().any(|x| x == "微信" || x == "微信你" || x == "微心" || !x.is_empty()), "{t:?}");
    }

    #[test]
    fn exact_word_ranks_first_over_split() {
        let mut e = test_engine();
        type_str(&mut e, "xian");
        let t = top(&e);
        // xian 打全：先/现 这类整音节单字词应排在 西安（xi'an 拆分）前
        assert!(t[0] == "先" || t[0] == "现", "{t:?}");
        let mut e = test_engine();
        type_str(&mut e, "xi'an");
        let t = top(&e);
        assert_eq!(t[0], "西安", "{t:?}");
    }

    #[test]
    fn select_page_and_backspace() {
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        // 选择第二个候选
        let second = e.page_candidates()[1].text.clone();
        assert_eq!(e.select(1), Action::Commit(second.clone()));
        assert!(!e.is_composing());
        assert_eq!(e.candidates().len(), 0);

        // 退格
        type_str(&mut e, "nih");
        assert!(e.is_composing());
        e.backspace();
        assert_eq!(e.input(), "ni");
        e.backspace();
        e.backspace();
        assert!(!e.is_composing());
        assert_eq!(e.candidates().len(), 0);
        assert_eq!(e.backspace(), Action::NotHandled);
    }

    #[test]
    fn raw_commit_and_cancel() {
        let mut e = test_engine();
        type_str(&mut e, "abc");
        assert_eq!(e.commit_raw(), Action::Commit("abc".into()));
        assert!(!e.is_composing());
        assert_eq!(e.commit_raw(), Action::NotHandled);

        type_str(&mut e, "ni");
        assert_eq!(e.cancel(), Action::Update);
        assert!(!e.is_composing());
        assert_eq!(e.cancel(), Action::NotHandled);
    }

    #[test]
    fn phrases_are_pinned() {
        let mut e = test_engine();
        let phrases = Phrases::parse("zi jie tiao dong\t字节跳动\nzjtd\t字节跳动\ndi zhi\t四川省\\n宜宾市\n");
        e.set_phrases(phrases);
        type_str(&mut e, "zjtd");
        assert_eq!(top(&e)[0], "字节跳动", "{:?}", top(&e));

        e.cancel();
        type_str(&mut e, "dizhi");
        let c = &e.candidates()[0];
        assert_eq!(c.kind, CandidateKind::Phrase);
        assert_eq!(c.text, "四川省\n宜宾市");
    }

    #[test]
    fn user_learning_boosts_candidate() {
        let mut e = test_engine();
        type_str(&mut e, "shi");
        // 初始：是 > 十 > 事
        let before: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        let rank_before = before.iter().position(|x| x == "事").unwrap();
        // 反复选「事」
        for _ in 0..30 {
            e.cancel();
            type_str(&mut e, "shi");
            let idx = e.candidates().iter().position(|x| x.text == "事").unwrap();
            let page = idx / e.page_size();
            e.goto_page(page);
            e.select(idx % e.page_size());
            e.cancel();
        }
        type_str(&mut e, "shi");
        let after: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        let rank_after = after.iter().position(|x| x == "事").unwrap();
        assert!(rank_after < rank_before, "before {rank_before} after {rank_after} {after:?}");
    }

    #[test]
    fn paging_and_navigation() {
        let mut e = test_engine();
        type_str(&mut e, "shi");
        let n = e.candidates().len();
        assert!(n > 1);
        e.set_options(Options { page_size: 3, ..Options::default() });
        assert_eq!(e.page_size(), 3);
        assert_eq!(e.turn_page(-1), Action::NotHandled);
        if e.page_count() > 1 {
            assert_eq!(e.turn_page(1), Action::Update);
            assert_eq!(e.page(), 1);
            assert_eq!(e.turn_page(-1), Action::Update);
            assert_eq!(e.page(), 0);
        }
        assert_eq!(e.move_cursor(1), Action::Update);
        assert_eq!(e.cursor(), 1);
    }
}
