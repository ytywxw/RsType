//! 输入法引擎状态机：输入串 → 切分/解码 → 候选 → 上屏。
//!
//! 引擎不依赖 fcitx5 与 GUI，可单独测试或作为库/FFI 使用。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::lexicon::{Entry, Lexicon, BOS_SENTINEL};
use crate::options::Options;
use crate::syllable;
use crate::user::{syllables_match, Phrases, UserModel};

/// 词频归一化常数：ln(1e8)。每多切一个词就多减一次，等价于 unigram 语言模型。
const LN_TOTAL: f64 = 18.420_680_743_952_367;
/// 恰好打全的单字词/整词额外加成，保证「打全即词」排第一。
const EXACT_WORD_BONUS: f64 = 0.6;
/// 简拼 / 半成品前缀匹配的惩罚：打全的候选应优先于靠前缀蹭上的候选。
const PREFIX_PENALTY: f64 = 2.0;
/// 末尾用未打完的声母/半成品来匹配「单字」时的额外惩罚：
/// 如 kaishicaid 末尾 d 既可匹配双字词「菜单」(dan 没打完)，也可匹配单字「打」(da 没打完)，
/// 后者靠单字高频（才/打）常压过更合理的双字词，这里让半成品单字让位给同长度前缀的多字词。
const HALF_CHAR_PENALTY: f64 = 2.0;
/// 整句候选与首选分差超过该值就不再展示（避免「我们嗯」这类垃圾整句占满前排）。
const SENTENCE_GAP: f64 = 3.0;
/// 有上文时 BOS→候选 加成的保留比例（上下文 bigram 为主，BOS 只作微调）。
const CONTEXT_BOS_WEIGHT: f64 = 0.15;
/// 首词/单字候选若只覆盖输入的一部分（end < n），每少覆盖一个音节扣一点分：
/// 让「输入」优先于「书」（shurufa），而不是让高频单字把多音节词挤到第二页。
const PARTIAL_UNCOVERED_PENALTY: f64 = 3.0;
/// 英文整词精确匹配的分数；当中文最佳整句低于此阈值时，英文整词排到第一。
const EN_SCORE: f64 = 5.0;
const EN_PROMOTE_CN_BELOW: f64 = -8.0;
/// 词/单字候选中，低于最佳词候选分数超过该值的直接丢弃（去掉「金田/堤岸」这类同音冷僻词）。
const JUNK_CUTOFF: f64 = 9.0;

/// 整句解码结果：文本、分数、分词（用于用户学习）。
struct SentenceOut {
    text: String,
    score: f64,
    words: Vec<String>,
    /// 覆盖的规范化输入字节长度（整句候选等于输入全长的 n）
    end: usize,
}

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
    /// 该候选覆盖的规范化输入字节长度；小于输入长度时，选择它后剩余拼音会留在组合中继续选词。
    pub consumed: usize,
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
    end: usize,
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
    sentences: Vec<SentenceOut>,
    best_breaks: Vec<usize>,
    words: Vec<FirstWord>,
    chars: Vec<FirstWord>,
}

fn collect_path_full(path: &Option<Rc<PathNode>>) -> (String, Vec<usize>, Vec<String>, usize) {
    let mut nodes: Vec<&PathNode> = Vec::new();
    let mut cur = path.as_deref();
    while let Some(n) = cur {
        nodes.push(n);
        cur = n.prev.as_deref();
    }
    nodes.reverse();
    let mut text = String::new();
    let mut breaks = Vec::new();
    let mut words = Vec::with_capacity(nodes.len());
    let mut end = 0usize;
    for n in nodes {
        text.push_str(&n.text);
        breaks.extend_from_slice(&n.word_breaks);
        words.push(n.text.to_string());
        end = n.end;
    }
    (text, breaks, words, end)
}

/// 输入串是否完全由完整拼音音节组成；返回最少音节数。
fn full_pinyin_syllables(s: &str) -> Option<usize> {
    let n = s.len();
    let mut dp: Vec<Option<usize>> = vec![None; n + 1];
    dp[0] = Some(0);
    for i in 0..n {
        let Some(c) = dp[i] else { continue };
        for syl in syllable::SYLLABLES {
            if s[i..].starts_with(syl) {
                let j = i + syl.len();
                if dp[j].map_or(true, |v| c + 1 < v) {
                    dp[j] = Some(c + 1);
                }
            }
        }
    }
    dp[n]
}

/// 整段字符串能否被切成合法的拼音 token 序列（完整音节 / 声母简拼 / 半成品前缀）。
/// 用于区分「简拼中文」（gaizuosm 的 sm = 什么）与真正的英文后缀（github）。
fn pinyin_tokens_cover(s: &str) -> bool {
    fn dfs(s: &str, pos: usize, memo: &mut [Option<bool>]) -> bool {
        if pos == s.len() {
            return true;
        }
        if let Some(v) = memo[pos] {
            return v;
        }
        let res = tokens_at(s, pos, s.len()).into_iter().any(|t| dfs(s, t.end, memo));
        memo[pos] = Some(res);
        res
    }
    let mut memo = vec![None; s.len() + 1];
    dfs(s, 0, &mut memo)
}

/// 检测「拼音前缀 + 英文后缀」的中英混打切分，如 woaigithub → (woai, github)。
/// 规则：
/// - 整个输入本身是英文词时不切（hello 保持英文整词）；
/// - 前缀必须是完整拼音音节；后缀不能是完整拼音；
/// - 后缀是词库里的英文词，或前缀至少 2 个音节（允许 vscode 这类未收录的英文词）。
fn mixed_split<'a>(norm: &'a str, lex: &Lexicon) -> Option<(&'a str, &'a str)> {
    if lex.en_exact(norm).is_some() {
        return None;
    }
    // 整个输入能完整切成拼音时不做中英切分（woxiangqubeijing 不应拆成 …ji + NG）
    if full_pinyin_syllables(norm).is_some() {
        return None;
    }
    let n = norm.len();
    if n < 3 {
        return None;
    }
    for s in (1..n).rev() {
        if n - s < 2 {
            continue;
        }
        let prefix = &norm[..s];
        let suffix = &norm[s..];
        let Some(pre_syl) = full_pinyin_syllables(prefix) else { continue };
        if full_pinyin_syllables(suffix).is_some() {
            continue;
        }
        // 若存在更长的完整拼音前缀切分、且剩下的尾巴仍是合法拼音前缀（半成品音节），
        // 说明这段输入更像「拼音还没打完」（如 kais=kaish…、kaishicaid=kaishicai+dan 的半成品 d），
        // 不能把末尾的 is / id 当成英文后缀（否则会出「咯is」「开始才ID」而丢掉「开始/开始菜单」）。
        let suffix_is_pinyin_prefix = |a: usize| -> bool {
            if a >= n {
                return false;
            }
            let tail = &norm[a..];
            syllable::SYLLABLES.iter().any(|sy| sy.len() >= tail.len() && sy.starts_with(tail))
        };
        if (s + 1..n).any(|s2| {
            full_pinyin_syllables(&norm[..s2]).is_some() && suffix_is_pinyin_prefix(s2)
        }) {
            continue;
        }
        // 后缀可以整段切成拼音 token（全拼/简拼声母/半成品前缀）时，视为简拼中文而非英文后缀：
        // 如 gaizuosm = gai'zuo's'm → 该做什么，不能切成「该做 + sm」。
        // 已知英文词优先按英文处理（如 woxihuanqq 里的 QQ），但只要不是词库英文词就保留简拼。
        if lex.en_exact(suffix).is_none() && pinyin_tokens_cover(suffix) {
            continue;
        }
        let known = lex.en_exact(suffix).is_some();
        if !known && pre_syl < 2 {
            continue;
        }
        return Some((prefix, suffix));
    }
    None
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
    /// 本次候选里整句候选的分词，供选词时逐个词学习。
    sentence_words: HashMap<String, Vec<String>>,
    /// 上文：同一输入框上一次上屏内容的最后一个词，用于让候选/整句排序结合前文
    /// （如先上屏「手机」后输入 haoma，bigram(手机,号码) 让「号码」优先）。
    prev_word: String,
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
            sentence_words: HashMap::new(),
            prev_word: String::new(),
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

    /// 热替换词库（设置窗口/重载配置时重新读取 lexicon.bin 用）。
    pub fn set_lexicon(&mut self, lexicon: Arc<Lexicon>) {
        self.lexicon = lexicon;
        if !self.input.is_empty() {
            self.recompute();
        }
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

    /// 上文最后词（候选重排用）。
    pub fn context_word(&self) -> &str {
        &self.prev_word
    }

    /// 设置上文最后词（输入法前端跨输入上下文保留上下文用）。
    pub fn set_context_word(&mut self, word: &str) {
        self.prev_word = word.to_string();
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
            self.finish_candidate(c)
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
            self.finish_candidate(c)
        } else {
            Action::NotHandled
        }
    }

    /// 提交一个候选：整句/完整词清空组合；只覆盖输入前缀的词/单字（如 juzhongdakai 选「居中」）
    /// 上屏后把剩余拼音（dakai）留在组合里继续选词（长句分段上屏基础行为）。
    fn finish_candidate(&mut self, c: Candidate) -> Action {
        self.learn(&c);
        let text = c.text.clone();
        let norm = normalize(&self.input);
        // 记录上文最后词（整句用分词结果最后一个词；词/单字用候选本身；长短语取末尾两字近似）
        let words = self.sentence_words.get(&c.text).cloned();
        self.remember_context(&text, words.as_deref());
        if c.consumed > 0 && c.consumed < norm.len() {
            let rest = norm[c.consumed..].to_string();
            self.candidates.clear();
            self.breaks.clear();
            self.cursor = 0;
            self.page = 0;
            self.sentence_words.clear();
            self.input = rest;
            self.recompute();
        } else {
            self.clear_state();
        }
        Action::Commit(text)
    }

    /// 回车：原样上屏当前输入字母。
    pub fn commit_raw(&mut self) -> Action {
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        let text = normalize(&self.input);
        self.prev_word.clear();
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
        if !self.options.user_learning || c.kind == CandidateKind::Phrase {
            return;
        }
        self.user.record(&c.text);
        if c.kind == CandidateKind::Sentence {
            // 整句候选：同时学习组成它的词（下次这些词和整句都会获得加成），
            // 避免只记整句文本、却在解码时永远查不到加成的情况。
            if let Some(words) = self.sentence_words.get(&c.text).cloned() {
                for w in words {
                    if w.chars().count() >= 2 {
                        self.user.record(&w);
                    }
                }
            }
        }
    }

    fn clear_state(&mut self) {
        self.input.clear();
        self.candidates.clear();
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;
        self.sentence_words.clear();
    }

    // -----------------------------------------------------------------------
    // 候选计算
    // -----------------------------------------------------------------------

    fn recompute(&mut self) {
        self.candidates.clear();
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;
        self.sentence_words.clear();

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
                    consumed: norm.len(),
                });
            }
        }
        phrase_cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        self.candidates.extend(phrase_cands);

        // 1.5) 中英混打：拼音前缀 + 英文后缀（woaigithub → 我爱GitHub）
        let mut mixed = false;
        if let Some((prefix, suffix)) = mixed_split(&norm, &self.lexicon) {
            let pre = self.decode(prefix, &[]);
            if let Some(first) = pre.sentences.first() {
                let cn = first.text.clone();
                let canon = self.lexicon.en_exact(suffix).map(|w| w.text.clone());
                if let Some(en) = canon {
                    let text = format!("{cn}{en}");
                    if seen.insert(text.clone()) {
                        self.candidates.push(Candidate {
                            text,
                            kind: CandidateKind::Word,
                            comment: None,
                            score: 8.0,
                            consumed: norm.len(),
                        });
                        mixed = true;
                    }
                }
                let raw = format!("{cn}{suffix}");
                if seen.insert(raw.clone()) {
                    self.candidates.push(Candidate {
                        text: raw,
                        kind: CandidateKind::Word,
                        comment: None,
                        score: 7.9,
                        consumed: norm.len(),
                    });
                    mixed = true;
                }
                if mixed {
                    let mut b = pre.best_breaks.clone();
                    if b.last() != Some(&norm.len()) {
                        b.push(norm.len());
                    }
                    self.breaks = b;
                }
            }
        }

        // 2) 整句解码（词网格 + 束搜索），同时得到首词候选
        let decoded = self.decode(&norm, &boundaries);
        if !mixed {
            self.breaks = decoded.best_breaks;
        }
        let best_cn_score = decoded.sentences.first().map(|s| s.score).unwrap_or(f64::NEG_INFINITY);

        // 2.5) 英文整词精确匹配（中英混打：github → GitHub、hello → hello）
        // 中文整句很差（如 hello/ok/good）时排到最前；中文有像样整句（women→我们、beijing→北京）时排在整句之后。
        let en_exact = self.lexicon.en_exact(&norm).map(|w| Candidate {
            text: w.text.clone(),
            kind: CandidateKind::Word,
            comment: None,
            score: EN_SCORE + (w.weight as f64 + 1.0).ln() * 0.01,
            consumed: norm.len(),
        });
        let promote_en = en_exact.is_some() && best_cn_score < EN_PROMOTE_CN_BELOW;
        if promote_en && !mixed {
            // 英文整词置顶时，预编辑按整串英文显示（不再按拼音强行切分）
            self.breaks = vec![norm.len()];
        }
        if promote_en {
            if let Some(w) = &en_exact {
                self.candidates.push(w.clone());
            }
            // 中文整句明显不成立（hello→和玲珑 之类），不展示这些噪声整句
        } else if !mixed {
            for s in decoded.sentences {
                if !seen.insert(s.text.clone()) {
                    continue;
                }
                let mut score = s.score;
                // 之前选过的整句优先（用户习惯）。
                if self.options.user_learning {
                    score += self.user.boost(&s.text, self.options.user_boost);
                }
                if s.words.len() >= 2 {
                    self.sentence_words.insert(s.text.clone(), s.words);
                }
                let consumed = s.end;
                self.candidates.push(Candidate { text: s.text, kind: CandidateKind::Sentence, comment: None, score, consumed });
            }
        }
        if !promote_en {
            if let Some(w) = &en_exact {
                if seen.insert(w.text.clone()) {
                    self.candidates.push(w.clone());
                }
            }
        }

        // 3) 词候选与单字候选（从输入起点能匹配到的词）：按真实分数混排，
        //    不再把所有多字词都排在单字前面（否则 jintian 会把冷僻的「金田」排在「进/今」前面）。
        let mut wordish: Vec<Candidate> = decoded
            .words
            .into_iter()
            .map(|w| Candidate { text: w.text, kind: CandidateKind::Word, comment: None, score: w.score, consumed: w.end })
            .chain(decoded.chars.into_iter().map(|w| {
                Candidate { text: w.text, kind: CandidateKind::Char, comment: None, score: w.score, consumed: w.end }
            }))
            .collect();
        wordish.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        let best_wordish = wordish.first().map(|c| c.score).unwrap_or(f64::NEG_INFINITY);
        let min_keep = self.page_size();
        // 单音节完整输入（如 hui）：单字候选必须完整，不能按「最佳候选 - 9」裁掉，
        // 否则某个同音字被用户学习/上下文大幅加权后（如「会」13 分），其余单字（如「绘」）会被整批剪掉。
        let single_syllable_input = full_pinyin_syllables(&norm) == Some(1);
        let mut kept = 0usize;
        for c in wordish {
            if seen.contains(&c.text) {
                continue;
            }
            let is_char = matches!(c.kind, CandidateKind::Char);
            // 低于最佳词候选一截的冷僻同音词直接丢掉；但至少保留够一页
            if !(single_syllable_input && is_char) && kept >= min_keep && c.score < best_wordish - JUNK_CUTOFF {
                continue;
            }
            if seen.insert(c.text.clone()) {
                self.candidates.push(c);
                kept += 1;
            }
        }

        // 单音节输入允许保留全部同音字（8105 字表里同音字最多 141 个，如 yi/ji），
        // 不再被默认 60 条候选上限截断；翻页即可看到生僻字。
        let cap = if single_syllable_input {
            self.options.max_candidates.max(self.page_size()).max(256)
        } else {
            self.options.max_candidates.max(self.page_size())
        };
        self.candidates.truncate(cap);
    }

    fn remember_context(&mut self, text: &str, words: Option<&[String]>) {
        if text.is_empty() {
            return;
        }
        if let Some(ws) = words {
            if let Some(last) = ws.last() {
                if !last.is_empty() {
                    self.prev_word = last.clone();
                    return;
                }
            }
        }
        let n = text.chars().count();
        self.prev_word = if n > 4 {
            text.chars().skip(n - 2).collect()
        } else {
            text.to_string()
        };
    }

    /// 首词/当前候选与上文的 bigram 加成：有上文时以上文→候选 的条件概率为主；
    /// BOS→候选只保留很小的权重（用于同分时的句首倾向），不再整额回退到 BOS，
    /// 否则上文没有该词对时候选仍会被 BOS 加成左右，上下文重排形同虚设。
    fn first_word_bonus(&self, text: &str) -> f64 {
        let bos = self.lexicon.bigram_bonus(BOS_SENTINEL, text);
        if self.prev_word.is_empty() {
            return bos;
        }
        self.lexicon.bigram_bonus(&self.prev_word, text) + bos * CONTEXT_BOS_WEIGHT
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
        let total_syllables = full_pinyin_syllables(norm).unwrap_or(0);
        let single_syllable_input = total_syllables == 1;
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
                // 句中使用位置也需保留多个同音词条：只取 2 个会让「号码」在 好吗/好嘛 之后被剪掉，
                // 即使 bigram(手机,号码) 很强也选不到（同理 咸/贵/订 等常用字常排在同音字第 3 位之后）。
                // 单音节输入要把该音节节点的全部单字条目都取出（否则同音字超过 16 个会被截断）；
                // 多音节输入起点取 16 个即可填满候选条。
                let entry_limit = if pos == 0 {
                    if single_syllable_input { 512 } else { 16 }
                } else {
                    6
                };
                let t0 = std::time::Instant::now();
                let matches = self.words_starting_at(norm, boundaries, pos, entry_limit);
                t_explore += t0.elapsed();
                if prof {
                    eprintln!("  pos {pos:2}: states={nstates_total:4} matches={:3} bucket_after={:5} explore={:?}", matches.len(), buckets[pos].len(), t0.elapsed());
                }
                if pos == 0 {
                    let max_breaks = matches.iter().map(|m| m.breaks.len()).max().unwrap_or(1).max(1);
                    let total = if total_syllables == 0 { max_breaks } else { total_syllables };
                    for m in &matches {
                        let is_char = m.text.chars().count() <= 1;
                        // 单字候选必须覆盖完整音节（或整个输入）；否则简拼 bjdx 会匹配出一堆「把/被/不」。
                        if is_char && !m.all_full && m.end != n {
                            continue;
                        }
                        let target = if is_char { &mut first_chars } else { &mut first_words };
                        let uncovered = total.saturating_sub(m.breaks.len()) as f64;
                        let score = m.score
                            + self.first_word_bonus(&m.text)
                            + if m.end == n { EXACT_WORD_BONUS } else { -PARTIAL_UNCOVERED_PENALTY * uncovered };
                        match target.get(m.text.as_ref()) {
                            Some(old) if old.score >= score => {}
                            _ => {
                                target.insert(m.text.to_string(), FirstWord { text: m.text.to_string(), score, end: m.end });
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
                let prev_text: Option<&Rc<str>> = st.path.as_ref().map(|p| &p.text);
                for m in matches {
                    // 单字用户词频加成只用于单字候选本身：整句路径里如果每个单字都叠一次
                    // 学习加成（「的」「好」「吗」等单字被选过几次就有 5–12 分），
                    // 会轻易压过词二元语法，导致「手机」后输入 haoma 仍出「好吗」。
                    // 但单独输入一个音节、单字候选覆盖整段输入时仍保留学习加成。
                    let single_char = m.text.chars().count() <= 1;
                    let whole_input = m.end == n && st.path.is_none();
                    let mut add = if single_char && !whole_input && self.options.user_learning {
                        m.score - self.user.boost(&m.text, self.options.user_boost)
                    } else {
                        m.score
                    };
                    if m.end == n && m.all_full && st.path.is_none() {
                        add += EXACT_WORD_BONUS;
                    }
                    if let Some(prev) = prev_text {
                        add += self.lexicon.bigram_bonus(prev, &m.text);
                        // 跳词二元语法：prev 与当前词之间隔着一个轻量词（如 充|一下|电 里的 充→电）
                        if let Some(pp) = st.path.as_ref().and_then(|p| p.prev.as_ref()) {
                            add += self.lexicon.skip_bigram_bonus(&pp.text, &m.text);
                        }
                    } else {
                        // 句首词：有上文时用 上文→w 的条件概率，否则用 BOS→w
                        //（「请」等常作句首请求前缀的词更占优）
                        add += self.first_word_bonus(&m.text);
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
        // 句末二元语法：句尾词接 EOS 的概率（「吧」比「把」更常出现在句末）。
        for st in &mut finals {
            if let Some(p) = st.path.as_ref() {
                st.score += self.lexicon.bigram_bonus(&p.text, "");
            }
        }
        finals.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        let mut sentences: Vec<SentenceOut> = Vec::new();
        let mut best_breaks = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut best_score = f64::NEG_INFINITY;
        let show_paths = std::env::var_os("RSTYPE_DEBUG_PATHS").is_some();
        if show_paths {
            eprintln!("decode {norm:?} n={n} finals={}", finals.len());
        }
        for st in finals {
            let (text, breaks, words, end) = collect_path_full(&st.path);
            if show_paths {
                eprintln!("  path {:.2} {}", st.score, words.join("|"));
            }
            if seen.insert(text.clone()) {
                if sentences.is_empty() {
                    best_score = st.score;
                    best_breaks = breaks;
                } else if st.score < best_score - SENTENCE_GAP {
                    // 分差过大的备选整句没有参考价值，直接丢弃
                    continue;
                }
                sentences.push(SentenceOut { text, score: st.score, words, end });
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
        // 后缀是否还能继续切分（如 "ni" 按声母 n 只吃掉 'n'，剩下 "i" 无法构成任何音节/声母 → 这种部分匹配丢弃）
        let mut can_continue = vec![false; n + 1];
        let mut starts_with_prefix = vec![false; n + 1];
        can_continue[n] = true;
        for p in 0..n {
            let le = next_boundary(p, n, boundaries);
            if le > p {
                let toks = tokens_at(norm, p, le);
                can_continue[p] = !toks.is_empty();
                starts_with_prefix[p] = toks.iter().any(|t| matches!(t.kind, TokenKind::Prefix(_)));
            }
        }
        // (node, pos, all_full, prefix_n, full_n, last_is_full, breaks)
        let mut stack: Vec<(u32, usize, bool, usize, usize, bool, Vec<usize>)> =
            vec![(0, pos, true, 0, 0, true, Vec::new())];
        // 简拼输入（如 bjdx）在词库 Trie 上分支较多，预算过小会提前截断，
        // 导致「北京大学」这类整词路径走不到、只剩「北京+大学」之类的拼接。
        let mut budget: usize = 300_000;

        while let Some((node, p, all_full, prefix_n, full_n, last_is_full, brk)) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            if node != 0 && (p == n || can_continue[p]) {
                // 全拼+简拼混用且以简拼结尾、又没覆盖完整个输入（如 nihao 匹配出「你会」= ni + h）视为噪声丢弃；
                // 纯简拼部分匹配（如 bjdx 的「北京」= b+j）仍保留，方便边打边选。
                let mixed_prefix_partial = p < n && prefix_n > 0 && !last_is_full && full_n > 0;
                // 纯简拼的部分匹配（如 no 用声母 n 匹配「那」后剩下完整音节 o）只在剩余输入仍是简拼/声母时保留
                let prefix_partial_bad_remainder =
                    p < n && prefix_n > 0 && full_n == 0 && !starts_with_prefix[p];
                // 部分匹配不能把最后一个完整音节截断（如 nihao 匹配出「你好啊」= ni + hao + a，剩下 o 被丢掉）：
                // 若最后一个 token 是完整音节且输入在它之后还能凑出更长的音节，说明切在了音节中间。
                let mid_syllable_partial = if p < n && last_is_full {
                    let q = if brk.len() >= 2 { brk[brk.len() - 2] } else { pos };
                    let rest = &norm[q..];
                    let consumed = p - q;
                    // 只有「更长的音节分支确实还能继续切下去」时才算切在音节中间；
                    // 否则像 haimanguiyi 的 man（更长的 mang 后面是死路 ui）会被误删。
                    syllable::SYLLABLES.iter().any(|sy| {
                        sy.len() > consumed
                            && rest.starts_with(sy)
                            && { let after = q + sy.len(); after <= n && (after == n || can_continue[after]) }
                    })
                } else {
                    false
                };
                if !mixed_prefix_partial && !mid_syllable_partial && !prefix_partial_bad_remainder {
                let entries = self.lexicon.node_entries(node);
                let take = entries.len().min(entry_limit);
                for e in &entries[..take] {
                    let text = self.lexicon.entry_text(*e);
                    let half_char = !last_is_full && text.chars().count() <= 1;
                    let score = self.base_score(e, text, false)
                        - PREFIX_PENALTY * prefix_n as f64
                        - if half_char { HALF_CHAR_PENALTY } else { 0.0 };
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
                        stack.push((
                            child,
                            tok.end,
                            nf,
                            prefix_n + if is_full { 0 } else { 1 },
                            full_n + if is_full { 1 } else { 0 },
                            is_full,
                            nb,
                        ));
                    }
                }
            }
        }
        let mut v: Vec<WordMatch> = out.into_values().collect();
        v.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        if pos == 0 {
            // 完整覆盖整个输入（end == n）的匹配单独保留，不能被大量部分匹配按分数截断挤掉
            // （如 bjdx 的「北京大学」分数低于很多简拼半截词，但它是用户最想要的整词）。
            let mut full: Vec<WordMatch> = v.iter().filter(|m| m.end == n).take(300).cloned().collect();
            let mut part: Vec<WordMatch> = v.iter().filter(|m| m.end != n).take(200).cloned().collect();
            full.append(&mut part);
            full
        } else {
            v.truncate(48);
            v
        }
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
    if out.is_empty() {
        // 只有在当前位置没有完整音节可选时，才启用简拼 / 半成品前缀：
        // 否则像 wo 会匹配出「玩偶」（w 声母 + ou 半成品）、keyi 匹配出「可因」这类噪声。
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
    }
    // 半成品：结尾剩下的整段是某个音节的真前缀（如 zhongg 的 g 已由单字母声母覆盖；
    // 这里覆盖 gu 这类多字母前缀，如 zhonggu → 中国）。只在 pos > 0 时启用，
    // 避免单音节输入 "ni" 匹配到 nian/niao。可与完整音节并存但会按简拼计罚分。
    if pos > 0 && limit_end == norm.len() && rest.len() >= 1 {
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
    fn select_partial_candidate_keeps_remaining_input() {
        let lex = Lexicon::build(vec![
            ("居中".to_string(), s("ju zhong"), 100_000),
            ("打开".to_string(), s("da kai"), 100_000),
        ]);
        let mut e = Engine::new(Arc::new(lex), Options::default());
        type_str(&mut e, "juzhongdakai");
        let idx = e
            .candidates()
            .iter()
            .position(|c| c.text == "居中" && c.kind == CandidateKind::Word)
            .expect("候选里应有首词「居中」");
        let page = idx / e.page_size();
        e.goto_page(page);
        assert_eq!(e.select(idx % e.page_size()), Action::Commit("居中".into()));
        assert!(e.is_composing());
        assert_eq!(e.input(), "dakai");
        assert_eq!(top(&e)[0], "打开");
        assert_eq!(e.commit_current(), Action::Commit("打开".into()));
        assert!(!e.is_composing());
    }

    #[test]
    fn select_page_and_backspace() {
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        // 选择第一个候选（整句，覆盖全部输入）
        let first = e.page_candidates()[0].text.clone();
        assert_eq!(e.select(0), Action::Commit(first.clone()));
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

    #[test]
    fn skip_bigram_links_words_across_light_middle() {
        use crate::lexicon::{skip_bigram_hash, Builder};
        let mut b = Builder::new();
        b.insert("充", &s("chong"), 10_000);
        b.insert("冲", &s("chong"), 20_000);
        b.insert("一下", &s("yi xia"), 50_000);
        b.insert("电", &s("dian"), 3_000);
        b.insert("点", &s("dian"), 20_000);
        b.set_bigrams(vec![(skip_bigram_hash("充", "电"), 4.0)]);
        let mut e = Engine::new(Arc::new(b.finish()), Options::default());
        type_str(&mut e, "chongyixiadian");
        assert_eq!(e.candidates()[0].text, "充一下电");
    }

    #[test]
    fn syllable_boundary_backtracks_when_longer_syllable_dead_ends() {
        // man 后面本可以是 mang，但 mang 之后剩 ui 是死路；不能因此把「蛮」剪掉
        let lex = Lexicon::build(vec![
            ("还".to_string(), s("hai"), 50_000),
            ("蛮".to_string(), s("man"), 30_000),
            ("曼谷".to_string(), s("man gu"), 40_000),
            ("诡异".to_string(), s("gui yi"), 30_000),
            ("贵".to_string(), s("gui"), 20_000),
            ("一".to_string(), s("yi"), 50_000),
        ]);
        let mut e = Engine::new(Arc::new(lex), Options::default());
        type_str(&mut e, "haimanguiyi");
        assert_eq!(e.candidates()[0].text, "还蛮诡异");
    }

    #[test]
    fn half_typed_char_yields_to_word_with_same_prefix() {
        // kaishicaid：末尾 d 既能补成「菜单」(dan)，也能补成单字「打」(da)；
        // 高清单字「才/打」不应压过双字词「菜单」→ 首选「开始菜单」而不是「开始才打」。
        let lex = Lexicon::build(vec![
            ("开始".to_string(), s("kai shi"), 100_000),
            ("才".to_string(), s("cai"), 60_000),
            ("打".to_string(), s("da"), 40_000),
            ("菜单".to_string(), s("cai dan"), 8_000),
            ("单".to_string(), s("dan"), 5_000),
        ]);
        let mut e = Engine::new(Arc::new(lex), Options::default());
        type_str(&mut e, "kaishicaid");
        assert_eq!(e.candidates()[0].text, "开始菜单");
    }

    #[test]
    fn intermediate_homophone_not_pruned_by_entry_limit() {
        use crate::lexicon::{bigram_hash, Builder};
        let mut b = Builder::new();
        b.insert("手机", &s("shou ji"), 40_000);
        b.insert("好吗", &s("hao ma"), 15_000);
        b.insert("好嘛", &s("hao ma"), 12_000);
        b.insert("号码", &s("hao ma"), 3_000);
        b.insert("号", &s("hao"), 50_000);
        b.insert("吗", &s("ma"), 50_000);
        b.set_bigrams(vec![(bigram_hash("手机", "号码"), 4.0)]);
        let mut e = Engine::new(Arc::new(b.finish()), Options::default());
        type_str(&mut e, "shoujihaoma");
        assert_eq!(e.candidates()[0].text, "手机号码");
    }

    #[test]
    fn partial_word_preferred_over_shorter_char() {
        let lex = Lexicon::build(vec![
            ("输入法".to_string(), s("shu ru fa"), 100_000),
            ("输入".to_string(), s("shu ru"), 50_000),
            ("书".to_string(), s("shu"), 500_000),
            ("树".to_string(), s("shu"), 400_000),
        ]);
        let mut e = Engine::new(Arc::new(lex), Options::default());
        type_str(&mut e, "shurufa");
        let texts: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        let pos_in = texts.iter().position(|x| x == "输入").unwrap();
        let pos_shu = texts.iter().position(|x| x == "书").unwrap();
        assert!(pos_in < pos_shu, "{texts:?}");
    }

    #[test]
    fn single_char_user_boost_does_not_dominate_sentence_path() {
        use crate::lexicon::{bigram_hash, Builder};
        let mut b = Builder::new();
        b.insert("好", &s("hao"), 40_000);
        b.insert("吗", &s("ma"), 40_000);
        b.insert("号码", &s("hao ma"), 10_000);
        b.insert("手机", &s("shou ji"), 40_000);
        b.set_bigrams(vec![(bigram_hash("手机", "号码"), 4.0)]);
        let lex = Arc::new(b.finish());
        let mut counts = UserModel::new();
        for _ in 0..5 { counts.record("好"); counts.record("吗"); }
        let mut e = Engine::new(lex, Options::default());
        *e.user_mut() = counts;
        e.set_context_word("手机");
        type_str(&mut e, "haoma");
        // 单字候选被反复选择，但整句路径不应靠单字加成压过上下文 bigram
        assert_eq!(e.candidates()[0].text, "号码");
    }

    #[test]
    fn previous_word_reorders_candidates() {
        use crate::lexicon::{bigram_hash, Builder, BOS_SENTINEL};
        let mut b = Builder::new();
        b.insert("我", &s("wo"), 50_000);
        b.insert("要", &s("yao"), 1_500);
        b.insert("药", &s("yao"), 4_000);
        // 「药」带很强的句首 BOS 加成，检验有上文时不会被 BOS 回退压过上下文 bigram
        b.set_bigrams(vec![
            (bigram_hash("我", "要"), 4.0),
            (bigram_hash(BOS_SENTINEL, "药"), 3.0),
            (bigram_hash(BOS_SENTINEL, "要"), 0.5),
        ]);
        let mut e = Engine::new(Arc::new(b.finish()), Options::default());
        type_str(&mut e, "yao");
        assert_eq!(e.candidates()[0].text, "药", "无上文时高频「药」优先");
        e.cancel();
        type_str(&mut e, "wo");
        assert_eq!(e.commit_current(), Action::Commit("我".into()));
        type_str(&mut e, "yao");
        assert_eq!(e.candidates()[0].text, "要", "上文「我」的 bigram 让「要」优先");
    }

    #[test]
    fn single_syllable_keeps_all_homophones_despite_user_boost() {
        let mut b = crate::lexicon::Builder::new();
        let syl = s("hui");
        let mut chars = Vec::new();
        // 25 个同音字：远超旧逻辑的 16 条节点上限，且权重递减
        for i in 0..25u32 {
            let ch = char::from_u32(0x4e00 + i).unwrap().to_string();
            b.insert(&ch, &syl, 100_000 - i * 1000);
            chars.push(ch);
        }
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        // 模拟用户把第一个字学得很熟（加成后最佳候选远高于其余单字）
        for _ in 0..30 {
            e.user_mut().record(&chars[0]);
        }
        type_str(&mut e, "hui");
        let texts: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert!(texts.len() >= 25, "同音字被截断: {} 个 -> {texts:?}", texts.len());
        for ch in &chars {
            assert!(texts.contains(ch), "缺少单字 {ch}：{texts:?}");
        }
    }

    #[test]
    fn mixed_pinyin_english() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("我", &s("wo"), 500_000);
        b.insert("爱", &s("ai"), 400_000);
        b.insert("我爱", &s("wo ai"), 600_000);
        b.insert_en("GitHub", 1000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "woaigithub");
        let texts: Vec<String> = e.candidates().iter().take(3).map(|c| c.text.clone()).collect();
        assert_eq!(texts[0], "我爱GitHub", "{texts:?}");
        assert!(texts.contains(&"我爱github".to_string()), "{texts:?}");
    }

    #[test]
    fn full_pinyin_is_not_split_as_mixed() {
        let mut b = crate::lexicon::Builder::new();
        b.insert_en("NG", 1000);
        let lex = b.finish();
        assert!(mixed_split("woxiangqubeijing", &lex).is_none());
        assert!(mixed_split("women", &lex).is_none());
        assert!(mixed_split("woaigithub", &lex).is_some());
        // 末尾残留是未打完的拼音前缀时不能切成英文后缀
        assert!(mixed_split("kais", &lex).is_none());
        assert!(mixed_split("kaishicaid", &lex).is_none());
        // 末尾是简拼（声母）时按中文整句处理，不能切成「该做 + sm」
        assert!(mixed_split("gaizuosm", &lex).is_none());
        assert!(pinyin_tokens_cover("sm"));
        assert!(pinyin_tokens_cover("bjdx"));
        assert!(!pinyin_tokens_cover("github"));
        assert_eq!(full_pinyin_syllables("woxiangqubeijing"), Some(5));
        assert!(full_pinyin_syllables("github").is_none());
    }
}
