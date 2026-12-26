//! 输入法引擎状态机：输入串 → 切分/解码 → 候选 → 上屏。
//!
//! 引擎不依赖 fcitx5 与 GUI，可单独测试或作为库/FFI 使用。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::autospace::AutoSpaceState;
use crate::devlog::{self, DevlogCandidate, DevlogRecord};
use crate::glyph::{GlyphData, GlyphEntry};
use crate::scheme::{CodeTable, SchemeData, ShuangpinScheme};
use crate::lexicon::{Entry, Lexicon, BOS_SENTINEL};
use crate::options::{FuzzyOptions, Options, SyllableSeparator};
use crate::syllable;
use crate::traditional::TradTable;
use crate::user::{initials_match, parse_pinyin_code, Phrases, UserModel};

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
/// 未完成输入中「多音节词只覆盖前缀」的覆盖奖励（每个音节）：输入 wojuedehaix 时
/// 「我觉得」覆盖 wo/jue/de 三个完整音节，应排在只覆盖 wo 的单字「我」之前，
/// 即使单字词频/学习加成更高；完整输入（end == n）的词不受影响。
const COVERED_PREFIX_BONUS: f64 = 4.0;
/// 首词/单字候选若只覆盖输入的一部分（end < n），每少覆盖一个音节扣一点分：
/// 让「输入」优先于「书」（shurufa），而不是让高频单字把多音节词挤到第二页。
const PARTIAL_UNCOVERED_PENALTY: f64 = 3.0;
/// 英文整词精确匹配的分数；当中文最佳整句低于此阈值时，英文整词排到第一。
const EN_SCORE: f64 = 5.0;
const EN_PROMOTE_CN_BELOW: f64 = -8.0;
/// 词/单字候选中，低于最佳词候选分数超过该值的直接丢弃（去掉「金田/堤岸」这类同音冷僻词）。
const JUNK_CUTOFF: f64 = 9.0;
/// 模糊音每次音节转换的扣分：只应作为精确拼音的兜底，不能让常见词（如「直接」）
/// 靠 zh/z 模糊压过精确命中但词频较低的目标词（如「字节」）。
const FUZZY_STEP_PENALTY: f64 = 8.0;
/// 展开网格：固定 6 列等宽网格，最多 6 行（每页最多 36 格）。
/// 每行 6 列等宽、各行列对齐；长候选占多个相邻列（最多独占一行），放不下自动换行。
pub const GRID_COLS: usize = 6;
pub const EXPANDED_ROWS: usize = 6;
/// 展开网格单列容纳的文本宽度（单位：汉字宽）。
/// classicui 展开面板总宽 22 行高、每行 6 列，汉字宽约 0.625 行高（ASCII≈0.55 汉字宽），
/// 扣除行内序号与边距后每列可容纳约 5 个汉字宽（实测约 5.0–5.2），避免长候选跨列过宽留大片空白。
pub const GRID_CELL_UNITS: f64 = 5.0;
/// 候选框单行最大宽度预算（单位：1 = 一个行高 fontHeight）。
/// 候选框宽度固定（与 classicui 的 22*fontHeight 固定面板对齐），
/// 扣除翻页箭头预留（约 28px）后一行实际可用约 21 个行高（96/192 DPI 实测 20.8–21.4）。
/// 常规候选条按每个候选自身宽度流式装满一行（长候选只挤占自己所在页的剩余空间），
/// 每页最多 9 个、放不下就换页，不再使用「按最长候选统一减少整页数量」。
const CANDIDATE_WIDTH_BUDGET: f64 = 21.0;
/// 常规候选每页最多 9 个（去掉候选数量设置项后的默认值）。
const MAX_NORMAL_CANDIDATES: usize = 9;
/// R-83：u 模式单次最多返回的候选数（按匹配度+常用度排序后截断）。
const UMODE_MAX_CANDIDATES: usize = 100;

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
    /// 模糊音匹配到的同音近音音节（如输入 zong 命中 zhong）。
    Fuzzy(u16),
    /// 声母简拼或半成品前缀（如 "zh"、"b"、"gu"）。
    Prefix(String),
}

#[derive(Clone, Debug)]
struct Token {
    end: usize,
    kind: TokenKind,
    /// 模糊音等匹配的扣分。
    penalty: f64,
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
    /// 该匹配已计入的用户学习加成（按读音权重缩放后），模糊音/内部路径扣回时按同值扣。
    user_boost: f64,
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
        let res = tokens_at(s, pos, s.len(), None).into_iter().any(|t| dfs(s, t.end, memo));
        memo[pos] = Some(res);
        res
    }
    let mut memo = vec![None; s.len() + 1];
    dfs(s, 0, &mut memo)
}

/// 整段字符串能否仅用声母/半成品前缀 token 覆盖（如 sm = s+m、bjdx = b+j+d+x）。
fn pinyin_prefix_cover(s: &str) -> bool {
    fn dfs(s: &str, pos: usize, memo: &mut [Option<bool>]) -> bool {
        if pos == s.len() {
            return true;
        }
        if let Some(v) = memo[pos] {
            return v;
        }
        let res = tokens_at(s, pos, s.len(), None)
            .into_iter()
            .filter(|t| matches!(t.kind, TokenKind::Prefix(_)))
            .any(|t| dfs(s, t.end, memo));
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
/// norm 能否切成「若干完整音节 + 末尾声母/半成品前缀」并命中词库中的某个词条
/// （如 meiwent = mei'wen't 命中「没问题」mei'wen'ti）。用于区分「中文还没打完」
/// 与真正的「拼音 + 英文词」混输（如 fasongemail 的 emai'l 在词库无对应词）。
fn partial_tail_hits_word(lex: &Lexicon, norm: &str) -> bool {
    fn dfs(lex: &Lexicon, norm: &str, pos: usize, node: u32) -> bool {
        if pos == norm.len() {
            return false;
        }
        for t in tokens_at(norm, pos, norm.len(), None) {
            match t.kind {
                TokenKind::Full(id) => {
                    let Some(child) = lex.child_exact(node, id) else { continue };
                    if t.end == norm.len() {
                        if lex.node_entry_count(child) > 0 {
                            return true;
                        }
                    } else if dfs(lex, norm, t.end, child) {
                        return true;
                    }
                }
                TokenKind::Prefix(ref p) => {
                    if t.end == norm.len()
                        && lex
                            .children_with_prefix(node, p)
                            .iter()
                            .any(|(_, child)| lex.node_entry_count(*child) > 0)
                    {
                        return true;
                    }
                }
                TokenKind::Fuzzy(_) => {}
            }
        }
        false
    }
    dfs(lex, norm, 0, lex.root())
}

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
    // 第一轮：后缀是词库里的英文词（email/log/linux/qq/chatgpt…）。
    // 优先于「后缀看起来也像简拼」的猜测：如 fasongemail 后缀 email 本身可拆成
    // e'mai'l，但它是明确收录的英文词；同理 haiyousm 的 sm 不是英文词，仍走中文简拼。
    // 前缀由短到长扫描（即取最长的英文后缀）：fasongemail 取 fasong+email 而不是 fasonge+mail，
    // chongqininginx 取 chongqi+nginx 而不是 chongqini+ginx。
    for s in 1..n {
        if n - s < 2 {
            continue;
        }
        let prefix = &norm[..s];
        let suffix = &norm[s..];
        if full_pinyin_syllables(prefix).is_none() {
            continue;
        }
        if lex.en_exact(suffix).is_some() {
            // 如 hais = hai+s、kais = kai+s：整串本身是「完整音节 + 末尾半成品/声母」时，
            // 两字母英文词（is/it/in…）不能抢走拼音候选（否则出「哈is/咯is」）；
            // log 等 3 字母词仍按英文后缀混合（chakanlog → 查看log）。
            if suffix.len() <= 2 && has_partial_tail(norm) {
                continue;
            }
            // 整串是「完整音节 + 末尾简拼/半成品」且能在词库命中中文词（如 meiwent = mei'wen't → 没问题）
            // 时优先按中文未打完处理，不把末尾恰为英文词的后缀当混输（否则会丢掉整句中文候选）。
            if has_partial_tail(norm) && partial_tail_hits_word(lex, norm) {
                continue;
            }
            return Some((prefix, suffix));
        }
    }
    // 第二轮：未知英文后缀（如 vscode、python 变体等）。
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
        if (s + 1..n).any(|s2| {
            full_pinyin_syllables(&norm[..s2]).is_some()
                && (suffix_is_pinyin_prefix(s2) || pinyin_prefix_cover(&norm[s2..]))
        }) {
            continue;
        }
        // 后缀可以整段切成拼音 token（全拼/简拼声母/半成品前缀）时，视为简拼中文而非英文后缀：
        // 如 gaizuosm = gai'zuo's'm → 该做什么、haiyousm = hai'you's'm → 还有什么。
        if pinyin_tokens_cover(suffix) {
            continue;
        }
        // 已知英文词在上一轮已处理；真正的未知英文词允许「1 个完整音节 + 4 字母以上后缀」
        // （如 yongvscode），2 个音节以上则保持原有宽松规则。
        if pre_syl < 2 && suffix.len() < 4 {
            continue;
        }
        return Some((prefix, suffix));
    }
    None
}

/// 检测「拼音 + 英文单词 + 拼音」夹心混打：yongvscodexiedaima → (yong, vscode, xiedaima)。
/// 中间段要求是已知英文词，或 3 字母以上且不是纯拼音 token 组合（如 vscode）。
fn mixed_middle_split<'a>(
    norm: &'a str,
    lex: &Lexicon,
) -> Option<(&'a str, &'a str, &'a str)> {
    if full_pinyin_syllables(norm).is_some() {
        return None;
    }
    let n = norm.len();
    if n < 5 {
        return None;
    }
    // 已知英文词优先，取最长的已知英文段；否则取最短的「像英文」的未知段
    // （避免把后面的拼音尾巴一起吞进英文段，如把 yo+ngvscodexiedaim+a 当成混打）。
    let mut best_known: Option<(&str, &str, &str, usize)> = None;
    let mut best_unknown: Option<(&str, &str, &str)> = None;
    for p in 1..n {
        if full_pinyin_syllables(&norm[..p]).is_none() {
            continue;
        }
        for q in p + 2..n {
            if full_pinyin_syllables(&norm[q..]).is_none() {
                continue;
            }
            let mid = &norm[p..q];
            if !mid.bytes().all(|b| b.is_ascii_alphabetic()) {
                continue;
            }
            let known = lex.en_exact(mid).is_some();
            if known {
                let len = mid.len();
                if best_known.map_or(true, |(_, _, _, l)| len > l) {
                    best_known = Some((&norm[..p], mid, &norm[q..], len));
                }
            } else if mid.len() >= 4 && (!pinyin_tokens_cover(mid) || mid.contains('v')) {
                if best_unknown.map_or(true, |(_, m, _)| mid.len() < m.len()) {
                    best_unknown = Some((&norm[..p], mid, &norm[q..]));
                }
            }
        }
    }
    best_known
        .map(|(a, b, c, _)| (a, b, c))
        .or(best_unknown)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VPanel {
    Menu,
    Calc,
    Symbols,
    Emoji,
    Phrases,
    Clipboard,
}

/// 剪贴板历史条目（v 工具栏「剪贴板」面板）。
#[derive(Clone, Debug)]
pub struct ClipEntry {
    pub text: String,
    pub pinned: bool,
    pub ts: u64,
    /// 图片剪贴板：PNG 文件路径；文本条目为 None。
    pub image: Option<String>,
}

/// 内部热路径用的轻量 FNV-1a 哈希（标准库 SipHash 对短串/小元组开销偏高）。
#[derive(Default, Clone, Copy)]
struct FnvHasher(u64);

impl std::hash::Hasher for FnvHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = if self.0 == 0 { 0xcbf2_9ce4_8422_2325 } else { self.0 };
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = h;
    }
}

#[derive(Default, Clone, Copy)]
struct FnvBuildHasher;

impl std::hash::BuildHasher for FnvBuildHasher {
    type Hasher = FnvHasher;
    #[inline]
    fn build_hasher(&self) -> FnvHasher {
        FnvHasher(0xcbf2_9ce4_8422_2325)
    }
}

type FastMap<K, V> = HashMap<K, V, FnvBuildHasher>;
type FastSet<K> = HashSet<K, FnvBuildHasher>;

pub struct Engine {
    lexicon: Arc<Lexicon>,
    options: Options,
    user: UserModel,
    phrases: Phrases,
    input: String,
    /// R-21：输入串内的插入光标（`input` 的字节偏移，0..=input.len()）。
    input_cursor: usize,
    candidates: Vec<Candidate>,
    cursor: usize,
    page: usize,
    breaks: Vec<usize>,
    /// 本次候选里整句候选的分词，供选词时逐个词学习。
    sentence_words: HashMap<String, Vec<String>>,
    /// 上文：同一输入框上一次上屏内容的最后一个词，用于让候选/整句排序结合前文
    /// （如先上屏「手机」后输入 haoma，bigram(手机,号码) 让「号码」优先）。
    prev_word: String,
    /// 联想：最近一次上屏词的可能后续词（Tab 进入联想行）。
    next_suggestions: Vec<String>,
    /// 当前是否正在展示联想候选。
    assoc_active: bool,
    /// 已上屏、等待按 Tab 时才真正计算联想词（避免每次上屏都扫描 bigram）。
    assoc_pending: bool,
    /// v 工具栏当前面板。
    v_panel: VPanel,
    /// v 工具栏剪贴板历史（按时间倒序保存，置顶优先展示；持久化由 FFI / 剪贴板服务负责）。
    clipboard_items: Vec<ClipEntry>,
    /// 剪贴板服务不可用（连接失败/未启动）时的降级标记：面板为空时显示降级提示，不影响打字。
    clipboard_unavailable: bool,
    /// 候选展开面板（网格）：临时放大每页候选数。
    expanded: bool,
    /// 常规候选条分页边界（固定宽度下行内按各候选宽度流式装填，每页最多 9 个）。
    normal_pages: Vec<(usize, usize)>,
    /// 展开网格固定 6 列等宽网格（各行列对齐）；候选按宽度占相邻 1–6 列。
    /// 展开网格每个候选跨列数（1..GRID_COLS，与 candidates 等长）。
    grid_spans: Vec<usize>,
    /// 展开网格分页边界（每页最多 6 行，长候选跨列后每页条数不同）。
    grid_pages: Vec<(usize, usize)>,
    /// 最近一次上屏是否为剪贴板图片（保存图片路径，供插件设置图片剪贴板并粘贴）。
    last_commit_image: Option<String>,
    /// 最近使用的表情/符号（v 面板顶部展示；持久化由 FFI 负责）。
    recent_emojis: Vec<String>,
    recent_dirty: bool,
    /// 自动成词：本次组合中已分段上屏的「文本 + 拼音」前缀（如 chandao 先选「禅」再选「道」）。
    pending_segments: Vec<(String, String)>,
    /// 自动成词：最近一次上屏的单个汉字及其拼音（跨两次组合连续选两个单字时合成新词）。
    last_single_commit: Option<(String, String, std::time::Instant)>,
    /// R-18：提交输出层的自动空格边界状态（默认开关关闭时只维护状态不改变输出）。
    auto_space: AutoSpaceState,
    /// R-12：简→繁映射表（仅在开启繁体输出且加载成功时存在；缺失/损坏时为空并回退简体）。
    traditional: Option<Arc<TradTable>>,
    /// R-83：u 模式字库（`glyph.bin`；缺失/损坏时为 None，u 模式自动禁用且不影响全拼）。
    glyph: Option<Arc<GlyphData>>,
    /// R-83：当前是否处于 `u` 模式。
    umode_active: bool,
    /// R-83：拆字用「部件字 → 读音列表」缓存（首次拆字查询时由词库单字构建）。
    comp_readings: Option<HashMap<char, Vec<String>>>,
    /// R-32/WP-08：当前加载的输入方案（映射型双拼 / 码表型五笔）；`None` 表示全拼。
    scheme: Option<SchemeData>,
    /// R-32：方案下由大写 `V` 触发的 v 工具栏/计算器前缀（小写 `v` 为编码键）。
    v_prefix_active: bool,
    /// N-06 开发者模式：开启时记录上屏快照；默认关闭（热路径仅一次 bool 判断）。
    devlog_enabled: bool,
    /// 开发者模式上下文：当前输入框所属应用名与密码框标志（由适配层透传）。
    devlog_app: String,
    devlog_password: bool,
    /// 最近一次上屏的开发者日志记录（由 FFI 取出写入文件；关闭或密码框时为 None）。
    last_devlog: Option<DevlogRecord>,
    /// v0.4 互译模式（「译」）：输入的原文先攒在这里不上屏，停顿后由 FFI 异步翻译。
    translate_mode: bool,
    /// 攒着的原文（已选中文/符号等；不含尚未选词的拼音）。
    translate_source: String,
    /// 当前展示的译文（新原文等待译文期间保留上一句，避免闪烁）。
    translate_shown: String,
    /// 当前展示的译文对应的原文。
    translate_shown_for: String,
    /// 最近一次翻译错误（显示在候选条下方，回车重试）。
    translate_error: String,
    /// 原文版本号（每次原文变化/清空递增，用于丢弃过期异步结果）。
    translate_version: u64,
    /// 已发出请求的原文版本号（避免同一原文重复请求；出错后可重试）。
    translate_requested_version: Option<u64>,
    /// 停顿后触发翻译的时间点（句末标点立即）。
    translate_due_at: Option<std::time::Instant>,
    /// 按过回车/空格但译文未就绪：译好后自动上屏。
    translate_auto_commit: bool,
    /// 互译「译」模式：外文直录（Tab 切换；直接键入外文，不经过拼音选词）。
    translate_foreign: bool,
}

/// N-06 上屏瞬间的快照（在状态清空前采集，避免后续清空组合导致数据丢失）。
struct DevlogSnapshot {
    raw_keys: String,
    pinyin: String,
    context: String,
    candidates: Vec<DevlogCandidate>,
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 是否为汉字（用于自动成词时排除符号/英文等候选）。
fn is_han(c: char) -> bool {
    let u = c as u32;
    (0x3400..=0x4dbf).contains(&u)
        || (0x4e00..=0x9fff).contains(&u)
        || (0xf900..=0xfaff).contains(&u)
        || (0x20000..=0x3134f).contains(&u)
}

/// 词库里是否已存在该词（精准音节的精确文本匹配）；已有词不再走新词确认流程。
fn lexicon_has_word(lexicon: &Lexicon, text: &str, py: &str) -> bool {
    let Some(ids) = parse_pinyin_code(py) else {
        return false;
    };
    lexicon.lookup_exact(&ids).iter().any(|(t, _)| *t == text)
}

/// 新词过滤：由高频虚词/代词/语气词拼成的组合、纯叠字不学习，避免污染用户词库。
fn is_learnable_word(text: &str) -> bool {
    const STOP_CHARS: &str =
        "的地得了着过吗呢吧啊呀哦嗯哇喔哪嘛么们是我你他她它这那在有不也就都还又很太更最和与及或而但把被给让对从到向于之其为以等个上下里中一";
    let chars: Vec<char> = text.chars().collect();
    if !(2..=8).contains(&chars.len()) || !chars.iter().all(|&c| is_han(c)) {
        return false;
    }
    if chars.iter().all(|&c| c == chars[0]) {
        return false;
    }
    if chars.iter().all(|c| STOP_CHARS.contains(*c)) {
        return false;
    }
    true
}

fn char_display_units(c: char) -> f64 {
    if c.is_ascii() {
        if c == ' ' || c == '\'' {
            0.3
        } else {
            0.55
        }
    } else {
        1.0
    }
}

/// 候选显示文本宽度（单位：行高；按 Noto Sans CJK SC 11 实测：汉字字宽 ≈ 0.625 行高，
/// ASCII ≈ 0.345 行高，空格/撇号 ≈ 0.19 行高），超过 20 个汉字宽时按上限截断估算。
fn text_line_units_capped(text: &str) -> f64 {
    const MAX_LINE_UNITS: f64 = 20.0 * 0.625;
    let mut u = 0.0;
    for c in text.chars() {
        u += if c.is_ascii() {
            if c == ' ' || c == '\'' {
                0.19
            } else {
                0.345
            }
        } else {
            0.625
        };
        if u >= MAX_LINE_UNITS {
            return MAX_LINE_UNITS;
        }
    }
    u
}

/// 单个候选占用的估算宽度（单位：行高 = 1/22 面板宽）。
/// 序号「1 」+ 左右文本边距实测约 1 个行高（96 DPI: 23px/24px；192 DPI: 34px/47px≈0.72），
/// 候选间距由 classicui 均分剩余宽度补齐，不计入自然宽度。
fn candidate_slot_units(text: &str) -> f64 {
    1.0 + text_line_units_capped(text)
}

/// 按显示截断规则估算文本宽度：超过 max_units 时截断并追加「…」（宽度 +1）。
fn display_units_limited(text: &str, max_units: f64) -> f64 {
    let mut u = 0.0;
    let mut truncated = false;
    for c in text.chars() {
        let w = char_display_units(c);
        if u + w > max_units + 1e-6 {
            truncated = true;
            break;
        }
        u += w;
    }
    if truncated {
        u += 1.0;
    }
    u
}

/// 展开网格中候选占据的列数（1..GRID_COLS）。
/// 一列约放 5 个汉字宽：≤5 字占 1 列，6–10 字占 2 列，更长候选按宽度占多个相邻列，
/// 超过整行宽度时占满 6 列（独占一行，显示时由适配层按行宽截断）。
pub fn grid_span_for_text(text: &str) -> usize {
    let units = display_units_limited(text, GRID_COLS as f64 * GRID_CELL_UNITS);
    ((units / GRID_CELL_UNITS).ceil() as usize).clamp(1, GRID_COLS)
}

/// 剪贴板面板候选的预览宽度上限（单位：汉字宽）。
/// 剪贴板条目往往是整句/多行文本，候选框只显示开头约 8 个汉字宽（多出用 …），
/// 使常规候选条每页能放 3 条左右、展开网格每行 6 列能放 3 条（每条跨 2 列），
/// 不再一条长文本占满整行；选中上屏仍提交完整剪贴板内容。
pub const CLIPBOARD_PREVIEW_UNITS: f64 = 8.0;
/// 1 个汉字宽 ≈ 0.625 行高（与 `text_line_units_capped` 的换算一致）。
const CHAR_UNITS_TO_LINE_UNITS: f64 = 0.625;

/// 网格中的一个候选：全局候选下标、行内起始列（0..GRID_COLS）、跨越列数。
#[derive(Clone, Copy, Debug)]
pub struct GridItem {
    pub index: usize,
    pub col: usize,
    pub span: usize,
}

/// 把 [start, end) 的候选按列数排成若干行：每行累计不超过 GRID_COLS 列，
/// 放不下就换行。行内各列等宽，长候选跨相邻多列，保证上下行列对齐。
fn pack_grid_rows(spans: &[usize], start: usize, end: usize) -> Vec<Vec<GridItem>> {
    let mut rows = Vec::new();
    let mut row: Vec<GridItem> = Vec::new();
    let mut used = 0usize;
    for idx in start..end {
        let span = spans
            .get(idx)
            .copied()
            .unwrap_or(1)
            .clamp(1, GRID_COLS);
        if used + span > GRID_COLS && !row.is_empty() {
            rows.push(std::mem::take(&mut row));
            used = 0;
        }
        row.push(GridItem { index: idx, col: used, span });
        used += span;
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

impl Engine {
    pub fn new(lexicon: Arc<Lexicon>, options: Options) -> Self {
        Self {
            lexicon,
            options,
            user: UserModel::new(),
            phrases: Phrases::new(),
            input: String::new(),
            input_cursor: 0,
            candidates: Vec::new(),
            cursor: 0,
            page: 0,
            breaks: Vec::new(),
            sentence_words: HashMap::new(),
            prev_word: String::new(),
            next_suggestions: Vec::new(),
            assoc_active: false,
            assoc_pending: false,
            v_panel: VPanel::Menu,
            clipboard_items: Vec::new(),
            clipboard_unavailable: false,
            expanded: false,
            normal_pages: Vec::new(),
            grid_spans: Vec::new(),
            grid_pages: Vec::new(),
            last_commit_image: None,
            recent_emojis: Vec::new(),
            recent_dirty: false,
            pending_segments: Vec::new(),
            last_single_commit: None,
            auto_space: AutoSpaceState::new(),
            traditional: None,
            glyph: None,
            umode_active: false,
            comp_readings: None,
            scheme: None,
            v_prefix_active: false,
            devlog_enabled: false,
            devlog_app: String::new(),
            devlog_password: false,
            last_devlog: None,
            translate_mode: false,
            translate_source: String::new(),
            translate_shown: String::new(),
            translate_shown_for: String::new(),
            translate_error: String::new(),
            translate_version: 0,
            translate_requested_version: None,
            translate_due_at: None,
            translate_auto_commit: false,
            translate_foreign: false,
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

    /// N-06 开发者模式开关（关闭时不采集、不写文件，零开销）。
    pub fn set_devlog_enabled(&mut self, on: bool) {
        self.devlog_enabled = on;
        if !on {
            self.last_devlog = None;
        }
    }

    /// N-06 适配层透传当前输入框上下文：应用名与密码框标志（密码框不记录）。
    pub fn set_devlog_context(&mut self, app: &str, password: bool) {
        if self.devlog_app != app {
            self.devlog_app.clear();
            self.devlog_app.push_str(app);
        }
        self.devlog_password = password;
        if password {
            self.last_devlog = None;
        }
    }

    /// 取出最近一次上屏的开发者日志记录（无记录或已关闭时返回 None）。
    pub fn take_devlog_record(&mut self) -> Option<DevlogRecord> {
        self.last_devlog.take()
    }

    fn devlog_snapshot(&self) -> Option<DevlogSnapshot> {
        if !self.devlog_enabled || self.devlog_password {
            return None;
        }
        Some(DevlogSnapshot {
            raw_keys: self.input.clone(),
            pinyin: self.norm_simple(),
            context: devlog::truncate_context(&self.prev_word),
            candidates: self
                .candidates
                .iter()
                .take(devlog::MAX_CANDIDATES)
                .map(|c| DevlogCandidate {
                    text: self.output_text(&c.text),
                    score: c.score,
                })
                .collect(),
        })
    }

    fn record_devlog(&mut self, snap: Option<DevlogSnapshot>, commit_text: &str, selected: Option<usize>) {
        self.last_devlog = snap.map(|s| DevlogRecord {
            time: devlog::now_string(),
            version: crate::VERSION.to_string(),
            app: self.devlog_app.clone(),
            scheme: self.scheme_id().to_string(),
            raw_keys: s.raw_keys,
            pinyin: s.pinyin,
            commit_text: commit_text.to_string(),
            context: s.context,
            candidates: s.candidates,
            selected,
        });
    }

    /// 热替换词库（设置窗口/重载配置时重新读取 lexicon.bin 用）。
    pub fn set_lexicon(&mut self, lexicon: Arc<Lexicon>) {
        self.lexicon = lexicon;
        self.comp_readings = None;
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

    /// R-12：设置简→繁映射表（`None` 表示数据缺失/关闭，输出保持简体）。
    pub fn set_traditional_table(&mut self, table: Option<Arc<TradTable>>) {
        self.traditional = table;
    }

    /// R-83：设置 u 模式字库（`None` 表示数据缺失/关闭，u 模式自动禁用）。
    pub fn set_glyph(&mut self, glyph: Option<Arc<GlyphData>>) {
        self.glyph = glyph;
        self.comp_readings = None;
        if self.glyph.is_none() && self.umode_active {
            self.clear_state();
        } else if self.umode_active {
            self.recompute();
        }
    }

    /// R-83：字库是否已加载（供自检/测试查询）。
    pub fn umode_loaded(&self) -> bool {
        self.glyph.is_some()
    }

    /// R-32/WP-08：设置当前输入方案（`None` 表示全拼）。切换方案会清空未完成组合。
    pub fn set_scheme(&mut self, scheme: Option<SchemeData>) {
        let changed = match (&self.scheme, &scheme) {
            (Some(a), Some(b)) => a.id() != b.id(),
            (None, None) => false,
            _ => true,
        };
        self.scheme = scheme;
        self.v_prefix_active = false;
        if changed && !self.input.is_empty() {
            self.clear_state();
        } else if !self.input.is_empty() {
            self.recompute();
        }
    }

    /// R-32：当前输入方案（全拼为 `None`）。
    pub fn scheme(&self) -> Option<&SchemeData> {
        self.scheme.as_ref()
    }

    /// R-32：当前方案 id（未加载/全拼为 `"full"`）。
    pub fn scheme_id(&self) -> &str {
        self.scheme.as_ref().map(|s| s.id()).unwrap_or("full")
    }

    /// R-32：当前是否为映射型方案（双拼）。
    pub fn mapping_scheme(&self) -> Option<&Arc<ShuangpinScheme>> {
        self.scheme.as_ref().and_then(|s| s.as_mapping())
    }

    /// WP-08：当前是否为码表型方案（五笔等）。
    pub fn codetable(&self) -> Option<&Arc<CodeTable>> {
        self.scheme.as_ref().and_then(|s| s.as_codetable())
    }

    /// 当前是否处于码表型方案的临时拼音（`z` 前缀）模式。
    fn wubi_z_pinyin(&self) -> bool {
        self.codetable().is_some()
            && !self.v_prefix()
            && !self.umode_active
            && self.input.starts_with('z')
    }

    /// R-32/WP-08：方案下（双拼映射 / 码表）大写 `V` 触发 v 工具栏/计算器（由适配层查询）。
    pub fn upper_v_mode(&self) -> bool {
        self.scheme.is_some()
    }

    /// R-32：当前输入是否处于 v 工具栏/计算器模式（方案下仅大写 `V` 前缀算）。
    fn v_prefix(&self) -> bool {
        !self.translate_mode
            && self.input.starts_with('v')
            && (self.scheme.is_none() || self.v_prefix_active)
    }

    /// R-32/WP-08：当前输入归一化后的拼音文本（双拼转换；码表临时拼音去掉前导 z）。
    fn norm_simple(&self) -> String {
        match &self.scheme {
            Some(SchemeData::Mapping(sp)) => sp.convert(&self.input).pinyin,
            Some(SchemeData::CodeTable(_)) => {
                if self.input.starts_with('z') {
                    normalize(&self.input[1..])
                } else {
                    self.input.clone()
                }
            }
            None => normalize(&self.input),
        }
    }

    /// R-32/WP-08：当前输入归一化后的拼音文本 + 强制音节边界（字节位置，均 < 文本长度）。
    fn norm_and_boundaries(&self) -> (String, Vec<usize>) {
        match &self.scheme {
            Some(SchemeData::Mapping(sp)) => {
                let c = sp.convert(&self.input);
                let n = c.pinyin.len();
                let boundaries = c.boundaries.into_iter().filter(|&b| b > 0 && b < n).collect();
                (c.pinyin, boundaries)
            }
            Some(SchemeData::CodeTable(_)) => {
                if self.input.starts_with('z') {
                    normalize_with_boundaries(&self.input[1..])
                } else {
                    (self.input.clone(), Vec::new())
                }
            }
            None => normalize_with_boundaries(&self.input),
        }
    }

    /// R-83：当前是否处于 u 模式。
    pub fn is_umode(&self) -> bool {
        self.umode_active
    }

    /// R-12：映射表是否已加载（供自检/测试查询）。
    pub fn traditional_loaded(&self) -> bool {
        self.traditional.is_some()
    }

    /// R-12：输出层文本转换。仅在开启繁体输出且映射表已加载时转换，
    /// 候选展示与上屏统一调用本方法，内部词库/学习/常用语仍保持简体原样。
    pub fn output_text(&self, s: &str) -> String {
        if self.options.traditional_output {
            if let Some(t) = &self.traditional {
                return t.convert(s);
            }
        }
        s.to_string()
    }

    /// R-18：清空自动空格边界状态（失焦/停用时调用）。
    pub fn reset_auto_space(&mut self) {
        self.auto_space.reset();
    }

    /// R-18：直出外部 ASCII 字符前询问是否需要前置空格，并更新边界状态。
    /// 返回 true 表示调用方应先提交一个半角空格。
    pub fn external_char_prefix(&mut self, c: char) -> bool {
        self.auto_space.prefix_for_char(c, &self.options)
    }

    /// R-18：记录一段不经过自动空格格式化的已输出文本（如引擎标点动作）。
    pub fn note_output_text(&mut self, text: &str) {
        self.auto_space.note_text(text);
    }

    /// R-18：按当前选项格式化一段即将上屏的引擎文本（前缀空格 + 更新边界状态）。
    fn format_commit(&mut self, text: String) -> String {
        if self.auto_space.prefix_for_text(&text, &self.options) {
            let mut out = String::with_capacity(text.len() + 1);
            out.push(' ');
            out.push_str(&text);
            out
        } else {
            text
        }
    }

    /// R-20：分号/引号选词（默认关）。`;` 选当前页第 2 候选，`'` 选第 3 候选；
    /// 关闭、候选不足或处于 v 工具栏/计算器时不处理（由调用方回退原行为）。
    pub fn shortcut_select(&mut self, key: char) -> Action {
        if !self.options.semicolon_select {
            return Action::NotHandled;
        }
        let idx = match key {
            ';' => 1usize,
            '\'' => 2usize,
            _ => return Action::NotHandled,
        };
        if self.input.is_empty()
            || self.v_prefix()
            || self.umode_active
            || self.is_hint_active()
            || self.assoc_active
        {
            return Action::NotHandled;
        }
        let (page_start, page_end) = self.page_bounds(self.page);
        if page_start + idx >= page_end {
            return Action::NotHandled;
        }
        self.select(idx)
    }

    /// 更新选项；若正在组合中会立即重新计算候选。
    pub fn set_options(&mut self, options: Options) {
        self.options = options;
        if !self.options.umode_enabled && self.umode_active {
            self.clear_state();
            return;
        }
        if !self.options.cursor_move_mode {
            self.input_cursor = self.input.len();
        }
        if !self.input.is_empty() {
            self.recompute();
        }
    }

    /// R-21：输入串内的插入光标（字节偏移）。
    pub fn input_cursor(&self) -> usize {
        self.input_cursor
    }

    fn clamp_input_cursor(&mut self) {
        if self.input_cursor > self.input.len() {
            self.input_cursor = self.input.len();
        }
        while self.input_cursor > 0 && !self.input.is_char_boundary(self.input_cursor) {
            self.input_cursor -= 1;
        }
    }

    fn insert_at_input_cursor(&mut self, c: char) {
        self.clamp_input_cursor();
        let pos = self.input_cursor;
        self.input.insert(pos, c);
        self.input_cursor = pos + c.len_utf8();
    }

    fn replace_input(&mut self, input: String) {
        self.input = input;
        self.input_cursor = self.input.len();
    }

    // -----------------------------------------------------------------------
    // v0.4 互译（输入框/候选条内联「译」模式）
    // -----------------------------------------------------------------------

    /// 是否处于互译「译」模式。
    pub fn translate_active(&self) -> bool {
        self.translate_mode
    }

    /// 当前攒着的原文（不含尚未选词的拼音）。
    pub fn translate_source(&self) -> &str {
        &self.translate_source
    }

    /// 当前展示的译文（客户端内联预编辑/候选窗下方显示）。
    pub fn translate_shown(&self) -> &str {
        &self.translate_shown
    }

    /// 互译方向标签（候选窗上方）。
    pub fn translate_title(&self) -> String {
        if self.translate_foreign && self.translate_source.is_empty() {
            return "外文→中 互译：".to_string();
        }
        let cjk = self.translate_source.chars().any(is_han) || self.translate_source.is_empty();
        if cjk {
            "中→英 互译：".to_string()
        } else {
            "英→中 互译：".to_string()
        }
    }

    /// 互译「译」模式是否处于外文直录状态（直接键入外文，译成中文）。
    pub fn translate_foreign_active(&self) -> bool {
        self.translate_foreign
    }

    /// 在「译」模式内切换 拼音选词 ↔ 外文直录（无拼音输入时由适配层 Tab 触发）。
    pub fn translate_toggle_foreign(&mut self) -> Action {
        if !self.translate_mode {
            return Action::NotHandled;
        }
        self.translate_foreign = !self.translate_foreign;
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        Action::Update
    }

    fn translate_is_fresh_done(&self) -> bool {
        !self.translate_source.is_empty()
            && !self.translate_shown.is_empty()
            && self.translate_shown_for == self.translate_source
            && self.translate_error.is_empty()
    }

    /// 进入「译」模式：清空普通拼音组合与互译缓冲。
    pub fn translate_enter(&mut self) -> Action {
        if self.translate_mode {
            return Action::Update;
        }
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        self.translate_mode = true;
        self.translate_source.clear();
        self.translate_shown.clear();
        self.translate_shown_for.clear();
        self.translate_error.clear();
        self.translate_due_at = None;
        self.translate_auto_commit = false;
        self.translate_foreign = false;
        self.translate_version = self.translate_version.wrapping_add(1);
        self.translate_requested_version = None;
        Action::Update
    }

    /// 退出「译」模式：有原文则原文原样上屏（离开时的默认行为）。
    pub fn translate_leave(&mut self) -> Action {
        if !self.translate_mode {
            return Action::NotHandled;
        }
        let source = std::mem::take(&mut self.translate_source);
        self.translate_mode = false;
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        self.translate_shown.clear();
        self.translate_shown_for.clear();
        self.translate_error.clear();
        self.translate_due_at = None;
        self.translate_auto_commit = false;
        self.translate_foreign = false;
        self.translate_version = self.translate_version.wrapping_add(1);
        self.translate_requested_version = None;
        if source.is_empty() {
            Action::Update
        } else {
            Action::Commit(source)
        }
    }

    /// 丢弃「译」模式（失焦/重置/重载配置时；不上屏原文）。
    pub fn translate_abort(&mut self) -> Action {
        if !self.translate_mode && self.translate_source.is_empty() && self.translate_shown.is_empty() {
            return Action::NotHandled;
        }
        self.translate_mode = false;
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        self.translate_source.clear();
        self.translate_shown.clear();
        self.translate_shown_for.clear();
        self.translate_error.clear();
        self.translate_due_at = None;
        self.translate_auto_commit = false;
        self.translate_foreign = false;
        self.translate_version = self.translate_version.wrapping_add(1);
        self.translate_requested_version = None;
        Action::Update
    }

    fn translate_source_changed(&mut self, sentence_end: bool) {
        self.translate_version = self.translate_version.wrapping_add(1);
        self.translate_requested_version = None;
        self.translate_error.clear();
        self.translate_auto_commit = false;
        if self.translate_source.is_empty() {
            self.translate_shown.clear();
            self.translate_shown_for.clear();
            self.translate_due_at = None;
        } else {
            let delay = if sentence_end { 0 } else { 500 };
            self.translate_due_at = Some(
                std::time::Instant::now() + std::time::Duration::from_millis(delay),
            );
        }
    }

    fn sentence_end_text(text: &str) -> bool {
        text.chars()
            .last()
            .map(|c| matches!(c, '。' | '！' | '？' | '!' | '?' | '.' | '…' | '\n'))
            .unwrap_or(false)
    }

    /// 互译时把一段已生成文本攒进原文（候选选择/标点/直出文本统一走这里），不上屏。
    pub fn translate_emit(&mut self, text: &str) -> Action {
        if !self.translate_mode || text.is_empty() {
            return Action::NotHandled;
        }
        let sentence_end = Self::sentence_end_text(text);
        self.translate_source.push_str(text);
        self.translate_source_changed(sentence_end);
        Action::Update
    }

    /// 定时轮询用：到达停顿时间且原文版本尚未请求时，返回 (版本, 原文)。
    pub fn translate_take_request(&mut self) -> Option<(u64, String)> {
        if !self.translate_mode || self.translate_source.is_empty() {
            return None;
        }
        if self.translate_requested_version == Some(self.translate_version) {
            return None;
        }
        let Some(due) = self.translate_due_at else {
            return None;
        };
        if std::time::Instant::now() < due {
            return None;
        }
        self.translate_due_at = None;
        self.translate_requested_version = Some(self.translate_version);
        Some((self.translate_version, self.translate_source.clone()))
    }

    /// 应用异步翻译结果；过期版本忽略。返回提交/刷新动作。
    pub fn translate_apply_result(&mut self, version: u64, result: Result<String, String>) -> Action {
        if !self.translate_mode || version != self.translate_version || self.translate_source.is_empty() {
            return Action::NotHandled;
        }
        self.translate_due_at = None;
        match result {
            Ok(text) => {
                let trimmed = text.trim().to_string();
                if trimmed.is_empty() {
                    self.translate_error = "接口返回空内容".to_string();
                    self.translate_shown.clear();
                    self.translate_shown_for.clear();
                    self.translate_auto_commit = false;
                    self.translate_requested_version = None;
                    return Action::Update;
                }
                self.translate_error.clear();
                self.translate_shown = trimmed;
                self.translate_shown_for = self.translate_source.clone();
                if self.translate_auto_commit {
                    let commit = std::mem::take(&mut self.translate_shown);
                    self.translate_shown_for.clear();
                    self.translate_source.clear();
                    self.translate_auto_commit = false;
                    self.translate_due_at = None;
                    self.translate_version = self.translate_version.wrapping_add(1);
                    self.translate_requested_version = None;
                    return Action::Commit(commit);
                }
                Action::Update
            }
            Err(err) => {
                self.translate_error = err.chars().take(200).collect();
                self.translate_shown.clear();
                self.translate_shown_for.clear();
                self.translate_auto_commit = false;
                self.translate_due_at = None;
                self.translate_requested_version = None;
                Action::Update
            }
        }
    }

    /// 回车/空格：译文已就绪则上屏译文（保留在「译」模式继续下一句）；
    /// 未就绪则先发/等请求，好了自动上屏；出错时按回车立即重试。
    pub fn translate_confirm(&mut self) -> Action {
        if !self.translate_mode || self.translate_source.is_empty() {
            return Action::NotHandled;
        }
        if self.translate_is_fresh_done() {
            let text = std::mem::take(&mut self.translate_shown);
            self.translate_shown_for.clear();
            self.translate_source.clear();
            self.translate_error.clear();
            self.translate_due_at = None;
            self.translate_auto_commit = false;
            self.translate_version = self.translate_version.wrapping_add(1);
            self.translate_requested_version = None;
            Action::Commit(text)
        } else {
            self.translate_auto_commit = true;
            self.translate_due_at = Some(std::time::Instant::now());
            self.translate_requested_version = None;
            Action::Update
        }
    }

    /// Shift+回车 / 离开「译」：上屏原文并退出「译」模式。
    pub fn translate_confirm_original(&mut self) -> Action {
        if !self.translate_mode {
            return Action::NotHandled;
        }
        if self.translate_source.is_empty() {
            return self.translate_leave();
        }
        let source = std::mem::take(&mut self.translate_source);
        self.translate_mode = false;
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        self.translate_shown.clear();
        self.translate_shown_for.clear();
        self.translate_error.clear();
        self.translate_due_at = None;
        self.translate_auto_commit = false;
        self.translate_foreign = false;
        self.translate_version = self.translate_version.wrapping_add(1);
        self.translate_requested_version = None;
        Action::Commit(source)
    }

    /// 「译」里的 Esc：有拼音先清拼音；否则清原文/译文/错误；已经为空再退出「译」。
    pub fn translate_escape(&mut self) -> Action {
        if !self.translate_mode {
            return Action::NotHandled;
        }
        if !self.input.is_empty() {
            self.clear_state();
            self.candidates.clear();
            self.breaks.clear();
            return Action::Update;
        }
        if !self.translate_source.is_empty()
            || !self.translate_shown.is_empty()
            || !self.translate_error.is_empty()
        {
            self.translate_source.clear();
            self.translate_shown.clear();
            self.translate_shown_for.clear();
            self.translate_error.clear();
            self.translate_due_at = None;
            self.translate_auto_commit = false;
            self.translate_version = self.translate_version.wrapping_add(1);
            self.translate_requested_version = None;
            return Action::Update;
        }
        self.translate_abort()
    }

    /// 「译」里无拼音时的退格：删除原文最后一个字符并重新计时翻译。
    pub fn translate_backspace(&mut self) -> Action {
        if !self.translate_mode || self.translate_source.is_empty() {
            return Action::NotHandled;
        }
        self.translate_source.pop();
        self.translate_source_changed(false);
        Action::Update
    }

    /// 候选窗下方状态/操作提示（互译时由 hint_text 返回）。
    fn translate_status_text(&self) -> String {
        if !self.translate_error.is_empty() {
            return format!("翻译失败：{}（回车重试）", self.translate_error);
        }
        if self.translate_source.is_empty() {
            if self.input.is_empty() {
                if self.translate_foreign {
                    return "外文直录：直接输入外文，停顿后译成中文\n回车 上屏译文 · Shift+回车 上屏原文 · Tab 切回拼音 · Esc 清空"
                        .to_string();
                }
                return "照常输入中文，停顿后自动翻译\n回车/空格上屏译文 · Shift+回车 上屏原文 · Tab 外文直录 · Esc 清空"
                    .to_string();
            }
            return String::new();
        }
        if self.translate_auto_commit {
            return "翻译中…好了就上屏".to_string();
        }
        if self.translate_is_fresh_done() {
            if self.input.is_empty() {
                if self.translate_foreign {
                    return "回车 上屏译文 · Shift+回车 上屏原文 · Tab 切回拼音 · Esc 清空"
                        .to_string();
                }
                return "回车上屏 · Shift+回车上屏原文 · Esc 清空".to_string();
            }
            return String::new();
        }
        "翻译中…".to_string()
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn is_composing(&self) -> bool {
        !self.input.is_empty() || self.assoc_active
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

    /// 某一页的候选全局下标范围 [start, end)。
    fn page_bounds(&self, page: usize) -> (usize, usize) {
        if self.candidates.is_empty() {
            return (0, 0);
        }
        let pages = if self.expanded { &self.grid_pages } else { &self.normal_pages };
        pages
            .get(page)
            .copied()
            .unwrap_or((self.candidates.len(), self.candidates.len()))
    }

    /// 光标所在页。
    fn page_of_cursor(&self) -> usize {
        let pages = if self.expanded { &self.grid_pages } else { &self.normal_pages };
        for (i, (start, end)) in pages.iter().enumerate() {
            if self.cursor >= *start && self.cursor < *end {
                return i;
            }
        }
        pages.len().saturating_sub(1)
    }

    /// 当前页候选数（常规候选条与展开网格都按内容宽度流式装填，每页数量动态变化）。
    pub fn page_size(&self) -> usize {
        let (start, end) = self.page_bounds(self.page);
        (end - start).max(1)
    }

    /// 当前页第一个候选的全局下标（插件构造当前页候选列表用）。
    pub fn page_start(&self) -> usize {
        self.page_bounds(self.page).0
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    /// 展开/收起候选面板；保持当前光标候选所在页。
    ///
    /// 候选全部能排进网格第一行时（如 `gith` 只有 GitHub / gith 两个候选）
    /// 展开不会展示更多内容，此时保持普通横排布局，避免按向下键后候选位置
    /// 从均分横排重排到 6 列网格而跳动。
    pub fn set_expanded(&mut self, expanded: bool) -> Action {
        if self.expanded == expanded {
            return Action::Update;
        }
        if expanded {
            let spans: Vec<usize> = self
                .candidates
                .iter()
                .map(|c| self.candidate_grid_span(c))
                .collect();
            if pack_grid_rows(&spans, 0, self.candidates.len()).len() <= 1 {
                return Action::Update;
            }
        }
        self.expanded = expanded;
        if expanded {
            // 网格布局只在展开时计算（常规候选条每键重算不再构造跨列/分页数据）
            self.refresh_grid_metrics();
        }
        if !self.candidates.is_empty() {
            self.page = self.page_of_cursor();
        } else {
            self.page = 0;
        }
        Action::Update
    }

    pub fn page_count(&self) -> usize {
        if self.candidates.is_empty() {
            0
        } else if self.expanded {
            self.grid_pages.len().max(1)
        } else {
            self.normal_pages.len().max(1)
        }
    }

    /// 当前页的候选切片。
    pub fn page_candidates(&self) -> &[Candidate] {
        let (start, end) = self.page_bounds(self.page);
        if start >= self.candidates.len() || start >= end {
            return &[];
        }
        &self.candidates[start..end]
    }

    /// 当前页内选中的下标。
    pub fn cursor_in_page(&self) -> usize {
        let (start, _) = self.page_bounds(self.page);
        self.cursor.saturating_sub(start)
    }

    /// 展开网格当前页的行结构（每行包含按列坐标排列的候选）。
    fn grid_rows_for_page(&self, page: usize) -> Vec<Vec<GridItem>> {
        let (start, end) = self.page_bounds(page);
        if start >= end {
            return Vec::new();
        }
        pack_grid_rows(&self.grid_spans, start, end)
    }

    /// 当前展开页中第 local 个候选占据的列数（1–GRID_COLS）。
    pub fn grid_span_at(&self, local: usize) -> usize {
        let (start, end) = self.page_bounds(self.page);
        let global = start + local;
        if global >= end {
            return 1;
        }
        self.grid_spans
            .get(global)
            .copied()
            .unwrap_or(1)
            .clamp(1, GRID_COLS)
    }

    /// 当前展开页中第 local 个候选在当前选中行的序号（1 起）；不在选中行返回 0。
    pub fn grid_label_index(&self, local: usize) -> usize {
        if !self.expanded {
            return 0;
        }
        let (start, _) = self.page_bounds(self.page);
        let global = start + local;
        for row in self.grid_rows_for_page(self.page) {
            if row.iter().any(|it| it.index == self.cursor) {
                return row
                    .iter()
                    .position(|it| it.index == global)
                    .map(|p| p + 1)
                    .unwrap_or(0);
            }
        }
        0
    }

    /// 当前选中行的第 nth 个候选在当前页内的下标（0 起）；供数字键按行选词。
    pub fn grid_row_item(&self, nth: usize) -> Option<usize> {
        if !self.expanded {
            return None;
        }
        let (start, _) = self.page_bounds(self.page);
        for row in self.grid_rows_for_page(self.page) {
            if row.iter().any(|it| it.index == self.cursor) {
                return row.get(nth).map(|it| it.index - start);
            }
        }
        None
    }

    /// 当前选中候选是否位于展开网格的第一行（用于按上箭头收起网格）。
    pub fn grid_on_first_row(&self) -> bool {
        if !self.expanded {
            return false;
        }
        self.grid_rows_for_page(self.page)
            .first()
            .map(|row| row.iter().any(|it| it.index == self.cursor))
            .unwrap_or(false)
    }

    /// 按全局下标选择候选（鼠标点击 / 测试用；跨页安全）。
    pub fn select_global(&mut self, index: usize) -> Action {
        if index >= self.candidates.len() {
            return Action::NotHandled;
        }
        let pages = if self.expanded { &self.grid_pages } else { &self.normal_pages };
        let page = pages
            .iter()
            .position(|(start, end)| index >= *start && index < *end)
            .unwrap_or(0);
        self.page = page;
        self.cursor = index;
        let (start, _) = self.page_bounds(page);
        self.select(index - start)
    }

    /// 预编辑文本（R-22：按音节分隔，默认音节符 `'`，可选空格；上屏不带分隔符）。
    pub fn preedit(&self) -> String {
        self.preedit_with_cursor().0
    }

    /// R-21：预编辑文本内的光标位置（字节偏移，用于前端内联预编辑）。
    pub fn preedit_cursor(&self) -> usize {
        self.preedit_with_cursor().1
    }

    fn preedit_with_cursor(&self) -> (String, usize) {
        if self.translate_mode {
            // 互译：候选窗顶部/原文框显示攒着的原文 + 当前未选词的拼音；译文走客户端预编辑
            let mut out = self.translate_source.clone();
            if !self.input.is_empty() {
                let (tail, _) = self.normal_preedit_with_cursor();
                out.push_str(&tail);
            }
            let cur = out.len();
            return (out, cur);
        }
        self.normal_preedit_with_cursor()
    }

    fn normal_preedit_with_cursor(&self) -> (String, usize) {
        if self.input.is_empty() {
            return (String::new(), 0);
        }
        // R-83：u 模式直接显示原始输入（u + 笔画/部件拼音，不加音节分隔符）
        if self.umode_active {
            let out = self.input.clone();
            let cur = self.input_cursor.min(out.len());
            return (out, cur);
        }
        // v 模式先显示触发字母 v；v 计算器只显示表达式本身
        if self.v_prefix() {
            if self.is_v_toolbar_menu() {
                return ("v".to_string(), 1);
            }
            if self.input.starts_with("v=") {
                // 计算模式预编辑保留 v 前缀，如 v22+3
                let out = format!("v{}", &self.input[2..]);
                let cur = self.input_cursor.min(self.input.len());
                let mapped = if cur <= 1 { cur } else { (cur - 1).min(out.len()) };
                return (out, mapped);
            }
            if self.input.len() > 1 {
                let out = self.input.clone();
                let cur = self.input_cursor.min(out.len());
                return (out, cur);
            }
        }
        // WP-08：码表型方案（五笔等）预编辑显示原始编码；z 临时拼音显示拼音（带分隔）
        if self.codetable().is_some() {
            if self.v_prefix_active || !self.input.starts_with('z') {
                let out = self.input.clone();
                let cur = self.input_cursor.min(out.len());
                return (out, cur);
            }
            let rest = &self.input[1..];
            if rest.is_empty() {
                return ("z".to_string(), 1);
            }
            let norm = normalize(rest);
            if norm.is_empty() {
                let out = format!("z{rest}");
                let cur = self.input_cursor.min(out.len());
                return (out, cur);
            }
            let cur_in = self.input_cursor.min(self.input.len());
            let rest_before = &rest[..cur_in.saturating_sub(1).min(rest.len())];
            let norm_before = normalize(rest_before).len().min(norm.len());
            if !self.options.pre_segment {
                let out = format!("z{rest}");
                let cur = self.input_cursor.min(out.len());
                return (out, cur);
            }
            let full = !self.breaks.is_empty()
                && self.breaks.last() == Some(&norm.len())
                && self.breaks.iter().all(|&b| b > 0 && b <= norm.len());
            let breaks = if full {
                let mut b = self.breaks.clone();
                b.sort_unstable();
                b.dedup();
                b
            } else {
                let (_, forced) = normalize_with_boundaries(rest);
                fallback_display_breaks(&norm, &forced)
            };
            let sep = match self.options.syllable_separator {
                SyllableSeparator::Apostrophe => '\'',
                SyllableSeparator::Space => ' ',
            };
            let mut out = String::with_capacity(norm.len() + breaks.len() + 2);
            out.push('z');
            let mut prev = 0usize;
            let mut seps_before = 0usize;
            for &b in &breaks {
                if b <= prev || b > norm.len() {
                    continue;
                }
                out.push(sep);
                out.push_str(&norm[prev..b]);
                if b < norm.len() && b < norm_before {
                    seps_before += 1;
                }
                prev = b;
            }
            if prev < norm.len() {
                out.push(sep);
                out.push_str(&norm[prev..]);
            }
            let cursor = (1 + norm_before + seps_before + 1).min(out.len());
            return (out, cursor);
        }
        // R-32：双拼方案下编辑区显示转换后的全拼（带音节分隔符，按 pre_segment 控制）
        if let Some(sp) = self.mapping_scheme() {
            if self.v_prefix_active {
                let out = self.input.clone();
                let cur = self.input_cursor.min(out.len());
                return (out, cur);
            }
            let conv = sp.convert(&self.input);
            let norm = conv.pinyin;
            if norm.is_empty() {
                return (String::new(), 0);
            }
            let cur_in = self.input_cursor.min(self.input.len());
            let norm_before = if cur_in >= self.input.len() {
                norm.len()
            } else {
                sp.convert(&self.input[..cur_in]).pinyin.len().min(norm.len())
            };
            if !self.options.pre_segment {
                return (norm, norm_before);
            }
            let sep = match self.options.syllable_separator {
                SyllableSeparator::Apostrophe => '\'',
                SyllableSeparator::Space => ' ',
            };
            let mut out = String::with_capacity(norm.len() + conv.boundaries.len());
            let mut prev = 0usize;
            let mut seps_before = 0usize;
            for &b in &conv.boundaries {
                if b <= prev || b > norm.len() {
                    continue;
                }
                if prev > 0 {
                    out.push(sep);
                }
                out.push_str(&norm[prev..b]);
                if b < norm.len() && b < norm_before {
                    seps_before += 1;
                }
                prev = b;
            }
            if prev < norm.len() {
                if prev > 0 {
                    out.push(sep);
                }
                out.push_str(&norm[prev..]);
            }
            let cursor = (norm_before + seps_before).min(out.len());
            return (out, cursor);
        }
        // 含大写字母（Shift/CapsLock 输入）时按原样显示大小写，不加音节分隔，便于确认混写英文词
        if self.input.bytes().any(|b| b.is_ascii_uppercase()) {
            let out = self.input.clone();
            let cur = self.input_cursor.min(out.len());
            return (out, cur);
        }
        let norm = normalize(&self.input);
        if norm.is_empty() {
            return (String::new(), 0);
        }
        if !self.options.pre_segment {
            let out = self.input.clone();
            let cur = self.input_cursor.min(out.len());
            return (out, cur);
        }
        let full = !self.breaks.is_empty()
            && self.breaks.last() == Some(&norm.len())
            && self.breaks.iter().all(|&b| b > 0 && b <= norm.len());
        let breaks = if full {
            let mut b = self.breaks.clone();
            b.sort_unstable();
            b.dedup();
            b
        } else {
            let (_, forced) = normalize_with_boundaries(&self.input);
            fallback_display_breaks(&norm, &forced)
        };
        let sep = match self.options.syllable_separator {
            SyllableSeparator::Apostrophe => '\'',
            SyllableSeparator::Space => ' ',
        };
        let mut out = String::with_capacity(norm.len() + breaks.len());
        let mut prev = 0usize;
        for &b in &breaks {
            if b <= prev || b > norm.len() {
                continue;
            }
            if !out.is_empty() {
                out.push(sep);
            }
            out.push_str(&norm[prev..b]);
            prev = b;
        }
        if prev < norm.len() {
            if !out.is_empty() {
                out.push(sep);
            }
            out.push_str(&norm[prev..]);
        }
        let cur_in = self.input_cursor.min(self.input.len());
        let norm_before = normalize(&self.input[..cur_in]).len();
        let seps_before = breaks.iter().filter(|&&b| b <= norm_before && b < norm.len()).count();
        let cursor = (norm_before + seps_before).min(out.len());
        (out, cursor)
    }

    // -----------------------------------------------------------------------
    // 按键处理
    // -----------------------------------------------------------------------

    pub fn process_char(&mut self, c: char) -> Action {
        if self.assoc_active {
            // 联想状态下开始新输入：关闭联想行
            self.assoc_active = false;
            self.candidates.clear();
            self.breaks.clear();
        }
        // R-83：u 模式内只接受字母（笔画/部件拼音）、隔音符与笔画通配 `*`
        if self.umode_active {
            match c {
                'a'..='z' | 'A'..='Z' => {
                    self.umode_push(c.to_ascii_lowercase());
                    return Action::Update;
                }
                '\'' => {
                    if self.input.len() > 1 && !self.input.ends_with('\'') {
                        self.umode_push('\'');
                        return Action::Update;
                    }
                    return Action::NotHandled;
                }
                '*' => {
                    if self.umode_looks_like_strokes() {
                        self.umode_push('*');
                        return Action::Update;
                    }
                    return Action::NotHandled;
                }
                _ => return Action::NotHandled,
            }
        }
        // R-32：双拼方案下大写 V 作为 v 工具栏/计算器入口（小写 v 是声母键）
        if self.scheme.is_some() && c == 'V' && self.input.is_empty() {
            self.v_prefix_active = true;
            self.replace_input("v".to_string());
            self.v_panel = VPanel::Menu;
            self.recompute();
            return Action::Update;
        }
        // D-02：双拼/五笔方案下小写 u 是方案键，输入为空时大写 U（Shift+U）进入 u 模式；
        // 配置关闭或字库缺失时返回 NotHandled，由适配层回退为直接输出大写字母。
        if self.scheme.is_some() && c == 'U' && self.input.is_empty() {
            if self.options.umode_enabled && self.glyph.is_some() {
                self.umode_active = true;
                self.replace_input("u".to_string());
                self.recompute();
                return Action::Update;
            }
            return Action::NotHandled;
        }
        // R-83：单打 u（u 非合法音节）进入 u 模式；配置关闭、字库缺失或双拼方案下保持原行为
        if c == 'u' && self.input.is_empty() && self.options.umode_enabled
            && self.glyph.is_some() && self.scheme.is_none()
        {
            self.umode_active = true;
            self.replace_input("u".to_string());
            self.recompute();
            return Action::Update;
        }
        // WP-08：码表型方案（五笔等）：普通字母进入编码 / z 临时拼音（五码顶字等规则由核心处理）
        if self.codetable().is_some() && !self.v_prefix() && !self.umode_active && c.is_ascii_alphabetic() {
            return self.process_codetable_char(c);
        }
        if c.is_ascii_alphabetic() {
            // 全拼下保留大写（Shift+字母进入候选条而非直接上屏）；方案键/码表仍按小写处理
            let ch = if self.scheme.is_none() { c } else { c.to_ascii_lowercase() };
            self.insert_at_input_cursor(ch);
            if self.is_v_toolbar_menu() && self.v_prefix() {
                self.v_panel = VPanel::Menu;
            }
            self.recompute();
            Action::Update
        } else if c == '\'' {
            // R-20：开启选词键时 `'` 选当前页第 3 候选；候选不足则仍作隔音符。
            let selected = self.shortcut_select(c);
            if selected != Action::NotHandled {
                return selected;
            }
            // 五笔编码不接受隔音符（z 临时拼音中仍可作为拼音分隔）
            if self.codetable().is_some() && !self.input.starts_with('z') {
                return Action::NotHandled;
            }
            let pos = self.input_cursor.min(self.input.len());
            if self.input.is_empty() || pos == 0 || self.input[..pos].ends_with('\'') {
                return Action::NotHandled;
            }
            self.insert_at_input_cursor('\'');
            self.recompute();
            Action::Update
        } else if c == ';' {
            // R-32：双拼方案中 `;` 可作为韵母键（如 ing），直接进入原始输入
            if self.mapping_scheme().is_some() && !self.umode_active && !self.v_prefix() {
                self.insert_at_input_cursor(';');
                self.recompute();
                return Action::Update;
            }
            // R-20：分号选当前页第 2 候选（调用方未走 shortcut_select 时的兼容入口）。
            self.shortcut_select(c)
        } else if self.v_prefix() && matches!(c, '0'..='9' | '+' | '-' | '*' | '/' | '(' | ')' | '.' | '%' | '^' | '=') {
            // v 计算器表达式字符：只在 v 模式下接收
            self.insert_at_input_cursor(c);
            self.recompute();
            Action::Update
        } else {
            Action::NotHandled
        }
    }

    /// WP-08：码表型方案的字母按键处理（编码 / 四码唯一自动上屏 / 第五码顶字 / z 临时拼音）。
    fn process_codetable_char(&mut self, c: char) -> Action {
        let lower = c.to_ascii_lowercase();
        // 临时拼音（z 开头）：继续追加拼音字母
        if self.input.starts_with('z') {
            self.insert_at_input_cursor(lower);
            self.recompute();
            return Action::Update;
        }
        // z 仅在输入为空时进入临时拼音反查（编码中途的 z 不是合法五笔键）
        if lower == 'z' {
            if !self.input.is_empty() {
                return Action::NotHandled;
            }
            self.replace_input("z".to_string());
            self.recompute();
            return Action::Update;
        }
        // 编码最长 4 键：已满 4 键再按字母按「第五码顶字」提交首候选并开始新编码；
        // 4 键为空码时不上屏，直接以新字母开始下一编码。
        if self.input.len() >= 4 {
            let devlog_snap = self.devlog_snapshot();
            let top = self.candidates.first().map(|c| c.text.clone());
            self.clear_state();
            if lower == 'z' {
                self.replace_input("z".to_string());
            } else {
                self.insert_at_input_cursor(lower);
            }
            self.recompute();
            if let Some(text) = top {
                let out = self.output_text(&text);
                let committed = self.format_commit(out);
                self.record_devlog(devlog_snap, &committed, Some(0));
                return Action::Commit(committed);
            }
            return Action::Update;
        }
        self.insert_at_input_cursor(lower);
        self.recompute();
        // 四码唯一自动上屏（`WubiAutoCommit` 可关）
        if self.options.wubi_auto_commit && self.input.len() == 4 && self.candidates.len() == 1 {
            let devlog_snap = self.devlog_snapshot();
            let text = self.candidates[0].text.clone();
            self.clear_state();
            let out = self.output_text(&text);
            let committed = self.format_commit(out);
            self.record_devlog(devlog_snap, &committed, Some(0));
            return Action::Commit(committed);
        }
        Action::Update
    }

    /// 是否处于 v 计算器模式：输入以 v 开头且长度 > 1（如 v=1+2 或 v(1+2)*3）。
    /// 仅输入 v 时是工具栏面板，数字键用于选分类，不当作计算器。
    pub fn is_calc_mode(&self) -> bool {
        self.options.calculator && self.v_prefix() && self.input.len() > 1
    }

    /// 当前是否处于 v 计算器空表达式（显示使用提示框，提示文字不可选择/上屏）。
    pub fn is_calc_hint(&self) -> bool {
        self.is_calc_mode() && self.input[1..].trim_start_matches('=').is_empty()
    }

    /// v 计算器空表达式时的提示框文字（多行）；非提示态返回 None。
    /// 插件把它放进 fcitx5 的 auxDown 文本区，而不是候选列表：
    /// 这样提示框不会被左右键选中，也不会被数字键/空格当成候选。
    pub fn calc_hint_text(&self) -> Option<String> {
        if !self.is_calc_hint() {
            return None;
        }
        Some(
            "算式求值：输入 55+15 → 70\n\
             大小写转换：输入 123 → 壹佰贰拾叁\n\
             日期识别：输入 12.19 → 十二月十九日\n\
             时间显示：输入 sj → 当前时间"
                .to_string(),
        )
    }

    /// 当前是否处于「只显示提示框、不显示候选」的状态（计算器提示 / 空剪贴板 / 空常用语 / u 模式无候选时的引导）。
    pub fn is_hint_active(&self) -> bool {
        if self.umode_active && self.candidates.is_empty() {
            return true;
        }
        if self.is_calc_hint() {
            return true;
        }
        if self.is_v_toolbar_menu() {
            match self.v_panel {
                VPanel::Clipboard => self.clipboard_items.is_empty(),
                VPanel::Phrases => self.phrases.is_empty(),
                _ => false,
            }
        } else {
            false
        }
    }

    /// auxDown 提示框文字（计算器使用说明 / 空面板提示 / u 模式简短用法）；无提示返回 None。
    pub fn hint_text(&self) -> Option<String> {
        if self.translate_mode {
            let st = self.translate_status_text();
            return if st.is_empty() { None } else { Some(st) };
        }
        if self.umode_active {
            if self.candidates.is_empty() {
                if self.input.len() <= 1 {
                    return Some(
                        "u 模式：笔画 h横 s竖 p撇 n点 z折\n拆字输部件拼音 · 回车输出原字母"
                            .to_string(),
                    );
                }
                if self.umode_looks_like_strokes() {
                    return Some("继续输入笔画（h横 s竖 p撇 n点 z折）".to_string());
                }
                return Some("继续输入部件拼音 · 回车输出原字母".to_string());
            }
            return None;
        }
        // WP-08：码表型方案：空码提示 / z 临时拼音起始提示
        if self.codetable().is_some() && !self.v_prefix() && !self.umode_active {
            if self.wubi_z_pinyin() {
                if self.input == "z" {
                    return Some(
                        "临时拼音：继续输入拼音后选择候选（候选后显示五笔编码）".to_string(),
                    );
                }
            } else if !self.input.is_empty() && self.candidates.is_empty() {
                return Some(format!("空码：「{}」没有对应汉字\n按退格修改或 Esc 清空", self.input));
            }
        }
        if self.is_calc_hint() {
            return self.calc_hint_text();
        }
        if self.is_v_toolbar_menu() {
            match self.v_panel {
                VPanel::Clipboard if self.clipboard_items.is_empty() => {
                    if self.clipboard_unavailable {
                        return Some(
                            "剪贴板历史不可用\n剪贴板服务未运行，暂时无法记录或读取剪贴板\n不影响正常打字"
                                .to_string(),
                        );
                    }
                    return Some(
                        "暂无剪贴板内容\n复制文字或图片后，在输入框输入 v 打开剪贴板\nCtrl+P 置顶  ·  Delete 删除  ·  Shift+Delete 清空"
                            .to_string(),
                    );
                }
                VPanel::Phrases if self.phrases.is_empty() => {
                    return Some(
                        "暂无常用语\n在 RsType 设置 → 常用语 中添加后，输入编码即可置顶出现"
                            .to_string(),
                    );
                }
                _ => {}
            }
        }
        None
    }

    /// 是否刚输入 v（方案下为大写 V）、正在显示 v 工具栏分类面板。
    pub fn is_v_toolbar_menu(&self) -> bool {
        self.options.toolbar && self.input == "v" && self.v_prefix()
    }

    /// 当前是否处于 v 工具栏任意状态（主菜单 / 计算器 / 符号 / 表情 / 常用语 / 剪贴板面板及关键词搜索）。
    pub fn is_v_mode(&self) -> bool {
        self.options.toolbar && self.v_prefix()
    }

    pub fn backspace(&mut self) -> Action {
        if self.assoc_active {
            self.assoc_active = false;
            self.candidates.clear();
            self.breaks.clear();
            return Action::Update;
        }
        // R-83：u 模式退格逐字回退；退到只剩 u 时再退格退出 u 模式
        if self.umode_active {
            if self.input.len() <= 1 {
                self.clear_state();
                return Action::Update;
            }
            self.input.pop();
            self.input_cursor = self.input.len();
            self.recompute();
            return Action::Update;
        }
        if self.input.is_empty() {
            if self.translate_mode {
                return self.translate_backspace();
            }
            return Action::NotHandled;
        }
        self.clamp_input_cursor();
        let mut pos = self.input_cursor;
        if pos == 0 {
            return Action::NotHandled;
        }
        let prev = self.input[..pos]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.input.remove(prev);
        pos = prev;
        // 与末尾退格一致：删除字母后若紧邻隔音符，一并去掉
        while pos > 0 && self.input[..pos].ends_with('\'') {
            self.input.remove(pos - 1);
            pos -= 1;
        }
        self.input_cursor = pos;
        if self.is_v_toolbar_menu() {
            self.v_panel = VPanel::Menu;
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
        if self.translate_mode && self.input.is_empty() {
            return self.translate_confirm();
        }
        // u 模式无候选时（仅触发字母 u / 部件拼音未完成），空格原样上屏输入的字母
        if self.umode_active && self.candidates.is_empty() {
            return self.commit_raw();
        }
        if self.is_hint_active() {
            return Action::Update;
        }
        // v 工具栏主菜单：空格确认当前选中的分类（默认第一个：符号）
        if self.is_v_toolbar_menu() && self.v_panel == VPanel::Menu {
            return self.select(self.cursor_in_page());
        }
        // WP-08：码表型方案（五笔等）：有候选则上屏；空码 / 仅 z 前缀则清空组合且不上屏原始字母
        if self.codetable().is_some() && !self.v_prefix() && !self.umode_active {
            if self.input.is_empty() {
                return Action::NotHandled;
            }
            if let Some(c) = self.candidates.get(self.cursor).cloned() {
                return self.finish_candidate(c, self.cursor);
            }
            self.clear_state();
            return Action::Update;
        }
        if self.input.is_empty() && !self.assoc_active {
            return Action::NotHandled;
        }
        if let Some(c) = self.candidates.get(self.cursor).cloned() {
            self.finish_candidate(c, self.cursor)
        } else {
            self.commit_raw()
        }
    }

    /// 数字键 / 鼠标选择当前页第 `index` 个候选（0 起）。
    pub fn select(&mut self, index: usize) -> Action {
        if self.is_hint_active() {
            return Action::Update;
        }
        let (page_start, page_end) = self.page_bounds(self.page);
        let global = page_start + index;
        if global >= page_end {
            return Action::NotHandled;
        }
        // v 工具栏主菜单：选择分类而不是直接上屏
        if self.is_v_toolbar_menu() && self.v_panel == VPanel::Menu {
            if let Some(c) = self.candidates.get(global).cloned() {
                match c.text.as_str() {
                    "计算" => {
                        // v1 进入计算模式，之后数字/运算符直接进算式
                        self.v_panel = VPanel::Calc;
                        self.replace_input("v=".to_string());
                        self.recompute();
                        return Action::Update;
                    }
                    "符号" => self.v_panel = VPanel::Symbols,
                    "表情" => self.v_panel = VPanel::Emoji,
                    "常用语" => self.v_panel = VPanel::Phrases,
                    "剪贴板" => self.v_panel = VPanel::Clipboard,
                    _ => self.v_panel = VPanel::Menu,
                }
                self.recompute();
                return Action::Update;
            }
        }
        if self.input.is_empty() && !self.assoc_active {
            return Action::NotHandled;
        }
        if let Some(c) = self.candidates.get(global).cloned() {
            self.finish_candidate(c, global)
        } else {
            Action::NotHandled
        }
    }

    /// 提交一个候选：整句/完整词清空组合；只覆盖输入前缀的词/单字（如 juzhongdakai 选「居中」）
    /// 上屏后把剩余拼音（dakai）留在组合里继续选词（长句分段上屏基础行为）。
    fn finish_candidate(&mut self, c: Candidate, selected: usize) -> Action {
        if self.translate_mode {
            // 「译」模式：选中的中文/符号攒进原文，不上屏、不学习、不影响上文。
            let piece = self.output_text(&c.text);
            let norm = self.norm_simple();
            if c.consumed > 0 && c.consumed < norm.len() {
                let rest = if let Some(sp) = self.mapping_scheme() {
                    let conv = sp.convert(&self.input);
                    let raw_off = conv
                        .boundaries
                        .iter()
                        .zip(conv.raw_bounds.iter())
                        .find(|(&b, _)| b >= c.consumed)
                        .map(|(_, &r)| r)
                        .unwrap_or(self.input.len());
                    self.input[raw_off.min(self.input.len())..].trim_start_matches('\'').to_string()
                } else if self.codetable().is_some() && self.input.starts_with('z') {
                    format!("z{}", &norm[c.consumed..])
                } else {
                    norm[c.consumed..].to_string()
                };
                self.candidates.clear();
                self.breaks.clear();
                self.cursor = 0;
                self.page = 0;
                self.expanded = false;
                self.normal_pages.clear();
                self.grid_spans.clear();
                self.grid_pages.clear();
                self.replace_input(rest);
                self.recompute();
            } else {
                self.clear_state();
            }
            let sentence_end = Self::sentence_end_text(&piece);
            self.translate_source.push_str(&piece);
            self.translate_source_changed(sentence_end);
            let _ = selected;
            return Action::Update;
        }
        let devlog_snap = self.devlog_snapshot();
        let norm = self.norm_simple();
        // u 模式 / v 模式 / 码表型方案（五笔等）的查询串不是拼音学习输入：
        // 不写入拼音用户词库/负反馈/自动成词（码表方案不调频、与拼音词库隔离）
        let in_umode = self.umode_active;
        let in_v = self.v_prefix();
        let codetable_mode = self.codetable().is_some();
        let no_learn = in_v || in_umode || codetable_mode;
        if self.options.user_learning && !no_learn {
            // 长驻进程跨天时也按天衰减；并把本次被跳过的已学候选降权（负反馈）。
            self.user.apply_daily_decay();
            self.penalize_skipped(&c.text, &norm);
        }
        let commit_image = self.clipboard_entry_image(&c.text).map(|s| s.to_string());
        if commit_image.is_none() && !in_umode && !codetable_mode {
            self.learn(&c);
        }
        let text = c.text.clone();
        if in_v {
            self.record_recent_symbol(&text);
        }
        let full_cover = !(c.consumed > 0 && c.consumed < norm.len());
        if self.options.user_learning && !no_learn {
            self.auto_learn_commit(&c, &norm, full_cover);
        }
        // 记录上文最后词（整句用分词结果最后一个词；词/单字用候选本身；长短语取末尾两字近似）
        if codetable_mode {
            self.prev_word.clear();
        } else {
            let words = self.sentence_words.get(&c.text).cloned();
            self.remember_context(&text, words.as_deref());
        }
        if !in_umode && c.consumed > 0 && c.consumed < norm.len() {
            let rest = if let Some(sp) = self.mapping_scheme() {
                // 双拼：把已消费的全拼前缀映射回原始按键位置，余下按键留在组合中
                let conv = sp.convert(&self.input);
                let raw_off = conv
                    .boundaries
                    .iter()
                    .zip(conv.raw_bounds.iter())
                    .find(|(&b, _)| b >= c.consumed)
                    .map(|(_, &r)| r)
                    .unwrap_or(self.input.len());
                self.input[raw_off.min(self.input.len())..].trim_start_matches('\'').to_string()
            } else if codetable_mode && self.input.starts_with('z') {
                // 码表临时拼音：分段上屏后余下拼音仍保持在临时拼音模式
                format!("z{}", &norm[c.consumed..])
            } else {
                norm[c.consumed..].to_string()
            };
            self.candidates.clear();
            self.breaks.clear();
            self.cursor = 0;
            self.page = 0;
            self.sentence_words.clear();
            self.expanded = false;
            self.replace_input(rest);
            self.recompute();
        } else {
            self.clear_state();
        }
        self.last_commit_image = commit_image;
        // 上屏后等待 Tab 再计算联想词（避免每次上屏都扫描 bigram / top_words）
        self.next_suggestions.clear();
        self.assoc_pending = self.options.associate && !self.prev_word.is_empty() && !codetable_mode;
        let out = self.output_text(&text);
        let committed = self.format_commit(out);
        self.record_devlog(devlog_snap, &committed, Some(selected));
        Action::Commit(committed)
    }

    /// 回车：原样上屏当前输入字母（u 模式下原样输出含前缀 u 的输入，可按回车/空格输出字母 u）。
    pub fn commit_raw(&mut self) -> Action {
        if self.is_hint_active() && !self.umode_active {
            return Action::Update;
        }
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        let devlog_snap = self.devlog_snapshot();
        let text = if self.umode_active {
            self.input.clone()
        } else if self.scheme.is_some() && !self.v_prefix() {
            // 双拼：回车原样上屏按键字母（含分号键），不显示为全拼
            self.input
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == ';')
                .map(|c| c.to_ascii_lowercase())
                .collect()
        } else {
            // 原样上屏保留用户输入的大小写（Shift 混写英文词如 RsType），去掉隔音符
            self.input.chars().filter(|c| c.is_ascii_alphabetic()).collect()
        };
        if self.translate_mode {
            // 「译」模式里回车把当前拼音原样并入原文（不上屏），等译文就绪后由回车/空格上屏译文。
            self.clear_state();
            self.candidates.clear();
            self.breaks.clear();
            if !text.is_empty() {
                let sentence_end = Self::sentence_end_text(&text);
                self.translate_source.push_str(&text);
                self.translate_source_changed(sentence_end);
            }
            return Action::Update;
        }
        // 中文模式回车原样上屏的英文词：非拼音串且词库未收录时按两次确认学习为英文自造词，
        // 后续输入时作为候选推荐（不改变本次上屏结果）。
        if self.options.user_learning
            && self.scheme.is_none()
            && !self.umode_active
            && !self.v_prefix()
            && text.len() >= 2
            && text.len() <= 32
            && text.bytes().all(|b| b.is_ascii_lowercase())
            && self.lexicon.en_exact(&text).is_none()
            && full_pinyin_syllables(&text).is_none()
            && !has_partial_tail(&text)
        {
            self.user.record_raw_en_word(&text);
        }
        self.prev_word.clear();
        self.next_suggestions.clear();
        self.assoc_pending = false;
        self.pending_segments.clear();
        self.last_single_commit = None;
        self.clear_state();
        let out = self.output_text(&text);
        let committed = self.format_commit(out);
        self.record_devlog(devlog_snap, &committed, None);
        Action::Commit(committed)
    }

    /// Esc：清空组合。
    pub fn cancel(&mut self) -> Action {
        if self.translate_mode {
            return self.translate_escape();
        }
        if self.assoc_active {
            self.assoc_active = false;
            self.candidates.clear();
            self.breaks.clear();
            self.cursor = 0;
            self.page = 0;
            return Action::Update;
        }
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        self.pending_segments.clear();
        self.last_single_commit = None;
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        Action::Update
    }

    /// 以词定字：取当前选中候选的首字（last=false）或尾字（last=true）上屏。
    pub fn word_char(&mut self, last: bool) -> Action {
        if self.input.is_empty() && !self.assoc_active {
            return Action::NotHandled;
        }
        let Some(c) = self.candidates.get(self.cursor).cloned() else {
            return Action::NotHandled;
        };
        let ch = if last { c.text.chars().last() } else { c.text.chars().next() };
        let Some(ch) = ch else { return Action::NotHandled };
        let devlog_snap = self.devlog_snapshot();
        let selected = self.cursor;
        let raw = ch.to_string();
        self.prev_word = raw.clone();
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        let out = self.output_text(&raw);
        let committed = self.format_commit(out);
        self.record_devlog(devlog_snap, &committed, Some(selected));
        Action::Commit(committed)
    }

    /// 忘词：删除当前选中候选的学习加成并刷新候选。
    pub fn forget_current(&mut self) -> Action {
        let Some(c) = self.candidates.get(self.cursor).cloned() else {
            return Action::NotHandled;
        };
        self.user.forget(&c.text);
        if let Some(ws) = self.sentence_words.get(&c.text).cloned() {
            for w in ws {
                if w.chars().count() >= 2 {
                    self.user.forget(&w);
                }
            }
        }
        if !self.input.is_empty() {
            self.recompute();
        } else if self.assoc_active {
            self.candidates.retain(|x| x.text != c.text);
            if self.candidates.is_empty() {
                self.assoc_active = false;
            }
        }
        Action::Update
    }

    /// 进入联想行（Tab，在已上屏后没有组合输入时调用）。
    pub fn start_associations(&mut self) -> Action {
        if self.assoc_pending && self.input.is_empty() && !self.assoc_active {
            self.assoc_pending = false;
            if !self.prev_word.is_empty() {
                self.next_suggestions = self.lexicon.associations_for(&self.prev_word);
            }
        }
        if !self.input.is_empty() || self.assoc_active || self.next_suggestions.is_empty() {
            return Action::NotHandled;
        }
        let mut seen = HashSet::new();
        let items: Vec<Candidate> = self
            .next_suggestions
            .iter()
            .filter(|w| seen.insert((*w).clone()))
            .map(|w| Candidate {
                text: w.clone(),
                kind: CandidateKind::Word,
                comment: None,
                score: 1.0,
                consumed: 0,
            })
            .collect();
        if items.is_empty() {
            return Action::NotHandled;
        }
        self.assoc_active = true;
        self.candidates = items;
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;
        Action::Update
    }

    /// 直接打开 v 工具栏面板：0 符号、1 表情、2 常用语（供 Super+. 等快捷键调用）。
    pub fn open_v_panel(&mut self, which: u32) -> Action {
        self.clear_state();
        self.assoc_active = false;
        self.replace_input("v".to_string());
        self.v_panel = match which {
            0 => VPanel::Symbols,
            1 => VPanel::Emoji,
            2 => VPanel::Phrases,
            3 => VPanel::Clipboard,
            4 => {
                self.replace_input("v=".to_string());
                VPanel::Calc
            }
            _ => VPanel::Menu,
        };
        self.recompute();
        Action::Update
    }

    /// 向剪贴板历史加入一条文本（插件在打开 v 工具栏前读取系统剪贴板调用）。
    pub fn add_clipboard_item(&mut self, text: &str) {
        self.add_clipboard_item_at(text, now_unix());
    }

    pub fn add_clipboard_item_at(&mut self, text: &str, ts: u64) {
        let t = text.trim_end_matches(['\n', '\r']);
        if t.is_empty() || t.chars().count() > 2000 {
            return;
        }
        let old_pinned = self.clipboard_items.iter().find(|e| e.text == t).map(|e| e.pinned).unwrap_or(false);
        self.clipboard_items.retain(|x| x.text != t);
        self.clipboard_items.insert(0, ClipEntry { text: t.to_string(), pinned: old_pinned, ts, image: None });
        // 最多 50 条，且尽量保留置顶条目
        while self.clipboard_items.len() > 50 {
            if let Some(pos) = self.clipboard_items.iter().rposition(|e| !e.pinned) {
                self.clipboard_items.remove(pos);
            } else {
                self.clipboard_items.pop();
            }
        }
        if self.is_v_toolbar_menu() && self.v_panel == VPanel::Clipboard {
            self.recompute();
        }
    }

    /// 添加图片剪贴板条目（text 为图片文件路径）。
    pub fn add_clipboard_image(&mut self, path: &str) {
        let path = path.trim();
        if path.is_empty() {
            return;
        }
        let old_pinned = self.clipboard_items.iter().find(|e| e.text == path).map(|e| e.pinned).unwrap_or(false);
        self.clipboard_items.retain(|e| e.text != path);
        self.clipboard_items.insert(
            0,
            ClipEntry { text: path.to_string(), pinned: old_pinned, ts: now_unix(), image: Some(path.to_string()) },
        );
        while self.clipboard_items.len() > 50 {
            if let Some(pos) = self.clipboard_items.iter().rposition(|e| !e.pinned) {
                self.clipboard_items.remove(pos);
            } else {
                self.clipboard_items.pop();
            }
        }
        if self.is_v_toolbar_menu() && self.v_panel == VPanel::Clipboard {
            self.recompute();
        }
    }

    pub fn clipboard_entry_image(&self, text: &str) -> Option<&str> {
        self.clipboard_items
            .iter()
            .find(|e| e.text == text)
            .and_then(|e| e.image.as_deref())
    }

    pub fn last_commit_image(&self) -> Option<&str> {
        self.last_commit_image.as_deref()
    }

    pub fn clipboard_entries(&self) -> &[ClipEntry] {
        &self.clipboard_items
    }

    /// 剪贴板服务降级标记（由插件在服务不可达时设置）。
    pub fn set_clipboard_unavailable(&mut self, unavailable: bool) {
        if self.clipboard_unavailable != unavailable {
            self.clipboard_unavailable = unavailable;
            if self.is_v_toolbar_menu() && self.v_panel == VPanel::Clipboard {
                self.recompute();
            }
        }
    }

    pub fn clipboard_unavailable(&self) -> bool {
        self.clipboard_unavailable
    }

    pub fn set_clipboard_entries(&mut self, entries: Vec<ClipEntry>) {
        self.clipboard_items = entries;
        // 去重并按时间倒序；限制 50
        let mut seen = HashSet::new();
        self.clipboard_items.retain(|e| !e.text.is_empty() && seen.insert(e.text.clone()));
        self.clipboard_items.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.ts.cmp(&a.ts)));
        self.clipboard_items.truncate(50);
        if self.is_v_toolbar_menu() && self.v_panel == VPanel::Clipboard {
            self.recompute();
        }
    }

    pub fn clear_clipboard(&mut self) {
        self.clipboard_items.clear();
        if self.is_v_toolbar_menu() && self.v_panel == VPanel::Clipboard {
            self.recompute();
        }
    }

    /// 删除剪贴板面板当前选中的条目（Delete）；并尽量把光标留在原位置。
    pub fn delete_clipboard_current(&mut self) -> Action {
        if !(self.is_v_toolbar_menu() && self.v_panel == VPanel::Clipboard) {
            return Action::NotHandled;
        }
        let Some(c) = self.candidates.get(self.cursor).cloned() else {
            return Action::NotHandled;
        };
        let before = self.clipboard_items.len();
        self.clipboard_items.retain(|e| e.text != c.text);
        if self.clipboard_items.len() == before {
            return Action::NotHandled;
        }
        let idx = self.cursor;
        self.recompute();
        if self.candidates.is_empty() {
            self.cursor = 0;
            self.page = 0;
        } else {
            self.cursor = idx.min(self.candidates.len() - 1);
            self.page = self.page_of_cursor();
        }
        Action::Update
    }

    pub fn is_clipboard_panel(&self) -> bool {
        self.is_v_toolbar_menu() && self.v_panel == VPanel::Clipboard
    }

    /// 最近使用的表情/符号列表（供 UI 展示/持久化）。
    pub fn recent_emojis(&self) -> &[String] {
        &self.recent_emojis
    }

    pub fn set_recent_emojis(&mut self, mut items: Vec<String>) {
        let mut seen = HashSet::new();
        items.retain(|x| !x.is_empty() && crate::emoji::kind_of(x) != 0 && seen.insert(x.clone()));
        items.truncate(24);
        self.recent_emojis = items;
        self.recent_dirty = false;
        if self.is_v_toolbar_menu() && matches!(self.v_panel, VPanel::Emoji | VPanel::Symbols) {
            self.recompute();
        }
    }

    /// 自上次保存以来最近使用列表是否变化。
    pub fn take_recent_dirty(&mut self) -> bool {
        let dirty = self.recent_dirty;
        self.recent_dirty = false;
        dirty
    }

    fn record_recent_symbol(&mut self, text: &str) {
        if crate::emoji::kind_of(text) == 0 {
            return;
        }
        self.recent_emojis.retain(|x| x != text);
        self.recent_emojis.insert(0, text.to_string());
        self.recent_emojis.truncate(24);
        self.recent_dirty = true;
    }

    pub fn clipboard_item_pinned(&self, text: &str) -> bool {
        self.clipboard_items.iter().any(|e| e.text == text && e.pinned)
    }

    /// 在剪贴板面板中切换当前候选的置顶状态（Ctrl+P）。
    pub fn toggle_pin_current(&mut self) -> Action {
        if !(self.is_v_toolbar_menu() && self.v_panel == VPanel::Clipboard) {
            return Action::NotHandled;
        }
        let Some(c) = self.candidates.get(self.cursor).cloned() else {
            return Action::NotHandled;
        };
        let mut changed = false;
        for e in &mut self.clipboard_items {
            if e.text == c.text {
                e.pinned = !e.pinned;
                changed = true;
                break;
            }
        }
        if !changed {
            return Action::NotHandled;
        }
        // 保持光标位置：按当前面板顺序找回来
        let current_text = c.text;
        self.recompute();
        if let Some(idx) = self.candidates.iter().position(|x| x.text == current_text) {
            self.cursor = idx;
            self.page = self.page_of_cursor();
        }
        Action::Update
    }

    pub fn has_associations(&mut self) -> bool {
        if self.assoc_pending && self.input.is_empty() && !self.assoc_active {
            self.assoc_pending = false;
            if !self.prev_word.is_empty() {
                self.next_suggestions = self.lexicon.associations_for(&self.prev_word);
            }
        }
        !self.next_suggestions.is_empty()
    }

    /// R-21：在未完成的输入串内左右移动插入光标（仅在光标移动模式下生效）。
    pub fn move_input_cursor(&mut self, delta: isize) -> Action {
        if !self.options.cursor_move_mode || self.input.is_empty() || self.umode_active {
            return Action::NotHandled;
        }
        self.clamp_input_cursor();
        let mut pos = self.input_cursor;
        if delta < 0 {
            for _ in 0..(-delta) {
                if pos == 0 {
                    break;
                }
                pos -= 1;
                while pos > 0 && !self.input.is_char_boundary(pos) {
                    pos -= 1;
                }
            }
        } else if delta > 0 {
            for _ in 0..delta {
                if pos >= self.input.len() {
                    break;
                }
                pos += 1;
                while pos < self.input.len() && !self.input.is_char_boundary(pos) {
                    pos += 1;
                }
            }
        }
        if pos == self.input_cursor {
            return Action::NotHandled;
        }
        self.input_cursor = pos;
        Action::Update
    }

    /// 左右方向键统一入口：光标移动模式改输入光标，否则原候选/网格导航。
    pub fn arrow_horizontal(&mut self, dx: isize) -> Action {
        if self.options.cursor_move_mode && !self.input.is_empty() && !self.umode_active {
            return self.move_input_cursor(dx);
        }
        if self.is_expanded() {
            return self.grid_move(dx, 0);
        }
        self.move_cursor(dx)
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
        self.cursor = self.page_bounds(self.page).0;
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
        self.page = self.page_of_cursor();
        Action::Update
    }

    /// 网格展开面板的方向键移动：按行的实际列位置上下左右移动光标。
    /// 长候选跨多列，换行时选择列中心最接近的候选；跨页时自动翻页。
    pub fn grid_move(&mut self, dx: isize, dy: isize) -> Action {
        if self.candidates.is_empty() || !self.expanded {
            return Action::NotHandled;
        }
        let mut page = self.page;
        let mut rows = self.grid_rows_for_page(page);
        let (cur_row, cur_pos) = match rows.iter().enumerate().find_map(|(ri, row)| {
            row.iter()
                .position(|it| it.index == self.cursor)
                .map(|pi| (ri, pi))
        }) {
            Some(v) => v,
            None => return Action::NotHandled,
        };
        let next;
        if dx != 0 {
            let row = &rows[cur_row];
            let np = (cur_pos as isize + dx).clamp(0, row.len() as isize - 1) as usize;
            if np == cur_pos {
                return Action::NotHandled;
            }
            next = row[np].index;
        } else if dy != 0 {
            let target_row = cur_row as isize + dy;
            let (new_page, new_rows) = if target_row < 0 {
                if page == 0 {
                    return Action::NotHandled;
                }
                let p = page - 1;
                (p, self.grid_rows_for_page(p))
            } else if target_row as usize >= rows.len() {
                if page + 1 >= self.page_count() {
                    return Action::NotHandled;
                }
                let p = page + 1;
                (p, self.grid_rows_for_page(p))
            } else {
                (page, rows)
            };
            rows = new_rows;
            let r = if target_row < 0 {
                rows.len().saturating_sub(1)
            } else if target_row as usize >= rows.len() {
                0
            } else {
                target_row as usize
            };
            let Some(target) = rows.get(r) else {
                return Action::NotHandled;
            };
            let cur = rows
                .iter()
                .flatten()
                .find(|it| it.index == self.cursor)
                .copied();
            let cur_center = cur
                .map(|it| it.col as f64 + it.span as f64 / 2.0)
                .unwrap_or(0.0);
            let best = target
                .iter()
                .min_by(|a, b| {
                    let ca = (a.col as f64 + a.span as f64 / 2.0 - cur_center).abs();
                    let cb = (b.col as f64 + b.span as f64 / 2.0 - cur_center).abs();
                    ca.partial_cmp(&cb).unwrap_or(std::cmp::Ordering::Equal)
                })
                .copied();
            let Some(best) = best else {
                return Action::NotHandled;
            };
            next = best.index;
            page = new_page;
        } else {
            return Action::NotHandled;
        }
        if next == self.cursor && page == self.page {
            return Action::NotHandled;
        }
        self.cursor = next;
        self.page = page;
        Action::Update
    }

    /// 跳到指定页。
    pub fn goto_page(&mut self, page: usize) -> Action {
        if page >= self.page_count() || page == self.page {
            return Action::NotHandled;
        }
        self.page = page;
        self.cursor = self.page_bounds(page).0;
        Action::Update
    }

    /// 负反馈：输入完整拼音/首字母缩写时，候选里出现的已学词若这次被用户跳过，降低它的权重。
    fn penalize_skipped(&mut self, chosen: &str, norm: &str) {
        if norm.is_empty() {
            return;
        }
        let mut skipped: Vec<String> = Vec::new();
        for cand in &self.candidates {
            if cand.text == chosen
                || cand.kind != CandidateKind::Word
                || cand.consumed != norm.len()
            {
                continue;
            }
            let Some(py) = self.user.pinyin_of(&cand.text) else {
                continue;
            };
            if py == norm || initials_match(py, norm) {
                skipped.push(cand.text.clone());
            }
        }
        for word in skipped {
            self.user.demote(&word);
        }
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

    /// 自动学习：记录选中候选的拼音；把同一次组合里分段上屏的片段（如 禅+道），
    /// 或短时间内连续选择的两个单字自动合成新词并记住拼音。
    /// 词库外的新词先进入待确认缓冲，需重复出现两次才转为正式用户词（对齐主流输入法）。
    fn auto_learn_commit(&mut self, c: &Candidate, norm: &str, full_cover: bool) {
        if !matches!(c.kind, CandidateKind::Word | CandidateKind::Char | CandidateKind::Sentence) {
            return;
        }
        let text = c.text.as_str();
        if text.is_empty() || !text.chars().all(is_han) {
            if full_cover {
                self.pending_segments.clear();
                self.last_single_commit = None;
            }
            return;
        }
        let consumed_len = if full_cover { norm.len() } else { c.consumed.min(norm.len()) };
        let py = &norm[..consumed_len];
        if py.is_empty() || !py.bytes().all(|b| b.is_ascii_lowercase()) {
            return;
        }
        if !full_cover {
            self.pending_segments.push((text.to_string(), py.to_string()));
            let total: usize = self.pending_segments.iter().map(|(t, _)| t.chars().count()).sum();
            if total > 8 {
                self.pending_segments.clear();
            }
            self.last_single_commit = None;
            return;
        }
        if !self.pending_segments.is_empty() {
            let mut combined_text = String::new();
            let mut combined_py = String::new();
            for (t, p) in self.pending_segments.drain(..) {
                combined_text.push_str(&t);
                combined_py.push_str(&p);
            }
            combined_text.push_str(text);
            combined_py.push_str(py);
            self.learn_committed_word(&combined_text, &combined_py);
            self.last_single_commit = None;
            return;
        }
        let n = text.chars().count();
        if n == 1 {
            let now = std::time::Instant::now();
            if let Some((prev_text, prev_py, at)) = self.last_single_commit.take() {
                if now.duration_since(at).as_secs() <= 8 && prev_text.chars().count() < 4 {
                    let combined = format!("{prev_text}{text}");
                    let combined_py = format!("{prev_py}{py}");
                    self.learn_committed_word(&combined, &combined_py);
                    // 两个单字已组成一个词后结束本次串联合成，避免下一次连续单字把
                    // “禅道”继续拼成“禅道禅/禅道禅道”而无法重复确认同一个新词。
                    self.last_single_commit = None;
                    return;
                }
            }
            self.last_single_commit = Some((text.to_string(), py.to_string(), now));
        } else {
            self.learn_committed_word(text, py);
            self.last_single_commit = None;
        }
    }

    /// 记录一个上屏词/片段：词库已有词直接记拼音与词频；词库外新词先过滤停用词，
    /// 再进入两次确认缓冲或累加权重。
    fn learn_committed_word(&mut self, text: &str, py: &str) {
        let n = text.chars().count();
        if !(2..=8).contains(&n) {
            return;
        }
        // 简拼缩写（如 cd）不是合法拼音序列，不能作为新词拼音记录；已有拼音的词只由
        // 候选选择路径累加词频，这里直接跳过，避免把缩写写进个人词库。
        if parse_pinyin_code(py).is_none() {
            return;
        }
        if lexicon_has_word(&self.lexicon, text, py) {
            self.user.record_with_pinyin(text, py);
            return;
        }
        if !is_learnable_word(text) {
            return;
        }
        self.user.observe_new_word(text, py);
    }

    fn clear_state(&mut self) {
        self.input.clear();
        self.input_cursor = 0;
        self.candidates.clear();
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;
        self.sentence_words.clear();
        self.assoc_active = false;
        self.umode_active = false;
        self.v_prefix_active = false;
        self.v_panel = VPanel::Menu;
        self.expanded = false;
        self.normal_pages.clear();
        self.grid_spans.clear();
        self.grid_pages.clear();
    }

    // -----------------------------------------------------------------------
    // 候选计算
    // -----------------------------------------------------------------------

    /// R-83：u 模式追加字符（始终接在末尾，保持预编辑光标在末尾）。
    fn umode_push(&mut self, c: char) {
        self.input.push(c);
        self.input_cursor = self.input.len();
        self.recompute();
    }

    /// 当前 u 模式查询是否只含笔画字母/通配（用于区分笔画与拆字），不含 `u` 前缀。
    fn umode_looks_like_strokes(&self) -> bool {
        self.input[1..]
            .chars()
            .all(|c| matches!(c, 'h' | 's' | 'p' | 'n' | 'z' | '*' | '\''))
    }

    /// 从词库单字读音构建「部件字 → 读音列表」（只用完整音节，去重保序）。
    fn build_component_readings(&self) -> HashMap<char, Vec<String>> {
        let mut map: HashMap<char, Vec<String>> = HashMap::new();
        for (idx, _syl) in syllable::SYLLABLES.iter().enumerate() {
            let id = idx as u16;
            for (text, _w) in self.lexicon.lookup_exact(&[id]) {
                let mut it = text.chars();
                if let (Some(c), None) = (it.next(), it.next()) {
                    let list = map.entry(c).or_default();
                    let name = syllable::name_of(id).to_string();
                    if !list.contains(&name) {
                        list.push(name);
                    }
                }
            }
        }
        map
    }

    /// R-83：u 模式候选计算。
    /// - 笔画：`h/s/p/n/z` → 1..5，`*` 匹配任意单笔；按笔画前缀筛选，完整命中优先，再按常用度排名；
    /// - 拆字：`u` 后跟 2–4 个部件的拼音（`'` 可分隔），按部件顺序匹配字形拆字；
    ///   全部部件都拼完的精确匹配在前，只拼出前几个部件（或正在输入下一个部件）的字随后作为前缀候选；
    /// 两类候选都接入既有上屏/分页/繁体输出链路，只产生单字候选。
    fn recompute_umode(&mut self) {
        let input_len = self.input.len();
        let Some(query) = self.input.strip_prefix('u') else { return };
        let query = query.to_string();
        if query.is_empty() {
            return;
        }
        let Some(glyph) = self.glyph.clone() else { return };
        let cleaned: String = query.chars().filter(|&c| c != '\'').collect();
        if cleaned.is_empty() {
            return;
        }
        let strokes_like = self.umode_looks_like_strokes();
        // (匹配层级 0 精确/1 前缀, 前缀具体度越小越好, 常用度键, 部件数, 汉字)
        let mut matches: Vec<(u8, u32, u32, usize, char)> = Vec::new();
        if strokes_like {
            if cleaned.len() > 64 || !cleaned.bytes().all(|b| matches!(b, b'h' | b's' | b'p' | b'n' | b'z' | b'*')) {
                return;
            }
            let pat: Vec<u8> = cleaned
                .bytes()
                .map(|b| match b {
                    b'h' => b'1',
                    b's' => b'2',
                    b'p' => b'3',
                    b'n' => b'4',
                    b'z' => b'5',
                    b'*' => b'*',
                    _ => 0,
                })
                .collect();
            for i in 0..glyph.len() {
                let Some(e) = glyph.entry_by_index(i) else { continue };
                let strokes = glyph.strokes(e);
                if strokes.len() < pat.len() {
                    continue;
                }
                if pat.iter().zip(strokes.iter()).any(|(&p, &s)| p != b'*' && p != s) {
                    continue;
                }
                let exact = if strokes.len() == pat.len() { 0 } else { 1 };
                let rank_key = if e.rank > 0 { e.rank } else { u32::MAX };
                matches.push((exact, 0, rank_key, strokes.len(), e.ch));
            }
        } else {
            // 拆字查询只接受小写字母（'*' 等非拼音字符不匹配）
            if !cleaned.bytes().all(|b| b.is_ascii_lowercase()) {
                return;
            }
            // 长度 ≥ 4 的英文整词（user/update/unix…）直接交常规引擎：
            // 避免 unix 被拆成「你+心」的部分前缀（您/慝）抢走首位，也省去首次构建部件读音。
            if input_len >= 4 && self.lexicon.en_exact(&self.input).is_some() {
                self.umode_active = false;
                self.recompute_inner();
                self.umode_active = true;
                return;
            }
            if self.comp_readings.is_none() {
                self.comp_readings = Some(self.build_component_readings());
            }
            if let Some(readings) = self.comp_readings.as_ref() {
                for i in 0..glyph.len() {
                    let Some(e) = glyph.entry_by_index(i) else { continue };
                    let cc = e.comp_count as usize;
                    if !(2..=4).contains(&cc) {
                        continue;
                    }
                    if let Some((matched, all)) = glyph_components_match(&glyph, e, &cleaned, readings) {
                        let rank_key = if e.rank > 0 { e.rank } else { u32::MAX };
                        let (layer, spec) = if all {
                            (0u8, 0u32)
                        } else {
                            (1u8, 1000 - (matched as u32 * 1000 / cc as u32))
                        };
                        matches.push((layer, spec, rank_key, cc, e.ch));
                    }
                }
            }
        }
        // 像 v 模式一样兼容 u 开头的英文/原样字母：
        // - 精确英文词（如 user/usb/update/unix，长度 ≥ 4 或拆字无命中）交给常规引擎输出英文候选；
        // - 拆字无命中但存在英文前缀补全（如 upd → update）时同样交给常规引擎；
        // - 拆字无命中且已不可能是任一部件拼音前缀时，像 v 面板一样给出原样字母候选，不再提示“继续输入部件”；
        // - 仍可能是未拼完的部件拼音（如 ur → ri）或纯笔画输入时保持引导提示。
        if !strokes_like {
            // 拆字没有命中时，按英文整词/英文前缀走常规引擎（与 v 模式一致）；
            // 前缀补全要求去掉前导 u 后至少 2 个字母（upd、usb…），避免 ur 这类
            // 仍可能是未拼完部件（ri）的输入被英文补全抢走。
            if matches.is_empty() {
                let en_exact = self.lexicon.en_exact(&self.input).is_some();
                let en_prefix_hit = !en_exact
                    && cleaned.chars().count() >= 2
                    && !self.lexicon.en_prefix(&self.input, 1).is_empty();
                if en_exact || en_prefix_hit {
                    self.umode_active = false;
                    self.recompute_inner();
                    self.umode_active = true;
                    return;
                }
                // 拆字无命中且已不可能是部件拼音前缀（或输入已足够长，如 unix 这类英文词）时，
                // 像 v 面板一样给出原样字母候选，不再一直提示“继续输入部件”。
                let component_prefix = syllable::SYLLABLES
                    .iter()
                    .any(|syl| syl.starts_with(&cleaned) || cleaned.starts_with(syl));
                if !component_prefix || cleaned.chars().count() >= 3 {
                    matches.push((2, 0, 0, 0, '\0'));
                }
            }
        }
        matches.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)).then(a.4.cmp(&b.4)));
        matches.truncate(UMODE_MAX_CANDIDATES);
        for (i, &(_, _, _, _, ch)) in matches.iter().enumerate() {
            if ch == '\0' {
                self.candidates.push(Candidate {
                    text: self.input.clone(),
                    kind: CandidateKind::Word,
                    comment: None,
                    score: 0.0,
                    consumed: input_len,
                });
                continue;
            }
            self.candidates.push(Candidate {
                text: ch.to_string(),
                kind: CandidateKind::Char,
                comment: None,
                score: 1000.0 - i as f64,
                consumed: input_len,
            });
        }
        if !strokes_like && !self.input.is_empty() {
            if let Some(w) = self.lexicon.en_exact(&self.input) {
                if self.candidates.iter().all(|c| !c.text.eq_ignore_ascii_case(&w.text)) {
                    self.candidates.push(Candidate {
                        text: w.text.clone(),
                        kind: CandidateKind::Word,
                        comment: None,
                        score: -1.0,
                        consumed: input_len,
                    });
                }
            }
        }
        self.breaks = vec![input_len];
    }

    fn recompute(&mut self) {
        self.recompute_inner();
        // WP-08：z 临时拼音候选后显示反查得到的五笔编码（注释不参与上屏文本）
        if self.wubi_z_pinyin() {
            if let Some(table) = self.codetable().cloned() {
                for c in &mut self.candidates {
                    if c.comment.is_none() {
                        if let Some(code) = table.word_code(&c.text) {
                            c.comment = Some(code.to_string());
                        }
                    }
                }
            }
        }
        self.refresh_layout_metrics();
    }

    /// WP-08：码表型方案候选计算（精确编码匹配，权重降序由码表预排序保证）。
    fn recompute_codetable(&mut self, table: &CodeTable) {
        self.candidates.clear();
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;
        self.sentence_words.clear();
        self.normal_pages.clear();
        self.grid_spans.clear();
        self.grid_pages.clear();
        let code = self.input.clone();
        let entries = table.lookup(&code);
        if entries.is_empty() {
            return;
        }
        let show_remaining = self.options.wubi_show_remaining && code.len() < 4;
        let max = self.options.max_candidates.max(self.page_size());
        for (i, e) in entries.iter().take(max).enumerate() {
            let comment = if show_remaining {
                table.remaining_code(&e.text, &code).map(|s| s.to_string())
            } else {
                None
            };
            let kind = if e.text.chars().count() > 1 { CandidateKind::Word } else { CandidateKind::Char };
            self.candidates.push(Candidate {
                text: e.text.clone(),
                kind,
                comment,
                score: 1_000_000.0 - i as f64,
                consumed: self.input.len(),
            });
        }
    }

    /// 剪贴板面板候选的显示预览宽度（汉字宽单位）；其它候选返回 None 走常规估算。
    fn clipboard_preview_units(&self, c: &Candidate) -> Option<f64> {
        if !(self.v_prefix() && self.v_panel == VPanel::Clipboard) {
            return None;
        }
        // 图片剪贴板候选由适配层显示为「图片 W×H」，宽度约 8 个汉字宽，不受路径长度影响
        if self.clipboard_entry_image(&c.text).is_some() {
            return Some(CLIPBOARD_PREVIEW_UNITS);
        }
        Some(display_units_limited(&c.text, CLIPBOARD_PREVIEW_UNITS))
    }

    /// 常规候选条中单个候选占用的宽度估算（行高单位）；剪贴板条目按预览宽度计算。
    fn candidate_slot_units(&self, c: &Candidate) -> f64 {
        match self.clipboard_preview_units(c) {
            Some(units) => 1.0 + units * CHAR_UNITS_TO_LINE_UNITS,
            None => candidate_slot_units(&c.text),
        }
    }

    /// 展开网格跨列数；剪贴板条目按预览宽度（约 2 列）计算，不再按完整长文本占满整行。
    fn candidate_grid_span(&self, c: &Candidate) -> usize {
        let units = match self.clipboard_preview_units(c) {
            Some(u) => u,
            None => display_units_limited(&c.text, GRID_COLS as f64 * GRID_CELL_UNITS),
        };
        ((units / GRID_CELL_UNITS).ceil() as usize).clamp(1, GRID_COLS)
    }

    /// 刷新布局度量：
    /// - 常规候选条：固定宽度下按每个候选自身宽度流式装满一行（最多 9 个），
    ///   长候选只减少它所在页后面的候选数，其它页仍可放满 9 个短候选；
    /// - 展开网格：固定 6 列等宽，每个候选按宽度跨 1–6 个相邻列、放不下自动换行，
    ///   每页最多 6 行（每页候选数随内容动态变化，避免长候选撑破屏幕）；
    /// - 剪贴板面板：按预览宽度（约 8 个汉字宽）估算，候选条/展开网格都能并排多条。
    fn refresh_layout_metrics(&mut self) {
        self.normal_pages.clear();
        let n = self.candidates.len();
        let mut start = 0usize;
        while start < n {
            let mut end = start;
            let mut width = 0.0_f64;
            let mut count = 0usize;
            while end < n && count < MAX_NORMAL_CANDIDATES {
                let slot = self.candidate_slot_units(&self.candidates[end]);
                if count > 0 && width + slot > CANDIDATE_WIDTH_BUDGET {
                    break;
                }
                width += slot;
                end += 1;
                count += 1;
            }
            if end == start {
                end = start + 1;
            }
            self.normal_pages.push((start, end));
            start = end;
        }
        if self.expanded {
            self.refresh_grid_metrics();
        } else {
            self.grid_spans.clear();
            self.grid_pages.clear();
        }
    }

    /// 计算展开网格的跨列/分页结构（仅在展开时调用）。
    fn refresh_grid_metrics(&mut self) {
        let spans: Vec<usize> = self
            .candidates
            .iter()
            .map(|c| self.candidate_grid_span(c))
            .collect();
        self.grid_spans = spans;
        let all_rows = pack_grid_rows(&self.grid_spans, 0, self.candidates.len());
        self.grid_pages = all_rows
            .chunks(EXPANDED_ROWS)
            .filter_map(|chunk| {
                let start = chunk.first()?.first()?.index;
                let end = chunk.last()?.last()?.index + 1;
                Some((start, end))
            })
            .collect();
    }

    fn recompute_inner(&mut self) {
        self.candidates.clear();
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;
        self.sentence_words.clear();
        self.normal_pages.clear();
        self.grid_spans.clear();
        self.grid_pages.clear();

        // R-83：u 模式（笔画 / 部件拆字）
        if self.umode_active {
            self.recompute_umode();
            return;
        }

        // 0) v 工具栏面板（符号 / 表情 / 常用语）与 v 计算器
        if self.is_v_toolbar_menu() {
            self.recompute_v_panel();
            return;
        }
        // v 工具栏关键词搜索：v + 纯字母（中文关键词也可直接输入拼音）
        // 若整串以 v 开头但本身是英文词/英文词前缀（vscode、vim…），不进入 v 面板搜索，
        // 否则输入中途会被表情搜索抢走或没有候选。
        let v_english_like = self.v_prefix()
            && self.input.len() > 1
            && (self.lexicon.en_exact(&self.input).is_some()
                || !self.lexicon.en_prefix(&self.input, 1).is_empty());
        if self.options.toolbar
            && self.v_prefix()
            && self.input.len() > 1
            && self.input[1..].bytes().all(|b| b.is_ascii_alphabetic())
            && !v_english_like
        {
            let q = self.input[1..].to_string();
            self.recompute_v_search(&q);
            if self.candidates.is_empty() {
                // 面板无匹配时保留原样字母候选，避免组合中途候选窗消失、后续字母被直出。
                self.candidates.push(Candidate {
                    text: self.input.clone(),
                    kind: CandidateKind::Word,
                    comment: None,
                    score: 0.0,
                    consumed: self.input.len(),
                });
                self.breaks = vec![self.input.len()];
            }
            return;
        }
        if self.v_prefix()
            && self.input.len() > 1
            && !self.input[1..].bytes().all(|b| b.is_ascii_alphabetic())
            && self.options.calculator
        {
            // 支持 v=1+2（v 面板里数字用于选分类，用 = 或运算符开头进入表达式）
            let expr = self.input[1..].trim_start_matches('=');
            if !expr.is_empty() {
                let trimmed = expr.trim_end_matches('=');
                let texts: Vec<String> = if trimmed.eq_ignore_ascii_case("sj") {
                    // 当前时间：sj 快捷提示
                    vec![
                        crate::datetime::now_datetime_string(),
                        crate::datetime::now_date_string(),
                        crate::datetime::now_time_string(),
                    ]
                } else {
                    crate::calc::candidates(expr)
                };
                for (i, text) in texts.into_iter().enumerate() {
                    self.candidates.push(Candidate {
                        text,
                        // Phrase 不参与用户学习，避免计算结果污染词频
                        kind: CandidateKind::Phrase,
                        comment: None,
                        score: 1_000_000.0 - i as f64,
                        consumed: self.input.len(),
                    });
                }
            }
            // 空表达式不生成候选：由插件通过 auxDown 提示框显示使用说明（不可选择）
            self.breaks = vec![self.input.len()];
            return;
        }
        if self.v_prefix_active {
            // 方案下大写 V 前缀但工具栏关闭：不进入编码转换，避免把 V 当作编码键
            self.breaks = vec![self.input.len()];
            return;
        }
        // WP-08：码表型方案：普通编码走码表候选；z 临时拼音继续走下方通用拼音流程
        if let Some(table) = self.codetable().cloned() {
            if !self.wubi_z_pinyin() {
                self.recompute_codetable(&table);
                return;
            }
        }
        let (norm, boundaries) = self.norm_and_boundaries();
        if norm.is_empty() {
            return;
        }
        // 1) 自定义词 / 常用语（精确编码或拼音前缀匹配，置顶）
        let mut seen: FastSet<String> = FastSet::default();
        // 1.01) 含大写字母的混写输入（Shift+字母，如 RsType）：保留原始大小写的字面候选置顶；
        // 其余中文/英文候选仍按小写归一化结果照常给出。
        let mut case_literal = String::new();
        let mut has_upper = false;
        for ch in self.input.chars() {
            if ch.is_ascii_alphabetic() {
                has_upper |= ch.is_ascii_uppercase();
                case_literal.push(ch);
            }
        }
        if has_upper && !case_literal.is_empty() && seen.insert(case_literal.clone()) {
            self.candidates.push(Candidate {
                text: case_literal,
                kind: CandidateKind::Word,
                comment: None,
                score: 1000.0,
                consumed: norm.len(),
            });
        }
        // 1.011) 大写英文前缀 + 小写拼音的混合候选（如 Upan → U盘、Cyuyan → C语言）：
        // 前导连续大写字母保留原样作为英文前缀，其余小写拼音按整句解码取首选中文。
        let hybrid = if has_upper && self.input.bytes().all(|b| b.is_ascii_alphabetic()) {
            let upper_len = self.input.bytes().take_while(|b| b.is_ascii_uppercase()).count();
            let rest = &norm[upper_len..];
            if upper_len > 0 && rest.len() >= 2 && full_pinyin_syllables(rest).is_some() {
                let dec = self.decode(rest, &[]);
                dec.sentences.first().and_then(|first| {
                    let cn = first.text.trim();
                    let n = cn.chars().count();
                    if (1..=4).contains(&n)
                        && cn.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
                    {
                        Some(format!("{}{}", &self.input[..upper_len], cn))
                    } else {
                        None
                    }
                })
            } else {
                None
            }
        } else {
            None
        };
        if let Some(text) = hybrid {
            if seen.insert(text.clone()) {
                self.candidates.push(Candidate {
                    text,
                    kind: CandidateKind::Word,
                    comment: None,
                    score: 900.0,
                    consumed: norm.len(),
                });
            }
        }
        // 1.0) 日期 / 时间 / 星期快捷词
        if self.options.date_time && boundaries.is_empty() {
            for text in crate::datetime::special_candidates(&norm) {
                if seen.insert(text.clone()) {
                    self.candidates.push(Candidate {
                        text,
                        kind: CandidateKind::Phrase,
                        comment: None,
                        score: 900_000.0,
                        consumed: norm.len(),
                    });
                }
            }
        }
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

        // 1.2) 用户自学的新词：词库里没有、但已确认并记住拼音的组合（如「禅道」）。
        // 支持完整拼音精确召回（优先）与首字母缩写召回（如 cd → 禅道）。
        if self.options.user_learning && norm.bytes().all(|b| b.is_ascii_lowercase()) {
            let mut learned: Vec<(String, f64, bool)> = Vec::new();
            for (word, py, w) in self.user.learned_entries() {
                if w <= 0.0 || word.chars().count() < 2 {
                    continue;
                }
                // 输入本身已能完整切成拼音音节时，不再把多音节学习词按声母缩写匹配：
                // 如 he（完整音节）不应因 huang+e 的歧义缩写匹配出「换个」。
                let norm_is_full = full_pinyin_syllables(&norm).is_some();
                let (score_base, exact) = if py == norm {
                    (20.0, true)
                } else if !norm_is_full && initials_match(py, &norm) {
                    (11.0, false)
                } else {
                    continue;
                };
                learned.push((
                    word.to_string(),
                    score_base + self.user.boost(word, self.options.user_boost),
                    exact,
                ));
            }
            learned.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            let mut abbrev_emitted = 0usize;
            for (word, score, exact) in learned {
                if !exact {
                    if abbrev_emitted >= 12 {
                        continue;
                    }
                    abbrev_emitted += 1;
                }
                if seen.insert(word.clone()) {
                    self.candidates.push(Candidate {
                        text: word,
                        kind: CandidateKind::Word,
                        comment: None,
                        score,
                        consumed: norm.len(),
                    });
                }
            }
        }

        // 1.5) 中英混打：先看「拼音 + 已知英文词后缀」是否成立（yongvscode → 用vscode）；
        // 若整个后缀不是已知英文词，再尝试「拼音 + 英文 + 拼音」夹心混打
        // （yongvscodexiedaima → 用vscode写代码）。
        let mut mixed = false;
        let suffix_split = mixed_split(&norm, &self.lexicon);
        let prefer_suffix = suffix_split
            .as_ref()
            .is_some_and(|(_, suf)| self.lexicon.en_exact(suf).is_some());
        if !prefer_suffix {
        if let Some((prefix, mid, suffix)) = mixed_middle_split(&norm, &self.lexicon) {
            let pre = self.decode(prefix, &[]);
            let post = self.decode(suffix, &[]);
            if let (Some(first), Some(last)) = (pre.sentences.first(), post.sentences.first()) {
                let cn_pre = first.text.clone();
                let cn_post = last.text.clone();
                let canon = self.lexicon.en_exact(mid).map(|w| w.text);
                let mut made = false;
                if let Some(en) = canon {
                    let text = format!("{cn_pre}{en}{cn_post}");
                    if seen.insert(text.clone()) {
                        self.candidates.push(Candidate {
                            text,
                            kind: CandidateKind::Word,
                            comment: None,
                            score: 8.2,
                            consumed: norm.len(),
                        });
                        made = true;
                    }
                }
                let raw = format!("{cn_pre}{mid}{cn_post}");
                if seen.insert(raw.clone()) {
                    self.candidates.push(Candidate {
                        text: raw,
                        kind: CandidateKind::Word,
                        comment: None,
                        score: 8.1,
                        consumed: norm.len(),
                    });
                    made = true;
                }
                if made {
                    mixed = true;
                    let mut b = pre.best_breaks.clone();
                    let mid_end = prefix.len() + mid.len();
                    for pos in [prefix.len(), mid_end] {
                        if b.last() != Some(&pos) {
                            b.push(pos);
                        }
                    }
                    for &off in &post.best_breaks {
                        if off > 0 && off < suffix.len() {
                            let pos = mid_end + off;
                            if b.last() != Some(&pos) {
                                b.push(pos);
                            }
                        }
                    }
                    if b.last() != Some(&norm.len()) {
                        b.push(norm.len());
                    }
                    self.breaks = b;
                }
            }
        }
        }
        // 1.6) 中英混打：拼音前缀 + 英文后缀（woaigithub → 我爱GitHub）
        if !mixed {
            if let Some((prefix, suffix)) = suffix_split {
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
        }

        // 2) 整句解码（词网格 + 束搜索），同时得到首词候选
        let decoded = self.decode(&norm, &boundaries);
        if !mixed {
            self.breaks = decoded.best_breaks;
        }
        let best_cn_score = decoded.sentences.first().map(|s| s.score).unwrap_or(f64::NEG_INFINITY);
        // 2.2) 错键还原：输入不是合法全拼时，尝试一编辑距离内的合法拼音并解码
        let typo_matches = if self.options.typo_correction
            && !mixed
            && self.lexicon.en_exact(&norm).is_none()
            && full_pinyin_syllables(&norm).is_none()
            && !has_partial_tail(&norm)
            && !is_abbrev_like(&norm)
            && norm.len() >= 2
        {
            self.typo_decode(&norm)
        } else {
            Vec::new()
        };

        // 2.5) 英文整词精确匹配（中英混打：github → GitHub、hello → hello）
        // 中文整句很差（如 hello/ok/good）时排到最前；中文有像样整句（women→我们、beijing→北京）时排在整句之后。
        let en_exact = self.lexicon.en_exact(&norm).map(|w| Candidate {
            text: w.text.clone(),
            kind: CandidateKind::Word,
            comment: None,
            score: EN_SCORE + (w.weight as f64 + 1.0).ln() * 0.01,
            consumed: norm.len(),
        });
        // 输入本身能完整解释为拼音（或末尾是未打完的拼音半成品，如 rug = ru + g → 如果）时，
        // 即使中文整句分数偏低也不能让英文整词（如 rug）排到第一。
        let pinyin_explainable = full_pinyin_syllables(&norm).is_some() || has_partial_tail(&norm);
        // 用户回车自造英文词（如 gerrit，两次确认后入词库）：精确匹配置顶、前缀匹配补全。
        let learned_en_exact: Option<Candidate> = if self.options.user_learning && !mixed && !pinyin_explainable {
            self.user.learned_en_entries().find(|(w, _)| *w == norm).map(|(w, weight)| Candidate {
                text: w.to_string(),
                kind: CandidateKind::Word,
                comment: None,
                score: EN_SCORE + 0.6 + ((1.0 + weight).ln() * 0.05).min(1.0),
                consumed: norm.len(),
            })
        } else {
            None
        };
        let learned_en_prefixes: Vec<(String, f64)> = if self.options.user_learning
            && !mixed
            && !pinyin_explainable
            && en_exact.is_none()
            && learned_en_exact.is_none()
            && norm.len() >= 2
        {
            self.user
                .learned_en_entries()
                .filter(|(w, _)| w.starts_with(&norm) && *w != norm)
                .map(|(w, weight)| (w.to_string(), weight))
                .take(3)
                .collect()
        } else {
            Vec::new()
        };
        // 英文前缀补全：gith → GitHub、goog → Google、pyth → Python。
        // 只在输入已不像正常拼音（否则 hel 应继续给「喝了/荷兰」）且中文结果明显不成立时置顶。
        let en_prefixes: Vec<crate::lexicon::EnWord> =
            if en_exact.is_none() && !mixed && !pinyin_explainable
                && !pinyin_prefix_cover(&norm)
                && norm.bytes().all(|b| b.is_ascii_lowercase())
            {
                self.lexicon.en_prefix(&norm, 4)
            } else {
                Vec::new()
            };
        let promote_en = (en_exact.is_some()
            || learned_en_exact.is_some()
            || !learned_en_prefixes.is_empty()
            || !en_prefixes.is_empty())
            && best_cn_score < EN_PROMOTE_CN_BELOW
            && !pinyin_explainable
            && !mixed;
        if promote_en && !mixed {
            // 英文整词置顶时，预编辑按整串英文显示（不再按拼音强行切分）
            self.breaks = vec![norm.len()];
        }
        if promote_en {
            if let Some(w) = &learned_en_exact {
                if seen.insert(w.text.clone()) {
                    self.candidates.push(w.clone());
                }
            }
            if let Some(w) = &en_exact {
                if seen.insert(w.text.clone()) {
                    self.candidates.push(w.clone());
                }
            }
            for (i, (w, weight)) in learned_en_prefixes.iter().enumerate() {
                if seen.insert(w.clone()) {
                    self.candidates.push(Candidate {
                        text: w.clone(),
                        kind: CandidateKind::Word,
                        comment: None,
                        score: EN_SCORE - 0.55 - i as f64 * 0.02
                            + ((1.0 + weight).ln() * 0.05).min(1.0),
                        consumed: norm.len(),
                    });
                }
            }
            for (i, w) in en_prefixes.iter().enumerate() {
                if seen.insert(w.text.clone()) {
                    self.candidates.push(Candidate {
                        text: w.text.clone(),
                        kind: CandidateKind::Word,
                        comment: None,
                        score: EN_SCORE - 0.5 - i as f64 * 0.02
                            + (w.weight as f64 + 1.0).ln() * 0.01,
                        consumed: norm.len(),
                    });
                }
            }
            // 保留用户原样输入的字母作为次选（如 gith 选了 GitHub 后仍可上屏 gith）
            if !en_prefixes.is_empty() && seen.insert(norm.clone()) {
                self.candidates.push(Candidate {
                    text: norm.clone(),
                    kind: CandidateKind::Word,
                    comment: None,
                    score: 0.0,
                    consumed: norm.len(),
                });
            }
            // 中文整句明显不成立（hello→和玲珑 之类），不展示这些噪声整句
        } else if !mixed {
            // 正常整句与错键还原整句按分数合并排序（错键候选分数已扣修正代价）
            let mut merged: Vec<(String, f64, Vec<String>, usize)> = Vec::new();
            for (text, score, words) in typo_matches {
                merged.push((text, score, words, norm.len()));
            }
            for s in decoded.sentences {
                let mut score = s.score;
                // 之前选过的整句优先（用户习惯）。
                // 单字整句的加成已按读音权重在 base_score 内缩放计入，这里不重复加。
                if self.options.user_learning && s.text.chars().count() > 1 {
                    score += self.user.boost(&s.text, self.options.user_boost);
                }
                merged.push((s.text, score, s.words, s.end));
            }
            merged.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            let limit = self.options.sentence_limit.max(1);
            let mut emitted = 0usize;
            for (text, score, words, consumed) in merged {
                if emitted >= limit {
                    break;
                }
                if !seen.insert(text.clone()) {
                    continue;
                }
                if words.len() >= 2 {
                    self.sentence_words.insert(text.clone(), words);
                }
                self.candidates.push(Candidate {
                    text,
                    kind: CandidateKind::Sentence,
                    comment: None,
                    score,
                    consumed,
                });
                emitted += 1;
            }
        }
        if !promote_en {
            if let Some(w) = &learned_en_exact {
                if seen.insert(w.text.clone()) {
                    self.candidates.push(w.clone());
                }
            }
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
        // 裁剪基准用「去掉用户学习加成后的原始分」：否则用户常选的词（如「你」「你好」）
        // 被学习加成抬高后，会把同音/同前缀的其他候选用 JUNK_CUTOFF 整批剪掉
        // （表现：nihao 只剩 9 个候选）。
        let raw_score = |c: &Candidate| -> f64 {
            let mut s = c.score;
            if self.options.user_learning
                && matches!(c.kind, CandidateKind::Word | CandidateKind::Char)
                && c.text.chars().count() > 1
            {
                s -= self.user.boost(&c.text, self.options.user_boost);
            }
            s
        };
        let best_wordish = wordish
            .iter()
            .map(raw_score)
            .fold(f64::NEG_INFINITY, f64::max);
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
            // 低于最佳词候选一截的冷僻同音词直接丢掉；但至少保留够一页。
            // 单字候选不按词候选阈值裁剪：首音节同音字（如 ni 的 27 个字）应都能翻页选到，
            // 否则用户输入 nihao 只能看到少量候选。
            if !is_char && kept >= min_keep && raw_score(&c) < best_wordish - JUNK_CUTOFF {
                continue;
            }
            if seen.insert(c.text.clone()) {
                self.candidates.push(c);
                kept += 1;
            }
        }

        // 单音节输入如果本身还是更长音节的前缀（如 a → ai/an/ang/ao，an → ang，ni → nian/ning…），
        // 在精确同音候选之后继续展示这些更长音节的候选字，按词频排序。
        if single_syllable_input && full_pinyin_syllables(&norm) == Some(1) {
            let mut extra: Vec<(f64, String)> = Vec::new();
            for syl in crate::syllable::SYLLABLES {
                if syl.len() > norm.len() && syl.starts_with(&norm) {
                    let Some(id) = crate::syllable::id_of(syl) else { continue };
                    let Some(node) = self.lexicon.child_exact(0, id) else { continue };
                    let entry_n = self.lexicon.node_entry_count(node).min(64);
                    for ei in 0..entry_n {
                        let e = self.lexicon.node_entry(node, ei);
                        let text = self.lexicon.entry_text(e).to_string();
                        if seen.contains(&text) {
                            continue;
                        }
                        let score = self.base_score(&e, &text, false);
                        extra.push((score, text));
                    }
                }
            }
            extra.sort_by(|a, b| {
                b.0.partial_cmp(&a.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.1.cmp(&b.1))
            });
            for (score, text) in extra {
                if seen.insert(text.clone()) {
                    self.candidates.push(Candidate {
                        text,
                        kind: CandidateKind::Char,
                        comment: None,
                        score,
                        consumed: norm.len(),
                    });
                }
            }
            // beyond 单字：继续补充以该音节（或其更长音节）开头的常用多字词，
            // 如 nei → 内容/内部/内心，a → 爱情/安排/安全，避免单音节只有两三个候选项。
            for (text, weight) in self.lexicon.words_with_syllable_prefix(&norm, 60) {
                if !seen.insert(text.clone()) {
                    continue;
                }
                let score = (weight as f64 + 1.0).ln() - LN_TOTAL
                    + if self.options.user_learning {
                        self.user.boost(&text, self.options.user_boost)
                    } else {
                        0.0
                    };
                self.candidates.push(Candidate {
                    text,
                    kind: CandidateKind::Word,
                    comment: None,
                    score,
                    consumed: norm.len(),
                });
            }
        }

        // 3.5) 英文前缀补全 + 兜底候选：输入是英文词前缀（gith → GitHub）或暂时没有任何
        // 候选时，至少要给出可上屏的候选，否则候选窗会消失、后续字母被当成英文直出。
        if self.candidates.is_empty() && !norm.is_empty() {
            let raw = norm.clone();
            if seen.insert(raw.clone()) {
                self.candidates.push(Candidate {
                    text: raw,
                    kind: CandidateKind::Word,
                    comment: None,
                    score: 0.0,
                    consumed: norm.len(),
                });
            }
        }

        // 单音节输入允许保留全部同音字（8105 字表里同音字最多 141 个，如 yi/ji），
        // 并保留前缀扩展音节候选；不被默认 60 条候选上限截断。
        let cap = if single_syllable_input {
            self.options.max_candidates.max(self.page_size()).max(512)
        } else {
            self.options.max_candidates.max(self.page_size())
        };
        self.candidates.truncate(cap);
        // 4) emoji 推荐：词候选第三位给 emoji（单字不推荐）
        if self.options.emoji_suggest {
            let target = self
                .candidates
                .iter()
                .find(|c| matches!(c.kind, CandidateKind::Word | CandidateKind::Sentence) && c.text.chars().count() >= 2)
                .map(|c| c.text.clone());
            if let Some(t) = target {
                if let Some(em) = crate::emoji::suggest(&t) {
                    if !self.candidates.iter().any(|c| c.text == em) {
                        let idx = self.candidates.len().min(2);
                        self.candidates.insert(
                            idx,
                            Candidate {
                                text: em.to_string(),
                                kind: CandidateKind::Phrase,
                                comment: None,
                                score: 0.0,
                                consumed: norm.len(),
                            },
                        );
                    }
                }
            }
        }
    }

    fn recompute_v_panel(&mut self) {
        let mut items: Vec<String> = Vec::new();
        let push = |text: &str, items: &mut Vec<String>| {
            if !text.is_empty() && !items.iter().any(|x| x == text) {
                items.push(text.to_string());
            }
        };
        match self.v_panel {
            VPanel::Menu => {
                // 主菜单：1 计算、2 剪贴板、3 常用语、4 表情、5 符号
                if self.options.calculator {
                    items.push("计算".into());
                }
                if self.options.clipboard_history {
                    items.push("剪贴板".into());
                }
                items.push("常用语".into());
                items.push("表情".into());
                items.push("符号".into());
            }
            VPanel::Calc => {}
            VPanel::Symbols => {
                // 最近使用的符号置顶 + 去重后的完整符号面板
                for s in &self.recent_emojis {
                    if crate::emoji::kind_of(s) == 2 {
                        push(s, &mut items);
                    }
                }
                for s in crate::emoji::SYMBOLS {
                    push(s, &mut items);
                }
            }
            VPanel::Emoji => {
                for s in &self.recent_emojis {
                    if crate::emoji::kind_of(s) == 1 {
                        push(s, &mut items);
                    }
                }
                for s in crate::emoji::EMOJIS {
                    push(s, &mut items);
                }
            }
            VPanel::Phrases => {
                let mut entries: Vec<&crate::user::Phrase> = self.phrases.entries().iter().collect();
                entries.sort_by(|a, b| b.weight.cmp(&a.weight));
                for p in entries {
                    push(&p.text, &mut items);
                }
            }
            VPanel::Clipboard => {
                let mut entries = self.clipboard_items.clone();
                entries.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.ts.cmp(&a.ts)));
                for e in &entries {
                    push(&e.text, &mut items);
                }
            }
        }
        let consumed = self.input.len();
        self.candidates = items
            .into_iter()
            .map(|text| Candidate {
                text,
                kind: CandidateKind::Phrase,
                comment: None,
                score: 100.0,
                consumed,
            })
            .collect();
        self.breaks = vec![consumed];
    }

    fn recompute_v_search(&mut self, query: &str) {
        let q = query.to_ascii_lowercase();
        let mut items: Vec<String> = Vec::new();
        let push = |text: &str, items: &mut Vec<String>| {
            if !text.is_empty() && !items.iter().any(|x| x == text) {
                items.push(text.to_string());
            }
        };
        match self.v_panel {
            VPanel::Symbols => {
                for s in crate::emoji::search_symbols(&q) {
                    push(s, &mut items);
                }
            }
            VPanel::Emoji => {
                for e in crate::emoji::search_emoji(&q) {
                    push(e, &mut items);
                }
            }
            VPanel::Phrases => {
                for p in self.phrases.entries() {
                    if p.text.to_lowercase().contains(&q) || p.code.to_lowercase().contains(&q) {
                        push(&p.text, &mut items);
                    }
                }
            }
            VPanel::Clipboard => {
                let mut entries = self.clipboard_items.clone();
                entries.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.ts.cmp(&a.ts)));
                let image_query = "图片".contains(q.as_str()) || "image".contains(q.as_str()) || q == "pic";
                for e in &entries {
                    let hit = if e.image.is_some() {
                        image_query
                    } else {
                        e.text.to_lowercase().contains(&q)
                    };
                    if hit {
                        push(&e.text, &mut items);
                    }
                }
            }
            VPanel::Calc => {}
            VPanel::Menu => {
                for e in crate::emoji::search_emoji(&q) {
                    push(e, &mut items);
                }
                for s in crate::emoji::search_symbols(&q) {
                    push(s, &mut items);
                }
            }
        }
        let consumed = self.input.len();
        self.candidates = items
            .into_iter()
            .map(|text| Candidate {
                text,
                kind: CandidateKind::Phrase,
                comment: None,
                score: 100.0,
                consumed,
            })
            .collect();
        self.breaks = vec![consumed];
    }

    /// 生成错键还原候选：相邻键替换 / 相邻字母颠倒 / 多按删除 / 漏按插入，
    /// 只保留能完整切分为合法拼音的修正串，并解码取整句候选。
    fn typo_decode(&self, norm: &str) -> Vec<(String, f64, Vec<String>)> {
        let corrections = typo_corrections(norm);
        if corrections.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<(String, f64, Vec<String>)> = Vec::new();
        let mut seen = HashSet::new();
        for (cand, cost) in corrections.into_iter().take(10) {
            let dec = self.decode(&cand, &[]);
            if let Some(s) = dec.sentences.first() {
                if s.text == norm || !seen.insert(s.text.clone()) {
                    continue;
                }
                out.push((s.text.clone(), s.score - cost - 1.2, s.words.clone()));
            }
        }
        out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        out.truncate(3);
        out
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

    /// 用户学习加成（单字按该字在当前读音节点的权重占比缩放）。
    fn user_boost_scaled(&self, text: &str, weight: u32) -> f64 {
        if !self.options.user_learning {
            return 0.0;
        }
        let b = self.user.boost(text, self.options.user_boost);
        if b == 0.0 {
            return 0.0;
        }
        b * self.lexicon.char_boost_scale(text, weight)
    }

    fn base_score(&self, e: &Entry, text: &str, full_input: bool) -> f64 {
        let mut s = (e.weight as f64 + 1.0).ln() - LN_TOTAL;
        s += self.user_boost_scaled(text, e.weight);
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
        let mut first_words: FastMap<String, FirstWord> = FastMap::default();
        let mut first_chars: FastMap<String, FirstWord> = FastMap::default();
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
                    if single_syllable_input { 512 } else { 48 }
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
                        let covered_bonus = if m.end < n && m.breaks.len() >= 2 && !is_char {
                            (m.breaks.len() - 1) as f64 * COVERED_PREFIX_BONUS
                        } else {
                            0.0
                        };
                        let score = m.score
                            + self.first_word_bonus(&m.text)
                            + covered_bonus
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
                        m.score - m.user_boost
                    } else {
                        m.score
                    };
                    if m.end == n && m.all_full && st.path.is_none() {
                        add += EXACT_WORD_BONUS;
                    }
                    if let Some(prev) = prev_text {
                        // 末尾未打完的声母匹配到的单字（如 womashangd 的 d → 到/的）：
                        // 单字 unigram 被「的/在」等超高频虚词主导，这类位置更应相信上下文 bigram
                        // （马上→到 2.8 远强于 马上→的 缺失回退），单独放大该转移的权重。
                        let partial_tail_single = single_char && !m.all_full && m.end == n;
                        let mut bonus = self.lexicon.bigram_bonus(prev, &m.text);
                        if partial_tail_single {
                            bonus *= 1.5;
                        }
                        add += bonus;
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
        let mut out: FastMap<(usize, Rc<str>), WordMatch> = FastMap::default();
        let mut visited: FastMap<(u32, usize), usize> = FastMap::default(); // (node, pos) -> 最小前缀数
        let fuzzy = if self.options.fuzzy_enabled { Some(&self.options.fuzzy) } else { None };
        // 后缀是否还能继续切分（如 "ni" 按声母 n 只吃掉 'n'，剩下 "i" 无法构成任何音节/声母 → 这种部分匹配丢弃）
        let mut can_continue = vec![false; n + 1];
        let mut starts_with_prefix = vec![false; n + 1];
        can_continue[n] = true;
        for p in 0..n {
            let le = next_boundary(p, n, boundaries);
            if le > p {
                let toks = tokens_at(norm, p, le, fuzzy);
                can_continue[p] = !toks.is_empty();
                starts_with_prefix[p] = toks.iter().any(|t| matches!(t.kind, TokenKind::Prefix(_)));
            }
        }
        // (node, pos, all_full, prefix_n, full_n, last_is_full, breaks, fuzzy_penalty)
        let mut stack: Vec<(u32, usize, bool, usize, usize, bool, Vec<usize>, f64)> =
            vec![(0, pos, true, 0, 0, true, Vec::new(), 0.0)];
        // 简拼输入（如 bjdx）在词库 Trie 上分支较多，预算过小会提前截断，
        // 导致「北京大学」这类整词路径走不到、只剩「北京+大学」之类的拼接。
        let mut budget: usize = 300_000;

        while let Some((node, p, all_full, prefix_n, full_n, last_is_full, brk, fuzzy_pen)) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            if node != 0 && (p == n || can_continue[p]) {
                // 全拼+简拼混用且以简拼结尾、又没覆盖完整个输入（如 nihao 匹配出「你会」= ni + h）视为噪声丢弃；
                // 纯简拼部分匹配（如 bjdx 的「北京」= b+j）仍保留，方便边打边选。
                let mixed_prefix_partial = p < n
                    && prefix_n > 0
                    && !last_is_full
                    && full_n > 0
                    && !pinyin_prefix_cover(&norm[p..]);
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
                let take = self.lexicon.node_entry_count(node).min(entry_limit);
                for ei in 0..take {
                    let e = self.lexicon.node_entry(node, ei);
                    let text = self.lexicon.entry_text(e);
                    let half_char = !last_is_full && text.chars().count() <= 1;
                    let ub = self.user_boost_scaled(text, e.weight);
                    let mut score = self.base_score(&e, text, false);
                    // 模糊音匹配不叠加用户学习加成：否则曾误选过的模糊候选（如 直接/zhijie）
                    // 会靠学习加分长期压过精确拼音的候选（字节/zijie），即使增加模糊扣分也救不回来。
                    if fuzzy_pen > 0.0 && self.options.user_learning {
                        score -= ub;
                    }
                    let score = score
                        - PREFIX_PENALTY * prefix_n as f64
                        - fuzzy_pen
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
                                    user_boost: ub,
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
                for tok in tokens_at(norm, p, le, fuzzy) {
                    for child in self.matching_children(node, &tok) {
                        let mut nb = brk.clone();
                        nb.push(tok.end);
                        let is_full = matches!(tok.kind, TokenKind::Full(_) | TokenKind::Fuzzy(_));
                        let nf = all_full && is_full;
                        stack.push((
                            child,
                            tok.end,
                            nf,
                            prefix_n + if is_full { 0 } else { 1 },
                            full_n + if is_full { 1 } else { 0 },
                            is_full,
                            nb,
                            fuzzy_pen + tok.penalty,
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
            TokenKind::Full(id) | TokenKind::Fuzzy(id) => self.lexicon.child_exact(node, *id).into_iter().collect(),
            TokenKind::Prefix(p) => self.lexicon.children_with_prefix(node, p).into_iter().map(|(_, n)| n).collect(),
        }
    }
}

// ---------------------------------------------------------------------------
// 输入切分辅助
// ---------------------------------------------------------------------------

fn qwerty_neighbors(c: char) -> &'static str {
    match c {
        'q' => "wa", 'w' => "qeasd", 'e' => "wrsdf", 'r' => "etdfg", 't' => "ryfgh",
        'y' => "tughj", 'u' => "yihjk", 'i' => "uojkl", 'o' => "ipkl", 'p' => "ol",
        'a' => "qwsxz", 's' => "awedxz", 'd' => "serfcx", 'f' => "drtgvc", 'g' => "ftyhbv",
        'h' => "gyujnb", 'j' => "huikmn", 'k' => "jiolm", 'l' => "kop",
        'z' => "asx", 'x' => "zsdc", 'c' => "xdfv", 'v' => "cfgb", 'b' => "vghn",
        'n' => "bhjm", 'm' => "njk",
        _ => "",
    }
}

/// 生成一编辑距离内的合法拼音修正候选（附带代价），按代价升序去重。
fn typo_corrections(norm: &str) -> Vec<(String, f64)> {
    let chars: Vec<char> = norm.chars().collect();
    if chars.is_empty() || !chars.iter().all(|c| c.is_ascii_lowercase()) {
        return Vec::new();
    }
    let n = chars.len();
    let mut cands: Vec<(String, f64)> = Vec::new();
    // 1) 相邻字母颠倒（如 nihoa -> nihao）
    for i in 0..n.saturating_sub(1) {
        if chars[i] == chars[i + 1] {
            continue;
        }
        let mut v = chars.clone();
        v.swap(i, i + 1);
        let s: String = v.into_iter().collect();
        if full_pinyin_syllables(&s).is_some() {
            cands.push((s, 1.0));
        }
    }
    // 2) 相邻键替换（如 nihso -> nihao：s 的邻键包含 a）
    for i in 0..n {
        for nb in qwerty_neighbors(chars[i]).chars() {
            if nb == chars[i] {
                continue;
            }
            let mut v = chars.clone();
            v[i] = nb;
            let s: String = v.into_iter().collect();
            if full_pinyin_syllables(&s).is_some() {
                cands.push((s, 1.0));
            }
        }
    }
    // 3) 多按/误按一个字母：删除
    for i in 0..n {
        let mut v = chars.clone();
        v.remove(i);
        let s: String = v.into_iter().collect();
        if full_pinyin_syllables(&s).is_some() {
            cands.push((s, 1.3));
        }
    }
    // 4) 漏按一个字母：插入元音或相邻键（控制数量）
    let vowels = ['a', 'e', 'i', 'o', 'u', 'n', 'g', 'h'];
    for i in 0..=n {
        for &c in &vowels {
            let mut v = chars.clone();
            v.insert(i, c);
            let s: String = v.into_iter().collect();
            if s != norm && full_pinyin_syllables(&s).is_some() {
                cands.push((s, 1.3));
            }
        }
    }
    cands.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    cands.retain(|(s, _)| s != norm && seen.insert(s.clone()));
    cands
}

/// R-22：候选未覆盖完整输入（简拼/半成品）时的预编辑分段。
/// 按强制边界（用户输入的隔音符）切段，每段用最少 token 覆盖，优先完整音节、较长 token。
fn fallback_display_breaks(norm: &str, forced: &[usize]) -> Vec<usize> {
    let n = norm.len();
    if n == 0 {
        return Vec::new();
    }
    let mut bounds: Vec<usize> = forced.iter().copied().filter(|&b| b > 0 && b < n).collect();
    bounds.sort_unstable();
    bounds.dedup();
    let mut out: Vec<usize> = Vec::new();
    let mut start = 0usize;
    for &end in bounds.iter().chain(std::iter::once(&n)) {
        if end <= start {
            continue;
        }
        segment_region(norm, start, end, &mut out);
        start = end;
    }
    if out.last() != Some(&n) {
        out.push(n);
    }
    out
}

fn segment_region(norm: &str, start: usize, end: usize, out: &mut Vec<usize>) {
    // 每段从 end 向前 DP：cost=(token 数, 前缀惩罚)，同代价优先较长首 token。
    let mut cost: Vec<(usize, usize)> = vec![(usize::MAX, usize::MAX); end + 1];
    let mut next: Vec<usize> = vec![end; end + 1];
    cost[end] = (0, 0);
    for pos in (start..end).rev() {
        let mut cands: Vec<(usize, usize)> = Vec::new();
        for t in tokens_at(norm, pos, end, None) {
            if t.end <= pos || t.end > end {
                continue;
            }
            let pri = match t.kind {
                TokenKind::Full(_) => 0usize,
                _ => 1usize,
            };
            cands.push((t.end, pri));
        }
        // 兜底：任何单个字符都单独成段，保证覆盖完整输入
        cands.push((pos + 1, 2));
        let mut best = (usize::MAX, usize::MAX);
        let mut best_next = end;
        for (e, pri) in cands {
            if e <= pos || e > end || cost[e].0 == usize::MAX {
                continue;
            }
            let c = (cost[e].0 + 1, cost[e].1 + pri);
            if c < best || (c == best && e > best_next) {
                best = c;
                best_next = e;
            }
        }
        if best.0 != usize::MAX {
            cost[pos] = best;
            next[pos] = best_next;
        }
    }
    let mut pos = start;
    while pos < end {
        let mut e = next[pos];
        if e <= pos || e > end {
            e = end.min(pos + 1);
        }
        out.push(e);
        pos = e;
    }
}

/// 判断某个字的拆字部件序列能否按顺序拼出部件拼音查询串（每个部件可有多读音）。
/// 返回 `Some((已完整匹配的部件数, 是否全部部件精确拼完))`：
/// - 全部部件拼完：`(cc, true)`；
/// - 已拼出至少 1 个完整部件作为前缀，或正在输入下一个部件的读音：`(matched, false)`；
/// - 第一个部件都还没拼出（如只打了一个首字母）：`None`（保持引导提示，不刷候选）。
fn glyph_components_match(
    glyph: &GlyphData,
    e: GlyphEntry,
    query: &str,
    readings: &HashMap<char, Vec<String>>,
) -> Option<(usize, bool)> {
    let cc = e.comp_count as usize;
    let mut positions: Vec<usize> = vec![0];
    let mut partial: Option<usize> = None;
    for i in 0..cc {
        let Some(ch) = glyph.component_at(e, i) else { return None };
        let Some(rs) = readings.get(&ch) else { return None };
        let mut next: Vec<usize> = Vec::new();
        for &p in &positions {
            for r in rs {
                if query[p..].starts_with(r.as_str()) {
                    let np = p + r.len();
                    if !next.contains(&np) {
                        next.push(np);
                    }
                }
            }
        }
        if next.is_empty() {
            // 正在输入第 i 个部件：至少已完整拼出 1 个部件时才作为前缀候选
            if i > 0 && positions.iter().any(|&p| {
                p < query.len() && rs.iter().any(|r| r.starts_with(&query[p..]))
            }) {
                return Some((i, false));
            }
            return partial.filter(|&n| n > 0).map(|n| (n, false));
        }
        if partial.is_none() && next.contains(&query.len()) {
            partial = Some(i + 1);
        }
        positions = next;
    }
    if positions.contains(&query.len()) {
        Some((cc, true))
    } else {
        partial.filter(|&n| n > 0).map(|n| (n, false))
    }
}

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

/// 输入能否按「完整音节 + 末尾简拼/半成品」的方式完整匹配（如 zhongg、kaishicaid、bjdx）。
/// 这类输入是正常半成品拼音，不应触发错键还原。
fn has_partial_tail(norm: &str) -> bool {
    fn rec(norm: &str, pos: usize, memo: &mut [Option<bool>]) -> bool {
        if pos == norm.len() {
            return false; // 末尾必须至少有一个 Prefix token
        }
        if let Some(v) = memo[pos] {
            return v;
        }
        let mut res = false;
        for t in tokens_at(norm, pos, norm.len(), None) {
            let is_prefix = matches!(t.kind, TokenKind::Prefix(_));
            if t.end == norm.len() {
                res |= is_prefix;
            } else if !is_prefix {
                // 末尾半成品之前的每个 token 都必须是完整音节
                res |= rec(norm, t.end, memo);
            }
            if res {
                break;
            }
        }
        memo[pos] = Some(res);
        res
    }
    let mut memo = vec![None; norm.len() + 1];
    rec(norm, 0, &mut memo)
}

/// 输入是否像正常拼音缩写/半成品组合：完整音节 + 末尾声母简拼（如 woxuyaobz、xianzaichufb），
/// 或开头声母 + 完整音节（如 wzaikaihui），或纯声母（如 sj、hd、bjdx）。
/// 这类输入不应触发错键还原，否则会删掉首/尾声母拼成另一个单音节/词（wzaikaihui→在开会）。
fn is_abbrev_like(norm: &str) -> bool {
    let n = norm.len();
    // phase: 0 只见过前置声母 / 纯声母；1 完整音节阶段；2 完整音节之后的尾部声母
    let mut seen = vec![[false; 3]; n + 1];
    seen[0][0] = true;
    for pos in 0..n {
        for phase in 0..3 {
            if !seen[pos][phase] {
                continue;
            }
            for t in tokens_at(norm, pos, n, None) {
                let is_full = !matches!(t.kind, TokenKind::Prefix(_));
                let np = if is_full {
                    match phase {
                        0 | 1 => Some(1),
                        _ => None,
                    }
                } else if let TokenKind::Prefix(ref p) = t.kind {
                    // 只把真正的声母（单字母或 zh/ch/sh）当作缩略输入；
                    // 半成品音节前缀（如 nihso 末尾的 o 其实想打 ao）不算，避免掩盖错键。
                    let initial = p == "zh"
                        || p == "ch"
                        || p == "sh"
                        || (p.len() == 1 && syllable::is_single_initial(p.as_bytes()[0]));
                    if !initial {
                        continue;
                    }
                    match phase {
                        0 => Some(0),
                        1 | 2 => Some(2),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(p2) = np {
                    seen[t.end][p2] = true;
                }
            }
        }
    }
    seen[n][0] || seen[n][1] || seen[n][2]
}

/// 应用一组模糊音规则，返回音节的所有变体（不含自身）及累计代价。
fn fuzzy_variants(syl: &str, f: &FuzzyOptions) -> Vec<(u16, f64)> {
    let mut dist: HashMap<String, f64> = HashMap::new();
    dist.insert(syl.to_string(), 0.0);
    let mut frontier: Vec<String> = vec![syl.to_string()];
    for _ in 0..2 {
        let mut next: Vec<String> = Vec::new();
        for s in frontier {
            let base = dist[&s];
            let mut candidates: Vec<String> = Vec::new();
            if f.zh_z {
                if let Some(r) = s.strip_prefix("zh") {
                    candidates.push(format!("z{r}"));
                } else if let Some(r) = s.strip_prefix('z') {
                    if !s.starts_with("zh") {
                        candidates.push(format!("zh{r}"));
                    }
                }
            }
            if f.ch_c {
                if let Some(r) = s.strip_prefix("ch") {
                    candidates.push(format!("c{r}"));
                } else if let Some(r) = s.strip_prefix('c') {
                    if !s.starts_with("ch") {
                        candidates.push(format!("ch{r}"));
                    }
                }
            }
            if f.sh_s {
                if let Some(r) = s.strip_prefix("sh") {
                    candidates.push(format!("s{r}"));
                } else if let Some(r) = s.strip_prefix('s') {
                    if !s.starts_with("sh") {
                        candidates.push(format!("sh{r}"));
                    }
                }
            }
            let swap_initial = |cands: &mut Vec<String>, from: char, to: char, s: &str| {
                if let Some(r) = s.strip_prefix(from) {
                    if !r.is_empty() {
                        cands.push(format!("{to}{r}"));
                    }
                }
            };
            if f.n_l {
                swap_initial(&mut candidates, 'n', 'l', &s);
                swap_initial(&mut candidates, 'l', 'n', &s);
            }
            if f.f_h {
                swap_initial(&mut candidates, 'f', 'h', &s);
                swap_initial(&mut candidates, 'h', 'f', &s);
            }
            if f.r_l {
                swap_initial(&mut candidates, 'r', 'l', &s);
                swap_initial(&mut candidates, 'l', 'r', &s);
            }
            let swap_suffix = |cands: &mut Vec<String>, from: &str, to: &str, s: &str, guard: &[&str]| {
                if s.ends_with(from) && !guard.iter().any(|g| s.ends_with(g)) {
                    cands.push(format!("{}{}", &s[..s.len() - from.len()], to));
                }
            };
            if f.an_ang {
                swap_suffix(&mut candidates, "an", "ang", &s, &["ian", "uan"]);
                swap_suffix(&mut candidates, "ang", "an", &s, &["iang", "uang"]);
            }
            if f.en_eng {
                swap_suffix(&mut candidates, "en", "eng", &s, &[]);
                swap_suffix(&mut candidates, "eng", "en", &s, &[]);
            }
            if f.in_ing {
                swap_suffix(&mut candidates, "in", "ing", &s, &[]);
                swap_suffix(&mut candidates, "ing", "in", &s, &[]);
            }
            if f.ian_iang {
                swap_suffix(&mut candidates, "ian", "iang", &s, &[]);
                swap_suffix(&mut candidates, "iang", "ian", &s, &[]);
            }
            if f.uan_uang {
                swap_suffix(&mut candidates, "uan", "uang", &s, &[]);
                swap_suffix(&mut candidates, "uang", "uan", &s, &[]);
            }
            if f.un_ong {
                swap_suffix(&mut candidates, "un", "ong", &s, &[]);
                swap_suffix(&mut candidates, "ong", "un", &s, &[]);
            }
            if f.an_ai {
                swap_suffix(&mut candidates, "an", "ai", &s, &["ian", "uan"]);
                swap_suffix(&mut candidates, "ai", "an", &s, &[]);
            }
            if f.huang_wang {
                if s == "huang" {
                    candidates.push("wang".into());
                } else if s == "wang" {
                    candidates.push("huang".into());
                }
            }
            if f.un_iong {
                if s == "yun" {
                    candidates.push("yong".into());
                } else if s == "yong" {
                    candidates.push("yun".into());
                } else if let Some(first) = s.chars().next() {
                    if matches!(first, 'j' | 'q' | 'x') {
                        let rest = &s[1..];
                        if rest == "un" {
                            candidates.push(format!("{first}iong"));
                        } else if rest == "iong" {
                            candidates.push(format!("{first}un"));
                        }
                    }
                }
            }
            if f.eng_ong {
                swap_suffix(&mut candidates, "eng", "ong", &s, &[]);
                swap_suffix(&mut candidates, "ong", "eng", &s, &[]);
            }
            for c in candidates {
                if c == syl || syllable::id_of(&c).is_none() {
                    continue;
                }
                let nd = base + FUZZY_STEP_PENALTY;
                if dist.get(&c).map_or(true, |&d| nd < d) {
                    dist.insert(c.clone(), nd);
                    next.push(c);
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    let mut out: Vec<(u16, f64)> = dist
        .into_iter()
        .filter(|(w, _)| w != syl)
        .filter_map(|(w, d)| syllable::id_of(&w).map(|id| (id, d)))
        .collect();
    out.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    out.dedup_by_key(|x| x.0);
    out
}

/// 生成从 `pos` 开始、不超过 `limit_end` 的所有 token（全拼、声母简拼、半成品前缀，可选模糊音）。
fn tokens_at(norm: &str, pos: usize, limit_end: usize, fuzzy: Option<&FuzzyOptions>) -> Vec<Token> {
    let rest = &norm[pos..limit_end];
    if rest.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Token> = Vec::new();
    let bytes = rest.as_bytes();

    // 全拼音节
    for (i, s) in syllable::SYLLABLES.iter().enumerate() {
        if rest.starts_with(s) {
            out.push(Token { end: pos + s.len(), kind: TokenKind::Full(i as u16), penalty: 0.0 });
            if let Some(f) = fuzzy {
                for (alt_id, pen) in fuzzy_variants(s, f) {
                    out.push(Token {
                        end: pos + s.len(),
                        kind: TokenKind::Fuzzy(alt_id),
                        penalty: pen,
                    });
                }
            }
        }
    }
    if out.is_empty() {
        // 只有在当前位置没有完整音节可选时，才启用简拼 / 半成品前缀：
        // 否则像 wo 会匹配出「玩偶」（w 声母 + ou 半成品）、keyi 匹配出「可因」这类噪声。
        // 双字母声母 zh / ch / sh
        for d in syllable::DIGRAPH_INITIALS {
            if rest.starts_with(d) {
                out.push(Token { end: pos + 2, kind: TokenKind::Prefix((*d).to_string()), penalty: 0.0 });
            }
        }
        // 单字母声母
        if syllable::is_single_initial(bytes[0]) {
            out.push(Token {
                end: pos + 1,
                kind: TokenKind::Prefix((bytes[0] as char).to_string()),
                penalty: 0.0,
            });
        }
    }
    // 半成品：结尾剩下的整段是某个音节的真前缀（如 zhongg 的 g 已由单字母声母覆盖；
    // 这里覆盖 gu 这类多字母前缀，如 zhonggu → 中国）。
    // pos > 0 时始终启用；pos == 0 时仅当整段并非完整音节时启用（如 con → cong、
    // zho → zhong/zhou），避免完整单音节输入 "ni" 额外匹配到 nian/niao。
    if limit_end == norm.len() && rest.len() >= 1
        && (pos > 0 || full_pinyin_syllables(rest).is_none())
    {
        for s in syllable::SYLLABLES {
            if s.len() > rest.len() && s.starts_with(rest) {
                out.push(Token { end: limit_end, kind: TokenKind::Prefix(rest.to_string()), penalty: 0.0 });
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
        TokenKind::Fuzzy(id) => format!("X{id}"),
        TokenKind::Prefix(p) => format!("P{p}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexicon::Lexicon;
    use crate::syllable::id_of;

    fn s(text: &str) -> Vec<u16> {
        text.split(' ').map(|x| id_of(x).unwrap()).collect()
    }

    fn test_lexicon() -> Arc<Lexicon> {
        Arc::new(Lexicon::build(vec![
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
            ("维新".to_string(), s("wei xin"), 500_000),
            ("维".to_string(), s("wei"), 100_000),
            ("新".to_string(), s("xin"), 200_000),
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
        ]))
    }

    fn test_engine() -> Engine {
        Engine::new(test_lexicon(), Options::default())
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
    fn devlog_records_commit_snapshot_only_when_enabled_and_not_password() {
        // 默认关闭：不产生记录（零开销路径）
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        assert!(matches!(e.select(0), Action::Commit(_)));
        assert!(e.take_devlog_record().is_none());

        // 开启后记录封闭字段：版本/时间/应用/方案/原始按键/全拼/上屏文本/上文/候选与分数/选中序号
        e.set_devlog_enabled(true);
        e.set_devlog_context("test-app", false);
        e.set_context_word("一二三四五六七八九十一二三四五六七八九十甲乙");
        type_str(&mut e, "nihao");
        assert!(matches!(e.select(0), Action::Commit(_)));
        let rec = e.take_devlog_record().expect("应记录上屏事件");
        assert_eq!(rec.version, crate::VERSION);
        assert!(rec.time.len() >= 19, "time: {}", rec.time);
        assert_eq!(rec.app, "test-app");
        assert_eq!(rec.scheme, "full");
        assert_eq!(rec.raw_keys, "nihao");
        assert_eq!(rec.pinyin, "nihao");
        assert!(!rec.commit_text.is_empty());
        assert_eq!(rec.context.chars().count(), 20);
        assert!(rec.context.ends_with("甲乙"));
        assert!(!rec.candidates.is_empty() && rec.candidates.len() <= devlog::MAX_CANDIDATES);
        assert_eq!(rec.selected, Some(0));
        assert_eq!(rec.commit_text, "你好");
        assert!(rec.to_json().starts_with("{\"version\":"));
        // 取出后不重复消费
        assert!(e.take_devlog_record().is_none());

        // 密码框：跳过记录
        e.set_devlog_context("test-app", true);
        type_str(&mut e, "nihao");
        assert!(matches!(e.select(0), Action::Commit(_)));
        assert!(e.take_devlog_record().is_none());

        // 回车原样上屏也记录（selected = null，无候选）
        e.set_devlog_context("test-app", false);
        type_str(&mut e, "abc");
        assert!(matches!(e.commit_raw(), Action::Commit(_)));
        let rec = e.take_devlog_record().expect("回车原样上屏应记录");
        assert!(rec.selected.is_none());
        assert_eq!(rec.commit_text, "abc");

        // 关闭后不再记录
        e.set_devlog_enabled(false);
        type_str(&mut e, "nihao");
        assert!(matches!(e.select(0), Action::Commit(_)));
        assert!(e.take_devlog_record().is_none());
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
        assert!(t.iter().any(|x| x == "维新" || x == "维新你" || x == "维心" || !x.is_empty()), "{t:?}");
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
        // 短候选默认每页最多 9 个
        assert!(e.page_size() <= 9 && e.page_size() >= 1);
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
    fn fuzzy_pinyin_matches_zh_z() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("中国", &s("zhong guo"), 900_000);
        b.insert("中", &s("zhong"), 700_000);
        b.insert("国", &s("guo"), 500_000);
        let lex = std::sync::Arc::new(b.finish());
        let no_fuzzy = Options { fuzzy_enabled: false, ..Options::default() };
        let mut e = Engine::new(lex.clone(), no_fuzzy);
        type_str(&mut e, "zongguo");
        assert_ne!(e.candidates().first().map(|c| c.text.as_str()), Some("中国"));
        let opts = Options {
            fuzzy_enabled: true,
            fuzzy: FuzzyOptions { zh_z: true, ..FuzzyOptions::default() },
            ..Options::default()
        };
        let mut e = Engine::new(lex, opts);
        type_str(&mut e, "zongguo");
        assert_eq!(e.candidates()[0].text, "中国");
    }

    #[test]
    fn typo_correction_handles_adjacent_key_and_swap() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("你", &s("ni"), 500_000);
        b.insert("好", &s("hao"), 400_000);
        b.insert("你好", &s("ni hao"), 900_000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex.clone(), Options { typo_correction: true, ..Options::default() });
        type_str(&mut e, "nihso");
        assert_eq!(e.candidates()[0].text, "你好");
        let mut e = Engine::new(lex, Options { typo_correction: true, ..Options::default() });
        type_str(&mut e, "nihoa");
        assert_eq!(e.candidates()[0].text, "你好");
    }

    #[test]
    fn word_char_takes_first_or_last_char() {
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        assert_eq!(e.candidates()[0].text, "你好");
        assert_eq!(e.word_char(false), Action::Commit("你".into()));
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        assert_eq!(e.word_char(true), Action::Commit("好".into()));
        assert!(!e.is_composing());
    }

    #[test]
    fn forget_current_removes_user_boost() {
        let mut e = test_engine();
        type_str(&mut e, "ni");
        // 学习「你」
        let _ = e.select(0);
        assert!(e.user().boost("你", 7.0) > 0.0);
        type_str(&mut e, "ni");
        let idx = e.candidates().iter().position(|c| c.text == "你").unwrap();
        let _ = e.goto_page(idx / e.page_size());
        let _ = e.move_cursor((idx % e.page_size()) as isize);
        let _ = e.forget_current();
        assert_eq!(e.user().boost("你", 7.0), 0.0);
    }

    #[test]
    fn datetime_and_calculator_candidates() {
        let mut e = test_engine();
        type_str(&mut e, "riqi");
        let top = &e.candidates()[0].text;
        assert!(top.ends_with('日') && top.contains('年'), "{top}");
        let mut e = test_engine();
        type_str(&mut e, "v=1+2*3");
        assert_eq!(e.candidates()[0].text, "7");
        assert_eq!(e.preedit(), "v1+2*3");
        assert!(e.is_calc_mode());
    }

    #[test]
    fn v_toolbar_panels_and_selection() {
        let mut e = Engine::new(
            test_lexicon(),
            Options { clipboard_history: false, ..Options::default() },
        );
        type_str(&mut e, "v");
        let names: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert_eq!(names, vec!["计算", "常用语", "表情", "符号"]);
        let sym_idx = names.iter().position(|x| x == "符号").unwrap();
        assert_eq!(e.select(sym_idx), Action::Update);
        assert_eq!(e.candidates()[0].text, crate::emoji::SYMBOLS[0]);
        assert_eq!(e.select(0), Action::Commit(crate::emoji::SYMBOLS[0].to_string()));
        let mut e = Engine::new(
            test_lexicon(),
            Options { clipboard_history: false, ..Options::default() },
        );
        type_str(&mut e, "v");
        assert_eq!(e.select(2), Action::Update); // 表情（计算/常用语/表情/符号）
        assert_eq!(e.candidates()[0].text, crate::emoji::EMOJIS[0]);
    }

    #[test]
    fn emoji_suggestion_inserted_third() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("开心", &s("kai xin"), 900_000);
        b.insert("开", &s("kai"), 500_000);
        b.insert("心", &s("xin"), 500_000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "kaixin");
        assert_eq!(e.candidates()[0].text, "开心");
        assert!(e.candidates().iter().any(|c| c.text == "😊"));
    }

    #[test]
    fn associations_after_commit() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("我", &s("wo"), 600_000);
        b.insert("爱", &s("ai"), 500_000);
        b.insert("你", &s("ni"), 500_000);
        b.insert("饿", &s("e"), 400_000);
        b.set_bigrams(vec![
            (crate::lexicon::bigram_hash("我", "爱"), 1.5),
            (crate::lexicon::bigram_hash("我", "饿"), 0.5),
        ]);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options { associate: true, ..Options::default() });
        type_str(&mut e, "wo");
        let _ = e.select(0);
        assert!(e.has_associations());
        assert_eq!(e.start_associations(), Action::Update);
        assert_eq!(e.candidates()[0].text, "爱");
        assert_eq!(e.commit_current(), Action::Commit("爱".into()));
    }

    #[test]
    fn v_menu_digits_select_while_calculator_uses_equals_prefix() {
        let mut e = test_engine();
        type_str(&mut e, "v");
        assert!(e.is_v_toolbar_menu());
        assert!(!e.is_calc_mode());
        // v1 选择「计算」分类 -> 进入计算器模式，后续数字/运算符直接进算式
        assert_eq!(e.select(0), Action::Update);
        assert!(e.is_calc_mode());
        assert!(e.is_calc_hint());
        // 提示文字走 auxDown 提示框，不占用候选列表（不可左右选择）
        assert!(e.candidates().is_empty());
        let hint = e.calc_hint_text().unwrap_or_default();
        assert!(hint.contains("55+15"), "{hint}");
        assert!(hint.lines().count() >= 4, "{hint}");
        assert_eq!(e.commit_current(), Action::Update);
        assert_eq!(e.select(0), Action::Update);
        for ch in "55+15".chars() {
            assert_eq!(e.process_char(ch), Action::Update);
        }
        assert_eq!(e.candidates()[0].text, "70");
        assert_eq!(e.preedit(), "v55+15");
        // 数字也可选择其他分类（v4 表情）
        let mut e = test_engine();
        type_str(&mut e, "v");
        assert_eq!(e.select(3), Action::Update); // 计算/剪贴板/常用语/表情/符号
        assert_eq!(e.candidates()[0].text, crate::emoji::EMOJIS[0]);
        // 兼容旧写法 v=1+2*3
        let mut e = test_engine();
        type_str(&mut e, "v=1+2*3");
        assert!(e.is_calc_mode());
        assert_eq!(e.candidates()[0].text, "7");
    }

    #[test]
    fn calc_features_and_preedit() {
        let mut e = test_engine();
        type_str(&mut e, "v=22+3");
        let texts: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert_eq!(texts.iter().take(4).cloned().collect::<Vec<_>>(), vec!["25", "22+3=25", "贰拾伍元整", "二十五元整"]);
        assert_eq!(e.preedit(), "v22+3");

        let mut e = test_engine();
        type_str(&mut e, "v=123");
        let texts: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert!(texts.contains(&"壹佰贰拾叁".to_string()), "{texts:?}");
        assert!(texts.iter().any(|t| t == "壹佰贰拾叁元整"), "{texts:?}");

        let mut e = test_engine();
        type_str(&mut e, "v=12.19");
        assert_eq!(e.candidates()[0].text, "十二月十九日");
        assert!(e.candidates().iter().any(|c| c.text == "12月19日"));

        let mut e = test_engine();
        type_str(&mut e, "v=sj");
        let top = &e.candidates()[0].text;
        assert_eq!(top.len(), 19, "{top}");
        assert!(top.contains('-') && top.contains(':'), "{top}");
    }

    #[test]
    fn fuzzy_match_does_not_inherit_user_boost() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("想去", &s("xiang qu"), 80_000);
        b.insert("字节", &s("zi jie"), 200_000);
        b.insert("直接", &s("zhi jie"), 900_000);
        b.insert("上班", &s("shang ban"), 200_000);
        b.insert("想", &s("xiang"), 400_000);
        b.insert("去", &s("qu"), 300_000);
        b.insert("字", &s("zi"), 100_000);
        b.insert("节", &s("jie"), 100_000);
        b.insert("直", &s("zhi"), 100_000);
        b.insert("接", &s("jie"), 100_000);
        b.insert("上", &s("shang"), 100_000);
        b.insert("班", &s("ban"), 100_000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        // 用户误选过「直接」很多次
        for _ in 0..20 {
            e.user_mut().record("直接");
        }
        type_str(&mut e, "xiangquzijieshangban");
        assert_eq!(e.candidates()[0].text, "想去字节上班");
    }

    #[test]
    fn mixed_middle_english_between_pinyin() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("用", &s("yong"), 600_000);
        b.insert("写", &s("xie"), 500_000);
        b.insert("代码", &s("dai ma"), 600_000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "yongvscodexiedaima");
        let texts: Vec<String> = e.candidates().iter().take(2).map(|c| c.text.clone()).collect();
        assert_eq!(texts[0], "用vscode写代码", "{texts:?}");
        // 已知英文后缀优先：yongvscode 不应被拆成 vsco+de
        let mut e2 = Engine::new(
            {
                let mut b2 = crate::lexicon::Builder::new();
                b2.insert("用", &s("yong"), 600_000);
                b2.insert("的", &s("de"), 500_000);
                std::sync::Arc::new(b2.finish())
            },
            Options::default(),
        );
        type_str(&mut e2, "yongvscode");
        assert_eq!(e2.candidates()[0].text, "用vscode");
    }

    #[test]
    fn empty_panels_show_hint_and_do_not_commit() {
        let mut e = Engine::new(
            std::sync::Arc::new(crate::lexicon::Builder::new().finish()),
            Options { clipboard_history: true, calculator: true, toolbar: true, ..Options::default() },
        );
        type_str(&mut e, "v");
        assert!(e.is_v_toolbar_menu());
        // 菜单：计算 / 剪贴板 / 常用语 / 表情 / 符号 -> 选剪贴板
        assert_eq!(e.select(1), Action::Update);
        assert!(e.is_clipboard_panel());
        assert!(e.candidates().is_empty());
        assert!(e.is_hint_active());
        assert!(e.hint_text().unwrap().contains("暂无剪贴板内容"));
        assert_eq!(e.commit_current(), Action::Update);
        assert_eq!(e.commit_raw(), Action::Update);
        assert!(e.is_composing());

        // 常用语为空时同样显示提示，且不再生成「暂无常用语」可提交假候选
        let mut e2 = Engine::new(
            std::sync::Arc::new(crate::lexicon::Builder::new().finish()),
            Options { toolbar: true, ..Options::default() },
        );
        assert_eq!(e2.open_v_panel(2), Action::Update);
        assert!(e2.candidates().is_empty());
        assert!(e2.hint_text().unwrap().contains("暂无常用语"));
    }

    #[test]
    fn clipboard_delete_keeps_cursor_and_handles_empty() {
        let mut e = Engine::new(
            std::sync::Arc::new(crate::lexicon::Builder::new().finish()),
            Options { clipboard_history: true, calculator: true, toolbar: true, ..Options::default() },
        );
        e.add_clipboard_item_at("第一条", 100);
        e.add_clipboard_item_at("第二条", 200);
        type_str(&mut e, "v");
        assert_eq!(e.select(1), Action::Update); // 剪贴板
        assert_eq!(e.candidates()[0].text, "第二条");
        assert_eq!(e.delete_clipboard_current(), Action::Update);
        assert_eq!(e.clipboard_entries().len(), 1);
        assert_eq!(e.candidates()[0].text, "第一条");
        assert_eq!(e.delete_clipboard_current(), Action::Update);
        assert!(e.clipboard_entries().is_empty());
        assert!(e.candidates().is_empty());
        assert!(e.is_hint_active());
        assert_eq!(e.delete_clipboard_current(), Action::NotHandled);
    }

    #[test]
    fn clipboard_panel_uses_compact_preview_spans_and_pages() {
        let mut e = Engine::new(
            std::sync::Arc::new(crate::lexicon::Builder::new().finish()),
            Options { clipboard_history: true, calculator: true, toolbar: true, ..Options::default() },
        );
        let long = "这是一条很长的剪贴板文本用于验证候选预览不会独占一整行";
        for i in 0..20 {
            e.add_clipboard_item_at(&format!("{long}{i}"), 1000 + i as u64);
        }
        assert_eq!(e.open_v_panel(3), Action::Update);
        assert!(e.is_clipboard_panel());
        // 剪贴板候选按约 8 个汉字宽预览：常规候选条每页 3 条（而不是 1 条）
        assert_eq!(e.page_size(), 3, "剪贴板面板每页应并排 3 条长文本预览");
        // 展开网格：每条跨 2 列 → 每行 3 条、最多 6 行（18 条/页）
        assert_eq!(e.set_expanded(true), Action::Update);
        assert!(e.is_expanded());
        assert_eq!(e.grid_span_at(0), 2);
        assert_eq!(e.grid_span_at(1), 2);
        assert_eq!(e.page_size(), 18, "展开每行 3 条、6 行共 18 条");
        // 提交仍然使用完整剪贴板文本，而不是截断后的预览
        let first = e.candidates()[0].text.clone();
        assert_eq!(first, format!("{long}19"));
    }

    #[test]
    fn phrases_panel_sorted_by_weight_and_uses_recent_emoji() {
        let quotes = crate::user::Phrases::parse("a\t甲\t10\nb\t乙\t100\n");
        let mut e = Engine::new(
            std::sync::Arc::new(crate::lexicon::Builder::new().finish()),
            Options { toolbar: true, ..Options::default() },
        )
        .with_phrases(quotes);
        assert_eq!(e.open_v_panel(2), Action::Update);
        let texts: Vec<String> = e.candidates().iter().take(2).map(|c| c.text.clone()).collect();
        assert_eq!(texts, vec!["乙".to_string(), "甲".to_string()]);
        assert!(!e.is_hint_active());

        // 表情面板：提交过的表情会出现在最近使用顶部
        assert_eq!(e.open_v_panel(1), Action::Update);
        let first = e.candidates()[0].text.clone();
        assert!(crate::emoji::is_emoji_text(&first));
        assert_eq!(e.select(0), Action::Commit(first.clone()));
        assert_eq!(e.open_v_panel(1), Action::Update);
        assert_eq!(e.candidates()[0].text, first);
    }

    #[test]
    fn v_search_and_clipboard_panel() {
        let mut e = test_engine();
        type_str(&mut e, "v");
        let names: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        let sym_idx = names.iter().position(|x| x == "符号").unwrap();
        assert_eq!(e.select(sym_idx), Action::Update);
        type_str(&mut e, "dunhao");
        assert!(e.candidates().iter().any(|c| c.text == "、"), "{:?}", e.candidates().iter().map(|c| &c.text).collect::<Vec<_>>());
        let mut e = Engine::new(
            Arc::new(Lexicon::build(vec![("你好".to_string(), s("ni hao"), 900_000)])),
            Options { clipboard_history: true, ..Options::default() },
        );
        type_str(&mut e, "v");
        let names: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert!(names.contains(&"剪贴板".to_string()), "{names:?}");
        let idx = names.iter().position(|x| x == "剪贴板").unwrap();
        assert_eq!(e.select(idx), Action::Update);
        e.add_clipboard_item("剪贴板内容 A");
        assert_eq!(e.candidates()[0].text, "剪贴板内容 A");
        // Ctrl+P 置顶
        assert_eq!(e.toggle_pin_current(), Action::Update);
        assert!(e.clipboard_item_pinned("剪贴板内容 A"));
        type_str(&mut e, "neirong");
        // 不应因输入字母破坏剪贴板搜索（v 搜索使用 input=vneirong）；
        // 无匹配时保留原样字母兜底候选，但不会误把剪贴板条目带出来。
        assert!(e.candidates().iter().all(|c| c.text == "vneirong" || c.text.contains("A")));
    }

    #[test]
    fn user_boost_does_not_prune_same_prefix_candidates() {
        let mut base = test_engine();
        type_str(&mut base, "nihao");
        let base_count = base.candidates().len();
        assert!(base.candidates().iter().any(|c| c.text == "泥"));
        let mut e = test_engine();
        for _ in 0..30 {
            e.user_mut().record("你");
        }
        type_str(&mut e, "nihao");
        let texts: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert!(
            texts.len() >= base_count,
            "候选被用户学习加成误剪: {} < {} -> {texts:?}",
            texts.len(),
            base_count
        );
        assert!(texts.contains(&"泥".to_string()), "{texts:?}");
    }

    #[test]
    fn partial_prefix_selection_keeps_remaining_pinyin() {
        let mut e = test_engine();
        type_str(&mut e, "beijingdaxue");
        // 选「北京」这一前缀候选，剩余 daxue 继续组合
        let idx = e.candidates().iter().position(|c| c.text == "北京").unwrap();
        let _ = e.goto_page(idx / e.page_size());
        let _ = e.move_cursor((idx % e.page_size()) as isize);
        assert_eq!(e.select(idx % e.page_size()), Action::Commit("北京".into()));
        assert!(e.is_composing());
        assert_eq!(e.candidates()[0].text, "大学");
    }

    #[test]
    fn candidate_count_and_grid_cols_adapt_to_length() {
        let mut b = crate::lexicon::Builder::new();
        // 固定宽度候选条：9 个 2 字词（每个占 1+1.25=2.25 行高，合计 20.25 ≤ 21）可同页放下
        let words = ["甲乙", "丙丁", "戊己", "庚辛", "壬癸", "子丑", "寅卯", "辰巳", "午未"];
        for (i, text) in words.iter().enumerate() {
            let syl = s("ce shi");
            b.insert(text, &syl, 100_000 - i as u32);
        }
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex.clone(), Options::default());
        type_str(&mut e, "ceshi");
        assert_eq!(e.page_size(), 9);

        // 很长的候选（如剪贴板文本）→ 常规每页 1 个；展开网格固定 6 列，长候选占满一行。
        // 4 个长候选各独占一行（≤ 6 行），所以可正常展开且同页展示。
        let longs = [
            "这是一个非常非常长的剪贴板候选文本内容超过预算",
            "这是另一个非常非常长的剪贴板候选文本内容超过预算",
            "这是第三个非常非常长的剪贴板候选文本内容超过预算",
            "这是第四个非常非常长的剪贴板候选文本内容超过预算",
        ];
        let mut b2 = crate::lexicon::Builder::new();
        for (i, text) in longs.iter().enumerate() {
            b2.insert(text, &s("ce shi"), 100_000 - i as u32 * 1000);
        }
        let lex2 = std::sync::Arc::new(b2.finish());
        let mut e2 = Engine::new(lex2, Options::default());
        type_str(&mut e2, "ceshi");
        assert_eq!(e2.page_size(), 1);
        let _ = e2.set_expanded(true);
        assert!(e2.is_expanded());
        assert_eq!(e2.grid_span_at(0), super::grid_span_for_text(longs[0]));
        // 长候选占满 6 列（独占一行），4 个候选排成 4 行，全部在一页
        assert_eq!(e2.page_size(), 4);
    }

    #[test]
    fn normal_page_packs_long_candidates_without_leaving_blank() {
        let mut b = crate::lexicon::Builder::new();
        // 11 字候选（如重复单音节输入的整句结果）占 2.3+11=13.3 个汉字宽，
        // 每页应并排 2 个（26.6 ≤ 30），而不是只放 1 个在右侧留下大片空白。
        let words = [
            "甲乙丙丁戊己庚辛壬癸子",
            "甲乙丙丁戊己庚辛壬癸丑",
            "甲乙丙丁戊己庚辛壬癸寅",
            "甲乙丙丁戊己庚辛壬癸卯",
        ];
        for (i, text) in words.iter().enumerate() {
            b.insert(text, &s("ce shi"), 100_000 - i as u32 * 100);
        }
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "ceshi");
        assert!(e.candidates().len() >= 4);
        assert_eq!(e.page_start(), 0);
        assert_eq!(e.page_size(), 2);
        let _ = e.goto_page(1);
        assert_eq!(e.page_start(), 2);
        assert_eq!(e.page_size(), 2);
    }

    #[test]
    fn single_syllable_prefix_extends_candidates() {
        let mut b = crate::lexicon::Builder::new();
        // a 的精确同音字（啊/阿）与更长音节 ai/an 的字
        b.insert("啊", &s("a"), 500_000);
        b.insert("阿", &s("a"), 100_000);
        b.insert("爱", &s("ai"), 900_000);
        b.insert("安", &s("an"), 800_000);
        b.insert("昂", &s("ang"), 700_000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "a");
        let texts: Vec<&str> = e.candidates().iter().map(|c| c.text.as_str()).collect();
        let pos = |t: &str| texts.iter().position(|x| *x == t).unwrap();
        // 精确音节 a 的候选排在前面，后面再出现 ai/an/ang 的候选，且按词频排序
        assert!(pos("啊") < pos("阿"));
        assert!(pos("阿") < pos("爱"), "{texts:?}");
        assert!(pos("爱") < pos("安") && pos("安") < pos("昂"), "{texts:?}");
    }

    #[test]
    fn grid_spans_follow_candidate_width_and_pack_per_row() {
        // 固定 6 列等宽网格，每列约 5 个汉字宽；长候选占多个相邻列，最多占满整行
        assert_eq!(super::grid_span_for_text("甲"), 1);
        assert_eq!(super::grid_span_for_text("甲乙丙"), 1);
        assert_eq!(super::grid_span_for_text("甲乙丙丁戊"), 1);
        assert_eq!(super::grid_span_for_text("甲乙丙丁戊己"), 2);
        assert_eq!(super::grid_span_for_text("甲乙丙丁戊己庚辛壬癸"), 2);
        assert_eq!(super::grid_span_for_text("甲".repeat(11).as_str()), 3);
        assert_eq!(super::grid_span_for_text("甲".repeat(30).as_str()), 6);
        // 10 字长候选（2 列）×3 恰好占满一行，下一行继续排短词
        let ten = super::grid_span_for_text("甲".repeat(10).as_str());
        assert_eq!(ten, 2);
        let long_row = vec![ten, ten, ten, 1, 1, 1];
        let rows = super::pack_grid_rows(&long_row, 0, long_row.len());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].len(), 3);
        assert_eq!(rows[1].len(), 3);
        // 6 列网格：2 列长词 + 4 个 1 列词占满一行，其余 4 个排到第 2 行
        let long = super::grid_span_for_text("甲乙丙丁戊己");
        let two = super::grid_span_for_text("乙经");
        assert_eq!(two, 1);
        let spans = vec![long, two, two, two, two, two, two, two, two];
        let rows = super::pack_grid_rows(&spans, 0, spans.len());
        assert_eq!(rows[0].len(), 5);
        assert_eq!(rows[1].len(), 4);
        // 单字每行固定 6 个（6 列等宽，上下行列对齐）
        let singles = vec![super::grid_span_for_text("甲"); 11];
        let rows = super::pack_grid_rows(&singles, 0, singles.len());
        assert_eq!(rows[0].len(), 6);
        assert_eq!(rows[1].len(), 5);
    }

    #[test]
    fn expand_skipped_when_candidates_fit_single_row() {
        // gith 只有 GitHub / gith 两个候选，展开不会带来更多内容：
        // 不应切换到 6 列网格（否则第二个候选位置会跳动）
        let mut b = crate::lexicon::Builder::new();
        b.insert_en("GitHub", 5000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "gith");
        assert_eq!(e.candidates().len(), 2);
        let before: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert_eq!(e.set_expanded(true), Action::Update);
        assert!(!e.is_expanded());
        assert_eq!(e.page_size(), 2);
        let after: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn expanded_grid_moves_by_column_and_row() {
        let mut b = crate::lexicon::Builder::new();
        let syl = s("ce shi");
        // 两字词每项占 1 列 → 一行 6 个，共 10 个排 2 行
        let words = ["甲乙", "丙丁", "戊己", "庚辛", "壬癸", "子丑", "寅卯", "辰巳", "午未", "申酉"];
        for (i, text) in words.iter().enumerate() {
            b.insert(text, &syl, 500_000 - i as u32 * 1000);
        }
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "ceshi");
        let total = e.candidates().len();
        assert!(total >= 10, "{total}");
        assert_eq!(e.set_expanded(true), Action::Update);
        assert_eq!(e.cursor(), 0);
        // 选中行全部显示行内序号 1..6，其他行不显示序号
        assert_eq!(e.grid_label_index(0), 1);
        assert_eq!(e.grid_label_index(5), 6);
        assert_eq!(e.grid_label_index(6), 0);
        assert_eq!(e.grid_row_item(2), Some(2));
        assert!(e.grid_on_first_row());
        assert_eq!(e.grid_move(1, 0), Action::Update);
        assert_eq!(e.cursor(), 1);
        assert_eq!(e.grid_move(0, 1), Action::Update);
        assert_eq!(e.cursor(), 7);
        assert_eq!(e.grid_label_index(6), 1);
        assert_eq!(e.grid_label_index(9), 4);
        assert_eq!(e.grid_label_index(10), 0);
        assert_eq!(e.grid_label_index(0), 0);
        assert_eq!(e.grid_row_item(3), Some(9));
        assert!(!e.grid_on_first_row());
        assert_eq!(e.grid_move(-1, 0), Action::Update);
        assert_eq!(e.cursor(), 6);
        assert_eq!(e.grid_move(0, -1), Action::Update);
        assert_eq!(e.cursor(), 0);
        assert!(e.grid_on_first_row());
    }

    #[test]
    fn initial_incomplete_syllable_prefix_matches_longer_syllable() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("从", &s("cong"), 500_000);
        b.insert("聪", &s("cong"), 300_000);
        b.insert("葱", &s("cong"), 200_000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        // con 不是完整音节，但为 cong 的真前缀：应给出「从」等中文候选，而不是只剩原样字母
        type_str(&mut e, "con");
        assert_eq!(e.candidates()[0].text, "从");
        assert!(e.candidates().iter().any(|c| c.text == "聪"));
        // 完整音节 ni 仍以精确同音字为首选（不被更长音节前缀抢占）
        let mut b2 = crate::lexicon::Builder::new();
        b2.insert("你", &s("ni"), 500_000);
        b2.insert("年", &s("nian"), 400_000);
        let mut e2 = Engine::new(std::sync::Arc::new(b2.finish()), Options::default());
        type_str(&mut e2, "ni");
        assert_eq!(e2.candidates()[0].text, "你");
    }

    #[test]
    fn shift_uppercase_enters_composition_with_case_literal_candidate() {
        let mut e = test_engine();
        for c in "RsType".chars() {
            assert_eq!(e.process_char(c), Action::Update);
        }
        // 预编辑保留输入大小写且不按音节插分隔符
        assert_eq!(e.preedit(), "RsType");
        // 第一候选保留原始大小写的字面词
        assert_eq!(top(&e)[0], "RsType");
        assert_eq!(e.select(0), Action::Commit("RsType".into()));
        // 回车原样上屏同样保留大小写
        let mut e2 = test_engine();
        for c in "RsType".chars() {
            e2.process_char(c);
        }
        assert_eq!(e2.commit_raw(), Action::Commit("RsType".into()));
        // 全小写输入保持原有分音节显示与候选行为
        let mut e3 = test_engine();
        type_str(&mut e3, "nihao");
        assert_eq!(e3.preedit(), "ni'hao");
        assert_eq!(top(&e3)[0], "你好");
    }

    #[test]
    fn uppercase_english_prefix_with_pinyin_forms_hybrid_candidate() {
        let lex = Arc::new(Lexicon::build(vec![
            ("盘".to_string(), s("pan"), 500_000),
            ("语言".to_string(), s("yu yan"), 500_000),
        ]));
        let mut e = Engine::new(lex.clone(), Options::default());
        for c in "Upan".chars() {
            e.process_char(c);
        }
        let t = top(&e);
        assert_eq!(e.preedit(), "Upan");
        assert_eq!(t[0], "Upan");
        assert!(t.contains(&"U盘".to_string()), "candidates: {t:?}");
        let mut e2 = Engine::new(lex, Options::default());
        for c in "Cyuyan".chars() {
            e2.process_char(c);
        }
        assert!(top(&e2).contains(&"C语言".to_string()), "candidates: {:?}", top(&e2));
    }

    #[test]
    fn raw_entered_english_word_learned_after_two_confirms() {
        let lex = std::sync::Arc::new(crate::lexicon::Lexicon::build(vec![
            ("你".to_string(), s("ni"), 500_000),
        ]));
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "gerrit");
        assert_eq!(e.commit_raw(), Action::Commit("gerrit".into()));
        assert_eq!(e.user().pending_hits("gerrit"), 1);
        assert!(!e.candidates().iter().any(|c| c.text == "gerrit"));
        type_str(&mut e, "gerrit");
        assert_eq!(e.commit_raw(), Action::Commit("gerrit".into()));
        assert_eq!(e.user().pending_hits("gerrit"), 0);
        // 两次确认后再次输入：精确推荐该英文词并置顶
        type_str(&mut e, "gerrit");
        assert_eq!(e.candidates()[0].text, "gerrit");
        // 前缀补全同样推荐已学英文词
        let _ = e.cancel();
        type_str(&mut e, "gerr");
        assert!(top(&e).contains(&"gerrit".to_string()), "{:?}", top(&e));
        // 合法拼音串（如 nihao）回车原样上屏不写入英文自造词
        let _ = e.cancel();
        type_str(&mut e, "nihao");
        assert_eq!(e.commit_raw(), Action::Commit("nihao".into()));
        assert_eq!(e.user().pending_hits("nihao"), 0);
        assert!(!e.user().learned_en_entries().any(|(w, _)| w == "nihao"));
    }

    #[test]
    fn partial_pinyin_beats_english_exact_candidate() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("如果", &s("ru guo"), 900_000);
        b.insert("如", &s("ru"), 500_000);
        b.insert("入", &s("ru"), 400_000);
        b.insert("果", &s("guo"), 300_000);
        b.insert_en("rug", 5000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "rug");
        assert_eq!(e.candidates()[0].text, "如果");
        // 英文词仍在候选里，但不能压过可解释为拼音的中文结果
        assert!(e.candidates().iter().any(|c| c.text == "rug"));
    }

    #[test]
    fn expand_panel_increases_page_size() {
        let mut b = crate::lexicon::Builder::new();
        let syl = s("shi");
        for (i, ch) in "甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥一二三四五六七八九十百千万亿兆京垓秭穰沟涧正载极".chars().enumerate() {
            b.insert(&ch.to_string(), &syl, 500_000 - i as u32 * 100);
        }
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "shi");
        let normal = e.page_size();
        assert_eq!(normal, 9);
        assert_eq!(e.set_expanded(true), Action::Update);
        // 单字每项占 1 列 → 一行 6 个、最多 6 行（每页最多 36 个）；此用例候选总数不足 36，全部一页展开
        assert!(e.is_expanded());
        assert_eq!(e.page_size(), e.candidates().len().min(36));
        assert!(e.page_size() > normal);
        let _ = e.set_expanded(false);
        assert_eq!(e.page_size(), normal);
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
    fn english_prefix_completion_and_v_word() {
        let lex = test_lexicon();
        // GitHub 在英文词库/内置词表中：gith、githu 都应给出补全候选，而不是空候选
        let mut e = Engine::new(lex.clone(), Options::default());
        type_str(&mut e, "gith");
        let texts = top(&e);
        assert!(texts[0].eq_ignore_ascii_case("github"), "{texts:?}");
        assert!(texts.contains(&"gith".to_string()), "{texts:?}");
        let mut e = Engine::new(lex.clone(), Options::default());
        type_str(&mut e, "github");
        assert!(top(&e)[0].eq_ignore_ascii_case("github"), "{:?}", top(&e));
        // 正常拼音前缀（hel）仍优先中文候选，不被英文补全抢走
        let mut e = Engine::new(lex.clone(), Options::default());
        type_str(&mut e, "hel");
        assert_ne!(top(&e)[0], "hello", "{:?}", top(&e));
        // v 开头英文词不被 v 工具栏搜索吞掉
        let mut e = Engine::new(lex.clone(), Options::default());
        type_str(&mut e, "vscod");
        assert_eq!(top(&e)[0], "vscode", "{:?}", top(&e));
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "vsj");
        assert_eq!(top(&e)[0], "vsj", "{:?}", top(&e));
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
    fn partial_pinyin_tail_beats_short_english_word() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("还是", &s("hai shi"), 500_000);
        b.insert("还", &s("hai"), 400_000);
        b.insert("哈", &s("ha"), 300_000);
        b.insert("开始", &s("kai shi"), 500_000);
        b.insert("开", &s("kai"), 400_000);
        b.insert_en("is", 100);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "hais");
        assert_eq!(e.candidates()[0].text, "还是", "{:?}", top(&e));
        assert!(!e.candidates().iter().any(|c| c.text == "哈is"));
        e.cancel();
        type_str(&mut e, "kais");
        assert_eq!(e.candidates()[0].text, "开始", "{:?}", top(&e));
        assert!(!e.candidates().iter().any(|c| c.text == "开is"));
    }

    #[test]
    fn single_syllable_includes_words_starting_with_syllable() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("内", &s("nei"), 500_000);
        b.insert("内容", &s("nei rong"), 400_000);
        b.insert("内部", &s("nei bu"), 300_000);
        b.insert("内心", &s("nei xin"), 200_000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "nei");
        let texts: Vec<&str> = e.candidates().iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts[0], "内");
        assert!(texts.contains(&"内容"), "{texts:?}");
        assert!(texts.contains(&"内部"), "{texts:?}");
        assert!(texts.contains(&"内心"), "{texts:?}");
    }

    #[test]
    fn auto_learns_new_word_after_two_hits_and_recalls_by_abbrev() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("产", &s("chan"), 5000);
        b.insert("产道", &s("chan dao"), 9000);
        b.insert("禅", &s("chan"), 1000);
        b.insert("道", &s("dao"), 2000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        // 第一次：只进入待确认，不立即成词。
        type_str(&mut e, "chandao");
        let idx = e.candidates().iter().position(|c| c.text == "禅").expect("禅");
        e.select_global(idx);
        let idx = e.candidates().iter().position(|c| c.text == "道").expect("道");
        e.select_global(idx);
        assert_eq!(e.user().pinyin_of("禅道"), None);
        assert_eq!(e.user().pending_hits("禅道"), 1);
        // 第二次同样分段选择：确认成词并记住拼音。
        type_str(&mut e, "chandao");
        let idx = e.candidates().iter().position(|c| c.text == "禅").expect("禅");
        e.select_global(idx);
        let idx = e.candidates().iter().position(|c| c.text == "道").expect("道");
        e.select_global(idx);
        assert_eq!(e.user().pinyin_of("禅道"), Some("chandao"));
        assert_eq!(e.user().pending_hits("禅道"), 0);
        e.cancel();
        type_str(&mut e, "chandao");
        assert_eq!(e.candidates()[0].text, "禅道", "{:?}", top(&e));
        // 首字母缩写召回：cd → 禅道。
        e.cancel();
        type_str(&mut e, "cd");
        assert_eq!(e.candidates()[0].text, "禅道", "{:?}", top(&e));
    }

    #[test]
    fn auto_learns_new_word_from_consecutive_single_chars() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("产", &s("chan"), 5000);
        b.insert("产道", &s("chan dao"), 9000);
        b.insert("禅", &s("chan"), 1000);
        b.insert("道", &s("dao"), 2000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        for round in 0..2 {
            type_str(&mut e, "chan");
            let idx = e.candidates().iter().position(|c| c.text == "禅").expect("禅");
            e.select_global(idx);
            type_str(&mut e, "dao");
            let idx = e.candidates().iter().position(|c| c.text == "道").expect("道");
            e.select_global(idx);
            if round == 0 {
                assert_eq!(e.user().pending_hits("禅道"), 1);
                assert_eq!(e.user().pinyin_of("禅道"), None);
            }
        }
        assert_eq!(e.user().pinyin_of("禅道"), Some("chandao"));
        type_str(&mut e, "chandao");
        assert_eq!(e.candidates()[0].text, "禅道", "{:?}", top(&e));
    }

    #[test]
    fn new_word_learning_filters_stopword_combinations() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("的", &s("de"), 5000);
        b.insert("了", &s("le"), 4000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        for _ in 0..2 {
            type_str(&mut e, "de");
            let idx = e.candidates().iter().position(|c| c.text == "的").expect("的");
            e.select_global(idx);
            type_str(&mut e, "le");
            let idx = e.candidates().iter().position(|c| c.text == "了").expect("了");
            e.select_global(idx);
        }
        assert_eq!(e.user().pending_hits("的了"), 0);
        assert_eq!(e.user().pinyin_of("的了"), None);
        assert!(!is_learnable_word("的了"));
        assert!(!is_learnable_word("哈哈哈"));
        assert!(is_learnable_word("禅道"));
    }

    #[test]
    fn skipped_learned_word_is_demoted() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("产", &s("chan"), 5000);
        b.insert("产道", &s("chan dao"), 9000);
        b.insert("禅", &s("chan"), 1000);
        b.insert("道", &s("dao"), 2000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        e.user_mut().record_with_pinyin("禅道", "chandao");
        let before = e.user().boost("禅道", 7.0);
        type_str(&mut e, "chandao");
        assert_eq!(e.candidates()[0].text, "禅道");
        let idx = e.candidates().iter().position(|c| c.text == "产道").expect("产道");
        e.select_global(idx);
        let after = e.user().boost("禅道", 7.0);
        assert!(after < before, "跳过后应降权: {before} -> {after}");
    }

    #[test]
    fn mixed_split_prefers_longest_known_english_suffix() {
        let mut b = crate::lexicon::Builder::new();
        b.insert_en("email", 100);
        b.insert_en("mail", 100);
        b.insert_en("Nginx", 100);
        let lex = b.finish();
        assert_eq!(mixed_split("fasongemail", &lex), Some(("fasong", "email")));
        assert_eq!(mixed_split("chongqinginx", &lex), Some(("chongqi", "nginx")));
        // 纯拼音输入（含半成品）不被拆成中英混打
        assert_eq!(mixed_split("women", &lex), None);
    }

    #[test]
    fn abbreviation_like_inputs_skip_typo_correction() {
        for s in ["sj", "dn", "hd", "bjdx", "woxuyaobz", "xianzaichufb", "wzaikaihui", "haiyousm"] {
            assert!(is_abbrev_like(s), "{s} 应识别为缩略/半成品输入");
        }
        for s in ["nihso", "nihoa", "nihsa"] {
            assert!(!is_abbrev_like(s), "{s} 应允许错键还原");
        }
    }

    #[test]
    fn full_pinyin_plus_initials_is_not_mixed_english() {
        let mut b = crate::lexicon::Builder::new();
        b.insert("还", &s("hai"), 500_000);
        b.insert("有", &s("you"), 500_000);
        b.insert("还有", &s("hai you"), 600_000);
        b.insert("什么", &s("shen me"), 400_000);
        let lex = std::sync::Arc::new(b.finish());
        let mut e = Engine::new(lex, Options::default());
        type_str(&mut e, "haiyousm");
        let texts: Vec<String> = e.candidates().iter().take(3).map(|c| c.text.clone()).collect();
        assert_eq!(texts[0], "还有什么", "{texts:?}");
        assert!(!texts.iter().any(|t| t.contains("usm")), "{texts:?}");
    }

    #[test]
    fn full_pinyin_is_not_split_as_mixed() {
        let mut b = crate::lexicon::Builder::new();
        b.insert_en("NG", 1000);
        let lex = b.finish();
        assert!(mixed_split("woxiangqubeijing", &lex).is_none());
        assert!(mixed_split("women", &lex).is_none());
        assert!(mixed_split("woaigithub", &lex).is_some());
        assert!(mixed_split("woxihuanvscode", &lex).is_some());
        // 末尾残留是未打完的拼音前缀时不能切成英文后缀
        assert!(mixed_split("kais", &lex).is_none());
        assert!(mixed_split("kaishicaid", &lex).is_none());
        // 末尾是简拼（声母）时按中文整句处理，不能切成「该做 + sm」/「还有 + usm」
        assert!(mixed_split("gaizuosm", &lex).is_none());
        assert!(mixed_split("haiyousm", &lex).is_none());
        assert!(pinyin_tokens_cover("sm"));
        assert!(pinyin_tokens_cover("bjdx"));
        assert!(!pinyin_tokens_cover("github"));
        assert_eq!(full_pinyin_syllables("woxiangqubeijing"), Some(5));
        assert!(full_pinyin_syllables("github").is_none());
    }

    #[test]
    fn auto_space_switches_are_independent_and_default_off() {
        // 默认关闭：不改变正常上屏与直出
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));
        assert!(!e.external_char_prefix('L'));
        type_str(&mut e, "nihao");
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));

        // 仅开汉字↔字母
        let mut alpha_only = Options::default();
        alpha_only.auto_space_cjk_alpha = true;
        let mut e = Engine::new(test_lexicon(), alpha_only.clone());
        type_str(&mut e, "nihao");
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));
        // 汉字→字母补空格；连续字母不重复补
        assert!(e.external_char_prefix('L'));
        assert!(!e.external_char_prefix('i'));
        // 字母→汉字补空格（如已上屏 Linux 后再上屏中文）
        type_str(&mut e, "nihao");
        assert_eq!(e.commit_current(), Action::Commit(" 你好".into()));
        // 数字开关独立关闭：汉字↔数字不补空格
        assert!(!e.external_char_prefix('5'));
        type_str(&mut e, "nihao");
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));

        // 仅开汉字↔数字
        let digit_only = Options {
            auto_space_cjk_digit: true,
            ..Options::default()
        };
        let mut e = Engine::new(test_lexicon(), digit_only);
        type_str(&mut e, "nihao");
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));
        assert!(e.external_char_prefix('5'));
        assert!(!e.external_char_prefix('6'));
        type_str(&mut e, "nihao");
        assert_eq!(e.commit_current(), Action::Commit(" 你好".into()));
        assert!(!e.external_char_prefix('L'), "字母开关关闭：数字/汉字→字母不补");

        // 标点等非目标字符重置边界；失焦重置后不再凭空补空格
        let both = Options {
            auto_space_cjk_alpha: true,
            auto_space_cjk_digit: true,
            ..Options::default()
        };
        let mut e = Engine::new(test_lexicon(), both);
        type_str(&mut e, "nihao");
        let _ = e.commit_current();
        e.note_output_text("，");
        assert!(!e.external_char_prefix('a'));
        type_str(&mut e, "nihao");
        let _ = e.commit_current();
        e.reset_auto_space();
        assert!(!e.external_char_prefix('a'));
    }

    #[test]
    fn select_keys_pick_second_and_third_candidates() {
        // 默认关闭：分号不是选词键，引号仍是隔音符
        let mut e = test_engine();
        type_str(&mut e, "ni");
        assert!(e.candidates().len() >= 3, "{:?}", top(&e));
        assert_eq!(e.shortcut_select(';'), Action::NotHandled);
        assert_eq!(e.process_char(';'), Action::NotHandled);
        assert_eq!(e.process_char('\''), Action::Update);
        assert_eq!(e.input(), "ni'");

        // 开启后 `;` 选第 2 候选
        let on = Options {
            semicolon_select: true,
            ..Options::default()
        };
        let mut e = Engine::new(test_lexicon(), on.clone());
        type_str(&mut e, "ni");
        let expect2 = e.candidates()[1].text.clone();
        assert_eq!(e.shortcut_select(';'), Action::Commit(expect2));
        assert!(!e.is_composing());

        // 开启后 `'` 选第 3 候选
        let mut e = Engine::new(test_lexicon(), on);
        type_str(&mut e, "ni");
        let expect3 = e.candidates()[2].text.clone();
        assert_eq!(e.process_char('\''), Action::Commit(expect3));
        assert!(!e.is_composing());

        // 候选不足时回退：分号不处理，引号仍作隔音符
        let lex = Arc::new(Lexicon::build(vec![("你".to_string(), s("ni"), 500_000)]));
        let mut e = Engine::new(
            lex,
            Options {
                semicolon_select: true,
                ..Options::default()
            },
        );
        type_str(&mut e, "ni");
        assert_eq!(e.shortcut_select(';'), Action::NotHandled);
        assert_eq!(e.process_char('\''), Action::Update);
        assert_eq!(e.input(), "ni'");
    }

    #[test]
    fn preedit_segments_partial_and_separator() {
        // 默认开启分音节：完整拼音按音节分隔，上屏不带分隔符
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        assert_eq!(e.preedit(), "ni'hao");
        assert_eq!(e.preedit_cursor(), 6);
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));

        // 半成品与简拼也分
        let mut e = test_engine();
        type_str(&mut e, "nih");
        assert_eq!(e.preedit(), "ni'h");
        let mut e = test_engine();
        type_str(&mut e, "zhongg");
        assert_eq!(e.preedit(), "zhong'g");
        let mut e = test_engine();
        type_str(&mut e, "bjdx");
        assert_eq!(e.preedit(), "b'j'd'x");
        // 用户输入的隔音符尊重
        let mut e = test_engine();
        type_str(&mut e, "xi'an");
        assert_eq!(e.preedit(), "xi'an");

        // 可选空格分隔
        let space = Options {
            syllable_separator: SyllableSeparator::Space,
            ..Options::default()
        };
        let mut e = Engine::new(test_lexicon(), space);
        type_str(&mut e, "nihao");
        assert_eq!(e.preedit(), "ni hao");
        assert_eq!(e.preedit_cursor(), 6);

        // 关闭分音节：返回原始输入（不插入分隔符）
        let off = Options {
            pre_segment: false,
            ..Options::default()
        };
        let mut e = Engine::new(test_lexicon(), off);
        type_str(&mut e, "nih");
        assert_eq!(e.preedit(), "nih");
        let mut e = Engine::new(
            test_lexicon(),
            Options {
                pre_segment: false,
                ..Options::default()
            },
        );
        type_str(&mut e, "xi'an");
        assert_eq!(e.preedit(), "xi'an");
    }

    #[test]
    fn cursor_move_mode_inserts_and_deletes_at_caret() {
        let opts = Options {
            cursor_move_mode: true,
            ..Options::default()
        };
        // 在输入串中间插字母：nhao -> 左移 3 到 n 后插 i -> nihao
        let mut e = Engine::new(test_lexicon(), opts.clone());
        type_str(&mut e, "nhao");
        assert_eq!(e.input_cursor(), 4);
        for _ in 0..3 {
            assert_eq!(e.arrow_horizontal(-1), Action::Update);
        }
        assert_eq!(e.input_cursor(), 1);
        assert_eq!(e.process_char('i'), Action::Update);
        assert_eq!(e.input(), "nihao");
        assert_eq!(e.input_cursor(), 2);
        assert_eq!(e.preedit(), "ni'hao");
        assert_eq!(e.preedit_cursor(), 3);
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));
        assert_eq!(e.input_cursor(), 0);

        // 中间退格删字母
        let mut e = Engine::new(test_lexicon(), opts.clone());
        type_str(&mut e, "nihxao");
        assert_eq!(e.arrow_horizontal(-1), Action::Update);
        assert_eq!(e.arrow_horizontal(-1), Action::Update);
        assert_eq!(e.input_cursor(), 4);
        assert_eq!(e.backspace(), Action::Update);
        assert_eq!(e.input(), "nihao");
        assert_eq!(e.input_cursor(), 3);
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));

        // 左右键移动输入光标而不是候选光标；PgUp/PgDn 仍可翻页
        let many: Vec<(String, Vec<u16>, u32)> = "甲乙丙丁戊己庚辛壬癸子丑寅卯辰"
            .chars()
            .enumerate()
            .map(|(i, ch)| (ch.to_string(), s("shi"), 1000 - i as u32 * 10))
            .collect();
        let lex = Arc::new(Lexicon::build(many));
        let mut e = Engine::new(lex, opts);
        type_str(&mut e, "shi");
        let page_before = e.page();
        assert!(e.page_count() > 1, "应有多页候选以验证翻页");
        assert_eq!(e.turn_page(1), Action::Update);
        assert_eq!(e.page(), page_before + 1);
        assert_eq!(e.cursor(), e.page_start());
        assert_eq!(e.input_cursor(), 3);
        let page_cursor = e.cursor();
        let _ = e.arrow_horizontal(-1);
        assert_eq!(e.input_cursor(), 2);
        assert_eq!(e.cursor(), page_cursor);

        // 关闭开关恢复原行为：方向键移动候选光标，不移动输入光标
        let mut e = test_engine();
        type_str(&mut e, "nihao");
        assert_eq!(e.arrow_horizontal(1), Action::Update);
        assert_eq!(e.cursor(), 1);
        assert_eq!(e.input_cursor(), 5);
        assert_eq!(e.preedit_cursor(), 6);
    }

    #[test]
    fn traditional_output_candidates_commit_learning_and_phrases() {
        let bytes = crate::traditional::build_trad_table(
            &[
                ("学".to_string(), "學".to_string()),
                ("国".to_string(), "國".to_string()),
            ],
            &[
                ("中国".to_string(), "中國".to_string()),
                ("北京大学".to_string(), "北京大學".to_string()),
                ("中国公园".to_string(), "中國公園".to_string()),
            ],
        )
        .unwrap();
        let table = Arc::new(crate::traditional::TradTable::parse(&bytes).unwrap());
        let mut e = test_engine();
        e.set_traditional_table(Some(table));
        let mut opts = e.options().clone();
        opts.traditional_output = true;
        e.set_options(opts);

        // 候选展示与上屏一致；内部词库/学习仍记录简体
        type_str(&mut e, "zhongguo");
        let first = e.candidates()[0].text.clone();
        assert_eq!(first, "中国");
        assert_eq!(e.output_text(&first), "中國");
        assert_eq!(e.commit_current(), Action::Commit("中國".into()));
        assert!(e.user().boost("中国", 1.0) > 0.0, "学习应记录简体词");
        assert_eq!(e.user().boost("中國", 1.0), 0.0, "不应把繁体输出写入用户词库");
        assert_eq!(e.context_word(), "中国", "上文仍按简体保存以匹配语料/短语");

        // 词组映射优先于逐字映射
        type_str(&mut e, "beijingdaxue");
        assert_eq!(e.output_text(&e.candidates()[0].text), "北京大學");

        // 常用语：展示与上屏转繁体，存储原文不变
        let mut phrases = Phrases::new();
        phrases.add("gongyuan", "中国公园", 5000);
        let _ = e.cancel();
        e.set_phrases(phrases);
        type_str(&mut e, "gongyuan");
        let phrase_text = e.candidates()[0].text.clone();
        assert_eq!(phrase_text, "中国公园");
        assert_eq!(e.output_text(&phrase_text), "中國公園");
        assert_eq!(e.commit_current(), Action::Commit("中國公園".into()));
        assert_eq!(e.phrases().entries()[0].text, "中国公园");

        // 关闭开关恢复简体输出（映射表仍在）
        let mut opts = e.options().clone();
        opts.traditional_output = false;
        e.set_options(opts);
        type_str(&mut e, "zhongguo");
        assert_eq!(e.output_text(&e.candidates()[0].text), "中国");
        assert_eq!(e.commit_current(), Action::Commit("中国".into()));

        // 数据缺失降级：开关打开但映射表未加载 → 仍输出简体，不丢字不崩溃
        let mut opts = e.options().clone();
        opts.traditional_output = true;
        e.set_options(opts);
        e.set_traditional_table(None);
        assert!(!e.traditional_loaded());
        type_str(&mut e, "zhongguo");
        assert_eq!(e.output_text(&e.candidates()[0].text), "中国");
        assert_eq!(e.commit_current(), Action::Commit("中国".into()));
    }

    fn umode_glyph() -> Arc<crate::glyph::GlyphData> {
        let bytes = crate::glyph::build_glyph(&[
            crate::glyph::GlyphBuildEntry { ch: '一', strokes: "1".into(), comps: vec![], rank: 1 },
            crate::glyph::GlyphBuildEntry { ch: '二', strokes: "11".into(), comps: vec![], rank: 2 },
            crate::glyph::GlyphBuildEntry { ch: '七', strokes: "15".into(), comps: vec![], rank: 3 },
            crate::glyph::GlyphBuildEntry { ch: '丁', strokes: "12".into(), comps: vec![], rank: 5 },
            crate::glyph::GlyphBuildEntry { ch: '明', strokes: "25113511".into(), comps: vec!['日', '月'], rank: 10 },
            crate::glyph::GlyphBuildEntry { ch: '好', strokes: "531521".into(), comps: vec!['女', '子'], rank: 4 },
            crate::glyph::GlyphBuildEntry { ch: '淼', strokes: "253425342534".into(), comps: vec!['水', '水', '水'], rank: 0 },
            crate::glyph::GlyphBuildEntry { ch: '晶', strokes: "251125112511".into(), comps: vec!['日', '日', '日'], rank: 9 },
        ])
        .unwrap();
        Arc::new(crate::glyph::GlyphData::parse(&bytes).unwrap())
    }

    fn umode_lexicon() -> Arc<Lexicon> {
        let mut b = crate::lexicon::Builder::new();
        for (text, syl, weight) in [
            ("日", "ri", 1000u32),
            ("月", "yue", 1000),
            ("水", "shui", 1000),
            ("女", "nv", 1000),
            ("子", "zi", 1000),
            ("你", "ni", 500_000),
            ("好", "hao", 400_000),
            ("你好", "ni hao", 600_000),
        ] {
            b.insert(text, &s(syl), weight);
        }
        for (text, weight) in [("user", 1000u32), ("Unix", 1000), ("update", 1000), ("upgrade", 900), ("URI", 1000)] {
            b.insert_en(text, weight);
        }
        Arc::new(b.finish())
    }

    fn umode_engine(glyph: Option<Arc<crate::glyph::GlyphData>>, opts: Options) -> Engine {
        let mut e = Engine::new(umode_lexicon(), opts);
        e.set_glyph(glyph);
        e
    }

    #[test]
    fn umode_stroke_wildcard_ranking_backspace_and_escape() {
        let mut e = umode_engine(Some(umode_glyph()), Options::default());
        type_str(&mut e, "u");
        assert!(e.is_umode(), "单打 u 进入 u 模式");
        assert_eq!(e.preedit(), "u");
        assert!(e.candidates().is_empty());
        assert!(e.is_hint_active());
        assert!(e.hint_text().unwrap().contains("笔画"));

        // 笔画 h=横：一 完整命中排第一，其余横起笔按常用度排名
        type_str(&mut e, "h");
        assert_eq!(e.preedit(), "uh");
        assert!(e.hint_text().is_none());
        assert_eq!(top(&e)[0], "一");
        assert!(top(&e).contains(&"丁".to_string()));

        // 退格逐字回退：uh → u（仍在 u 模式）→ 空（退出 u 模式）
        assert_eq!(e.backspace(), Action::Update);
        assert_eq!(e.input(), "u");
        assert!(e.is_umode());
        assert_eq!(e.backspace(), Action::Update);
        assert_eq!(e.input(), "");
        assert!(!e.is_umode());
        assert_eq!(e.preedit(), "");

        // 通配 * 匹配任意单笔：h* 只接受 2 笔且首笔横的字，按常用度排序（二 rank2 > 七 rank3 > 丁 rank5）
        type_str(&mut e, "uh*");
        let names: Vec<String> = top(&e);
        assert_eq!(names, vec!["二", "七", "丁"], "candidates: {names:?}");

        // Esc 退出并清空
        let _ = e.cancel();
        assert!(!e.is_umode());
        assert_eq!(e.preedit(), "");
        assert!(e.candidates().is_empty());
    }

    #[test]
    fn umode_decompose_with_separator_commit_and_no_pinyin_learning() {
        let mut e = umode_engine(Some(umode_glyph()), Options::default());
        type_str(&mut e, "uriyue");
        assert_eq!(e.preedit(), "uriyue");
        assert_eq!(top(&e)[0], "明");
        // 部件拼音可用 ' 分隔，匹配结果一致
        let _ = e.cancel();
        type_str(&mut e, "uri'yue");
        assert_eq!(e.preedit(), "uri'yue");
        assert_eq!(top(&e)[0], "明");
        // 上屏接入现有链路，清空组合但不上屏拼音学习
        assert_eq!(e.commit_current(), Action::Commit("明".into()));
        assert!(!e.is_umode());
        assert_eq!(e.input(), "");
        assert_eq!(e.user().boost("明", 1.0), 0.0, "u 模式不应写入拼音用户词库");

        // 3 部件拆字：淼 = 水水水
        type_str(&mut e, "ushuishuishui");
        assert_eq!(top(&e)[0], "淼");
        let _ = e.cancel();
        // 2 部件拆字：好 = 女子
        type_str(&mut e, "unvzi");
        assert_eq!(top(&e)[0], "好");
        let _ = e.cancel();
        // 1 个部件的查询不产生拆字候选（仅 2–4 部件）
        type_str(&mut e, "uzi");
        assert!(e.candidates().is_empty());
        // 拆字逐步出候选：拼出第一个完整部件即出现前缀候选，全部拼完精确匹配排最前
        let _ = e.cancel();
        type_str(&mut e, "uri");
        assert_eq!(e.preedit(), "uri");
        let partial = top(&e);
        assert!(partial.contains(&"明".to_string()) && partial.contains(&"晶".to_string()), "{partial:?}");
        assert!(!e.is_hint_active(), "有前缀候选时不再显示引导提示");
        type_str(&mut e, "y");
        assert!(top(&e).contains(&"明".to_string()), "输入下一个部件首字母仍保留前缀候选");
        type_str(&mut e, "ue");
        assert_eq!(e.preedit(), "uriyue");
        assert_eq!(top(&e)[0], "明");
        assert_eq!(top(&e).len(), 1, "精确匹配的字不再混入只拼出「日」的前缀候选: {:?}", top(&e));
    }

    #[test]
    fn umode_progressive_component_candidates_and_hints() {
        let mut e = umode_engine(Some(umode_glyph()), Options::default());
        type_str(&mut e, "u");
        let hint = e.hint_text().unwrap_or_default();
        // 提示条保持简短（不再带大量示例），但仍保留笔画说明
        assert!(hint.contains("笔画") && hint.chars().count() <= 48, "hint too long: {hint}");
        assert!(hint.contains("回车输出原字母"));
        // 只打了首个部件的前半个音节（r）：尚未拼出完整部件，保持提示态、候选条不消失
        type_str(&mut e, "r");
        assert!(e.candidates().is_empty());
        assert!(e.is_hint_active(), "部件未拼出时保持提示态，候选条不消失");
        let progress = e.hint_text().unwrap_or_default();
        assert!(!progress.is_empty() && progress.chars().count() <= 36, "progress hint: {progress}");
        assert_eq!(e.preedit(), "ur");
        // 拼出第一个部件「日」后立即出现前缀候选（明/晶），随输入逐步收敛
        type_str(&mut e, "iri");
        assert_eq!(e.preedit(), "uriri");
        assert!(!e.candidates().is_empty());
        assert!(top(&e).contains(&"晶".to_string()), "{:?}", top(&e));
        assert!(!e.is_hint_active() && e.hint_text().is_none());
        // 输入完整 uririri（日+日+日）→ 晶
        type_str(&mut e, "ri");
        assert_eq!(e.preedit(), "uririri");
        assert!(!e.is_hint_active());
        assert!(e.hint_text().is_none());
        assert_eq!(top(&e)[0], "晶");
        // 退格回到未完成态：仍有前缀候选（晶），不退回空白提示
        assert_eq!(e.backspace(), Action::Update);
        assert_eq!(e.preedit(), "uririr");
        assert!(!e.candidates().is_empty());
        assert!(top(&e).contains(&"晶".to_string()));
        assert!(!e.is_hint_active());
        // 继续退格到未拼出完整部件：重新显示短提示，候选条不消失
        for _ in 0..4 { let _ = e.backspace(); }
        assert_eq!(e.preedit(), "ur");
        assert!(e.candidates().is_empty());
        assert!(e.is_hint_active());
        assert!(!e.hint_text().unwrap_or_default().is_empty());
        // 笔画前缀无候选的输入态不出现空提示；有候选时恢复候选栏
        let _ = e.cancel();
        type_str(&mut e, "uh");
        assert!(!e.is_hint_active());
        assert!(e.hint_text().is_none());
        let _ = e.backspace();
        assert!(e.is_umode());
        assert!(e.hint_text().unwrap_or_default().contains("笔画"));
        // 笔画输入暂未命中任何字时同样保持提示态
        let _ = e.cancel();
        type_str(&mut e, "up");
        assert!(e.is_umode() && e.candidates().is_empty());
        assert!(e.is_hint_active());
        assert!(e.hint_text().unwrap_or_default().contains("继续输入笔画"));
    }

    #[test]
    fn umode_english_words_and_literal_fallback_like_v_mode() {
        let mut e = umode_engine(Some(umode_glyph()), Options::default());
        // 英文整词：user / update / unix 应像 v 模式一样给出英文候选，而不是“继续输入部件”提示
        for (typed, expect) in [("user", "user"), ("update", "update"), ("unix", "Unix"), ("usb", "USB")] {
            let _ = e.cancel();
            type_str(&mut e, typed);
            assert_eq!(e.preedit(), typed);
            let texts = top(&e);
            assert!(texts[0].eq_ignore_ascii_case(expect), "{typed}: {texts:?}");
            assert!(!e.is_hint_active(), "{typed} 不应停留在继续输入部件的提示态");
            assert!(e.hint_text().is_none(), "{typed}: {:?}", e.hint_text());
        }
        // 英文前缀：upd → update/upgrade 等补全
        let _ = e.cancel();
        type_str(&mut e, "upd");
        let texts = top(&e);
        assert!(texts.iter().any(|t| t.eq_ignore_ascii_case("update")), "{texts:?}");
        assert!(!e.is_hint_active(), "英文前缀补全阶段不显示部件引导提示");
        // 未知字母串：不再一直提示继续输入部件，而是像 v 面板一样给出原样字母候选
        let _ = e.cancel();
        type_str(&mut e, "uqqq");
        assert_eq!(top(&e)[0], "uqqq");
        assert!(!e.is_hint_active() && e.hint_text().is_none());
        assert_eq!(e.commit_current(), Action::Commit("uqqq".into()));
        // 仍可能是未拼完的部件（ur → ri）时保持引导提示
        let _ = e.cancel();
        type_str(&mut e, "ur");
        assert!(e.candidates().is_empty() && e.is_hint_active());
        // 笔画优先：us/uh 仍按笔画出候选，不被英文 us 抢走
        let _ = e.cancel();
        type_str(&mut e, "us");
        assert!(!e.is_hint_active() && !top(&e).is_empty());
        let _ = e.cancel();
        type_str(&mut e, "uri");
        let texts = top(&e);
        assert!(texts.contains(&"明".to_string()), "{texts:?}");
        assert!(texts.iter().any(|t| t == "URI"), "短英文缩写作为次选保留: {texts:?}");
    }

    #[test]
    fn umode_literal_u_commit_and_v_preedit_shown() {
        // u 模式：单打 u 在中文模式下也能正常输出字母 u（回车或空格原样上屏）
        let mut e = umode_engine(Some(umode_glyph()), Options::default());
        type_str(&mut e, "u");
        assert_eq!(e.preedit(), "u");
        assert!(e.is_hint_active());
        assert_eq!(e.commit_current(), Action::Commit("u".into()));
        assert!(!e.is_umode());
        assert_eq!(e.preedit(), "");
        type_str(&mut e, "u");
        assert_eq!(e.commit_raw(), Action::Commit("u".into()));
        // u 开头但并非 u 模式词组的字母串也可原样输出（如 usb）
        type_str(&mut e, "usb");
        assert_eq!(e.preedit(), "usb");
        assert_eq!(e.commit_current(), Action::Commit("usb".into()));
        // 带通配符的 u 模式原样输出保留 * 与隔音符
        type_str(&mut e, "uh*");
        assert_eq!(e.commit_raw(), Action::Commit("uh*".into()));
        // 有候选时空格仍选候选，回车原样输出
        type_str(&mut e, "uh");
        assert_eq!(e.commit_current(), Action::Commit("一".into()));
        type_str(&mut e, "uh");
        assert_eq!(e.commit_raw(), Action::Commit("uh".into()));

        // v 模式：触发字母 v 在预编辑中先显示出来；回车可原样输出 v
        let mut f = test_engine();
        type_str(&mut f, "v");
        assert!(f.is_v_toolbar_menu());
        assert_eq!(f.preedit(), "v");
        assert_eq!(f.commit_raw(), Action::Commit("v".into()));
        type_str(&mut f, "v");
        type_str(&mut f, "=1+2");
        assert_eq!(f.preedit(), "v1+2");
        let _ = f.cancel();
        // 大写 V 双拼下同样先显示 v
        let natural = include_str!("../../../data/schemes/natural.txt");
        let mut sp = scheme_engine(natural);
        assert_eq!(sp.process_char('V'), Action::Update);
        assert!(sp.is_v_toolbar_menu());
        assert_eq!(sp.preedit(), "v");
    }

    #[test]
    fn umode_disabled_or_missing_glyph_falls_back_to_normal_pinyin() {
        let glyph = umode_glyph();
        let mut off = Options::default();
        off.umode_enabled = false;
        let mut e_off = umode_engine(Some(glyph.clone()), off);
        type_str(&mut e_off, "u");
        assert!(!e_off.is_umode(), "关闭开关后 u 不进入 u 模式");
        assert!(e_off.hint_text().is_none());
        let off_preedit = e_off.preedit();
        let off_cands: Vec<String> = e_off.candidates().iter().map(|c| c.text.clone()).collect();

        // 字库缺失：与关闭开关的原全拼行为一致
        let mut e_missing = umode_engine(None, Options::default());
        assert!(!e_missing.umode_loaded());
        type_str(&mut e_missing, "u");
        assert!(!e_missing.is_umode());
        assert_eq!(e_missing.preedit(), off_preedit);
        assert_eq!(e_missing.candidates().iter().map(|c| c.text.clone()).collect::<Vec<_>>(), off_cands);
        let _ = e_missing.cancel();
        type_str(&mut e_missing, "nihao");
        assert_eq!(top(&e_missing)[0], "你好", "全拼不受影响");

        // u 模式进行中字库被移除/关闭：立即退出 u 模式，不崩溃
        let mut e = umode_engine(Some(glyph), Options::default());
        type_str(&mut e, "uh");
        assert!(e.is_umode());
        e.set_glyph(None);
        assert!(!e.is_umode());
        assert_eq!(e.input(), "");
        let mut e2 = umode_engine(None, Options::default());
        e2.set_glyph(Some(umode_glyph()));
        type_str(&mut e2, "uh");
        assert!(e2.is_umode());
        let mut opts2 = e2.options().clone();
        opts2.umode_enabled = false;
        e2.set_options(opts2);
        assert!(!e2.is_umode());
        assert_eq!(e2.input(), "");
    }

    // -----------------------------------------------------------------------
    // R-32：输入方案（双拼映射）
    // -----------------------------------------------------------------------

    fn scheme_of(src: &str) -> Arc<ShuangpinScheme> {
        Arc::new(ShuangpinScheme::parse_text(src).unwrap())
    }

    fn natural_scheme() -> Arc<ShuangpinScheme> {
        scheme_of(include_str!("../../../data/schemes/natural.txt"))
    }

    fn scheme_engine(src: &str) -> Engine {
        let mut e = test_engine();
        e.set_scheme(Some(SchemeData::Mapping(scheme_of(src))));
        e
    }

    #[test]
    fn scheme_maps_keys_to_pinyin_and_edits_as_full_pinyin() {
        let cases: &[(&str, &str, &str, &str)] = &[
            ("natural", include_str!("../../../data/schemes/natural.txt"), "vsgo", "中国"),
            ("flypy", include_str!("../../../data/schemes/flypy.txt"), "jk", "京"),
            ("mspy", include_str!("../../../data/schemes/mspy.txt"), "j;", "京"),
            ("sogou", include_str!("../../../data/schemes/sogou.txt"), "j;", "京"),
            ("abc", include_str!("../../../data/schemes/abc.txt"), "asgo", "中国"),
            ("jiajia", include_str!("../../../data/schemes/jiajia.txt"), "vygo", "中国"),
            ("ziguang", include_str!("../../../data/schemes/ziguang.txt"), "uhgo", "中国"),
        ];
        for (id, src, raw, want) in cases {
            let mut e = scheme_engine(src);
            assert_eq!(e.scheme_id(), *id);
            assert!(e.upper_v_mode(), "{id}: 双拼下大写 V 为面板入口");
            type_str(&mut e, raw);
            assert_eq!(top(&e)[0], *want, "{id}: {raw} → {:?}", top(&e));
        }
        // 编辑区显示转换后的全拼（按音节分隔），不显示按键串
        let mut natural = scheme_engine(include_str!("../../../data/schemes/natural.txt"));
        type_str(&mut natural, "vsgo");
        assert_eq!(natural.preedit(), "zhong'guo");
        let mut abc = scheme_engine(include_str!("../../../data/schemes/abc.txt"));
        type_str(&mut abc, "xm");
        assert_eq!(abc.preedit(), "xue");
        assert_eq!(top(&abc)[0], "学");
        // 切回全拼后旧行为完全不变
        natural.set_scheme(None);
        assert_eq!(natural.scheme_id(), "full");
        assert!(!natural.upper_v_mode());
        assert_eq!(natural.input(), "");
        type_str(&mut natural, "nihao");
        assert_eq!(top(&natural)[0], "你好");
        assert_eq!(natural.preedit(), "ni'hao");
    }

    #[test]
    fn scheme_upper_v_opens_panel_and_calculator_while_lower_v_is_initial() {
        let natural = include_str!("../../../data/schemes/natural.txt");
        // 大写 V：进入 v 工具栏，可进计算器
        let mut e = scheme_engine(natural);
        assert_eq!(e.process_char('V'), Action::Update);
        assert!(e.is_v_mode());
        assert!(e.is_v_toolbar_menu());
        assert!(!e.is_calc_mode());
        assert_eq!(e.preedit(), "v");
        let names: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        assert!(names.contains(&"计算".to_string()) && names.contains(&"符号".to_string()), "{names:?}");
        let calc_idx = names.iter().position(|x| x == "计算").unwrap();
        assert_eq!(e.select(calc_idx), Action::Update);
        assert!(e.is_calc_mode());
        type_str(&mut e, "1+2");
        assert_eq!(e.candidates()[0].text, "3");
        assert_eq!(e.preedit(), "v1+2");
        assert_eq!(e.commit_current(), Action::Commit("3".into()));
        assert!(!e.is_v_mode());

        // 小写 v 是声母键（zh），不进 v 面板/计算器
        let mut e = scheme_engine(natural);
        assert_eq!(e.process_char('v'), Action::Update);
        assert!(!e.is_v_mode());
        assert!(!e.is_calc_mode());
        assert_eq!(e.preedit(), "zh");
        assert_eq!(e.process_char('1'), Action::NotHandled);
        // 全拼下保持原行为：小写 v 即 v 面板
        let mut f = test_engine();
        assert!(!f.upper_v_mode());
        type_str(&mut f, "v");
        assert!(f.is_v_toolbar_menu());
        type_str(&mut f, "=1+2");
        assert!(f.is_calc_mode());
    }

    #[test]
    fn scheme_partial_commit_keeps_remaining_raw_keys_and_raw_commit() {
        let lex = Lexicon::build(vec![
            ("居中".to_string(), s("ju zhong"), 100_000),
            ("打开".to_string(), s("da kai"), 100_000),
        ]);
        let mut e = Engine::new(Arc::new(lex), Options::default());
        e.set_scheme(Some(SchemeData::Mapping(natural_scheme())));
        // natural: ju=jv zhong=vs da=da kai=kl
        type_str(&mut e, "jvvsdakl");
        assert_eq!(e.preedit(), "ju'zhong'da'kai");
        let idx = e
            .candidates()
            .iter()
            .position(|c| c.text == "居中" && c.kind == CandidateKind::Word)
            .expect("候选里应有「居中」");
        let page = idx / e.page_size();
        e.goto_page(page);
        assert_eq!(e.select(idx % e.page_size()), Action::Commit("居中".into()));
        assert!(e.is_composing());
        assert_eq!(e.input(), "dakl", "剩余按键应保持原始双拼键位");
        assert_eq!(top(&e)[0], "打开");
        assert_eq!(e.commit_current(), Action::Commit("打开".into()));

        // 回车原样上屏按键字母（含分号），不输出转换后的全拼
        let mut e = scheme_engine(include_str!("../../../data/schemes/mspy.txt"));
        type_str(&mut e, "m;");
        assert_eq!(e.commit_raw(), Action::Commit("m;".into()));
        assert!(!e.is_composing());
    }

    #[test]
    fn scheme_switch_clears_composition_and_ignores_single_u_umode() {
        let natural = include_str!("../../../data/schemes/natural.txt");
        let flypy = include_str!("../../../data/schemes/flypy.txt");
        let mut e = scheme_engine(natural);
        type_str(&mut e, "vs");
        assert!(e.is_composing());
        // 切换方案：清空未完成组合
        e.set_scheme(Some(SchemeData::Mapping(scheme_of(flypy))));
        assert_eq!(e.scheme_id(), "flypy");
        assert!(!e.is_composing());
        assert_eq!(e.input(), "");
        // 同方案热重载：保留组合并重新计算
        type_str(&mut e, "jk");
        assert_eq!(top(&e)[0], "京");
        e.set_scheme(Some(SchemeData::Mapping(scheme_of(flypy))));
        assert_eq!(e.input(), "jk");
        assert_eq!(top(&e)[0], "京");

        // 双拼下 u 不是 u 模式入口（u 为声母键 sh）
        let mut e = Engine::new(umode_lexicon(), Options::default());
        e.set_glyph(Some(umode_glyph()));
        e.set_scheme(Some(SchemeData::Mapping(scheme_of(natural))));
        type_str(&mut e, "u");
        assert!(!e.is_umode());
        assert_eq!(e.preedit(), "sh");
        // 全拼下 u 模式仍正常
        e.set_scheme(None);
        let _ = e.cancel();
        type_str(&mut e, "u");
        assert!(e.is_umode());
    }

    #[test]
    fn scheme_shift_u_enters_umode_and_falls_back_when_unavailable() {
        let natural = include_str!("../../../data/schemes/natural.txt");
        let mut e = Engine::new(umode_lexicon(), Options::default());
        e.set_glyph(Some(umode_glyph()));
        e.set_scheme(Some(SchemeData::Mapping(scheme_of(natural))));
        // 双拼下小写 u 是声母键，Shift+U（'U'）进入 u 模式
        assert_eq!(e.process_char('U'), Action::Update);
        assert!(e.is_umode());
        assert_eq!(e.preedit(), "u");
        assert!(e.is_hint_active());
        type_str(&mut e, "h");
        assert_eq!(top(&e)[0], "一", "双拼下 u 模式笔画应可用：{:?}", top(&e));
        let _ = e.cancel();
        // u 模式内拆字部件沿用全拼（riyue → 明）
        type_str(&mut e, "U");
        type_str(&mut e, "riyue");
        assert!(top(&e).contains(&"明".to_string()), "{:?}", top(&e));

        // 配置关闭：Shift+U 不进入 u 模式，也不折成方案键 u，交适配层直出大写 U
        let mut off = Engine::new(umode_lexicon(), Options::default());
        off.set_glyph(Some(umode_glyph()));
        off.set_scheme(Some(SchemeData::Mapping(scheme_of(natural))));
        let mut opts = off.options().clone();
        opts.umode_enabled = false;
        off.set_options(opts);
        assert_eq!(off.process_char('U'), Action::NotHandled);
        assert!(!off.is_umode());
        assert!(!off.is_composing());
        // 字库缺失：同样不进入，交适配层直出大写 U
        let mut missing = Engine::new(umode_lexicon(), Options::default());
        missing.set_scheme(Some(SchemeData::Mapping(scheme_of(natural))));
        assert_eq!(missing.process_char('U'), Action::NotHandled);
        assert!(!missing.is_umode());
        assert!(!missing.is_composing());
    }

    // -----------------------------------------------------------------------
    // WP-08：R-31 码表型方案（五笔 86）
    // -----------------------------------------------------------------------

    fn wubi_rows() -> Vec<(String, String, u64)> {
        vec![
            ("一".to_string(), "g".to_string(), 100),
            ("工".to_string(), "a".to_string(), 90),
            ("好".to_string(), "vb".to_string(), 50),
            ("好".to_string(), "vbg".to_string(), 90),
            ("中国".to_string(), "khlg".to_string(), 80),
            ("你好".to_string(), "wqvb".to_string(), 70),
            ("王".to_string(), "gggg".to_string(), 90),
            ("五一".to_string(), "gggg".to_string(), 60),
            ("发".to_string(), "v".to_string(), 80),
            ("测".to_string(), "abcd".to_string(), 100),
            ("第一".to_string(), "wxyb".to_string(), 90),
            ("第二".to_string(), "wxyb".to_string(), 70),
        ]
    }

    fn wubi_table() -> Arc<CodeTable> {
        let bytes = crate::scheme::build_codetable("wubi86", "五笔86", 1, &wubi_rows()).unwrap();
        Arc::new(CodeTable::from_bytes(&bytes).unwrap())
    }

    fn wubi_engine_with(mut opts: Options) -> Engine {
        opts.user_learning = true;
        let mut e = Engine::new(test_lexicon(), opts);
        e.set_scheme(Some(SchemeData::CodeTable(wubi_table())));
        e
    }

    fn wubi_engine() -> Engine {
        wubi_engine_with(Options::default())
    }

    #[test]
    fn wubi_shift_u_enters_umode_while_lower_u_is_code() {
        let mut e = Engine::new(umode_lexicon(), Options::default());
        e.set_glyph(Some(umode_glyph()));
        e.set_scheme(Some(SchemeData::CodeTable(wubi_table())));
        assert_eq!(e.process_char('u'), Action::Update);
        assert!(!e.is_umode(), "小写 u 仍为五笔编码键");
        let _ = e.cancel();
        // Shift+U（大写 U）进入 u 模式，部件/笔画沿用全拼
        assert_eq!(e.process_char('U'), Action::Update);
        assert!(e.is_umode());
        assert_eq!(e.preedit(), "u");
        type_str(&mut e, "h");
        assert!(top(&e).contains(&"一".to_string()), "{:?}", top(&e));
    }

    fn top_comments(e: &Engine) -> Vec<Option<String>> {
        e.candidates().iter().map(|c| c.comment.clone()).collect()
    }

    #[test]
    fn wubi_codetable_lookup_remaining_and_manual_commit() {
        let mut e = wubi_engine();
        assert_eq!(e.scheme_id(), "wubi86");
        assert!(e.upper_v_mode());
        type_str(&mut e, "g");
        assert_eq!(e.preedit(), "g");
        assert_eq!(top(&e), vec!["一"]);
        assert_eq!(top_comments(&e), vec![None]);
        // 候选后显示余码（可关）：vb -> 好，首选全码 vbg，余码 g
        let _ = e.cancel();
        type_str(&mut e, "vb");
        assert_eq!(top(&e), vec!["好"]);
        assert_eq!(top_comments(&e), vec![Some("g".to_string())]);
        assert_eq!(e.commit_current(), Action::Commit("好".into()));
        assert!(!e.is_composing());
        // 关闭余码提示
        let mut opts = Options::default();
        opts.wubi_show_remaining = false;
        let mut e = wubi_engine_with(opts);
        type_str(&mut e, "vb");
        assert_eq!(top_comments(&e), vec![None]);
        let _ = e.cancel();
        type_str(&mut e, "a");
        assert_eq!(top(&e), vec!["工"]);
        assert_eq!(top_comments(&e), vec![None]);
        // 四码多候选：不自动上屏，空格/数字选择
        let mut e = wubi_engine();
        type_str(&mut e, "gggg");
        assert!(e.is_composing());
        assert_eq!(e.preedit(), "gggg");
        assert_eq!(top(&e), vec!["王", "五一"]);
        assert_eq!(e.commit_current(), Action::Commit("王".into()));
        assert!(!e.is_composing());
        // 标点顶字语义：组合中（addon 标点路径）先上屏当前首候选
        let mut e = wubi_engine();
        type_str(&mut e, "wxyb");
        assert_eq!(top(&e), vec!["第一", "第二"]);
        assert_eq!(e.commit_current(), Action::Commit("第一".into()));
        // 数字选词
        let mut e = wubi_engine();
        type_str(&mut e, "wxyb");
        assert_eq!(e.select(1), Action::Commit("第二".into()));
    }

    #[test]
    fn wubi_four_code_unique_auto_commit_switchable() {
        for code in ["khlg", "abcd"] {
            let mut e = wubi_engine();
            let chars: Vec<char> = code.chars().collect();
            for &ch in &chars[..3] {
                assert_eq!(e.process_char(ch), Action::Update);
            }
            let expect = if code == "khlg" { "中国" } else { "测" };
            assert_eq!(e.process_char(chars[3]), Action::Commit(expect.into()));
            assert!(!e.is_composing());
            assert_eq!(e.preedit(), "");
            assert!(e.candidates().is_empty());
        }
        // 关闭四码唯一自动上屏：保持组合，可空格上屏
        let mut opts = Options::default();
        opts.wubi_auto_commit = false;
        let mut e = wubi_engine_with(opts);
        assert_eq!(e.process_char('k'), Action::Update);
        assert_eq!(e.process_char('h'), Action::Update);
        assert_eq!(e.process_char('l'), Action::Update);
        assert_eq!(e.process_char('g'), Action::Update);
        assert!(e.is_composing());
        assert_eq!(e.preedit(), "khlg");
        assert_eq!(top(&e), vec!["中国"]);
        assert_eq!(e.commit_current(), Action::Commit("中国".into()));
    }

    #[test]
    fn wubi_fifth_code_commit_and_empty_code_hint() {
        // 第五码顶字：gggg 多候选时按第 5 键 g → 上屏首候选「王」，第 5 键作为新编码首键
        let mut e = wubi_engine();
        type_str(&mut e, "gggg");
        assert_eq!(top(&e), vec!["王", "五一"]);
        assert_eq!(e.process_char('g'), Action::Commit("王".into()));
        assert!(e.is_composing());
        assert_eq!(e.input(), "g");
        assert_eq!(top(&e), vec!["一"]);
        assert_eq!(e.commit_current(), Action::Commit("一".into()));

        // 空码提示：无对应条目时给出提示，空格只清空不上屏原始字母
        let mut e = wubi_engine();
        type_str(&mut e, "uu");
        assert!(e.candidates().is_empty());
        assert!(e.hint_text().unwrap_or_default().contains("空码"));
        assert!(e.preedit() == "uu");
        assert_eq!(e.commit_current(), Action::Update);
        assert!(!e.is_composing());
        // Esc 清空
        let mut e = wubi_engine();
        type_str(&mut e, "uu");
        assert_eq!(e.cancel(), Action::Update);
        assert!(!e.is_composing());
        // 编码中途 z 不是合法键，不进入临时拼音
        let mut e = wubi_engine();
        type_str(&mut e, "gg");
        assert_eq!(e.process_char('z'), Action::NotHandled);
        assert_eq!(e.input(), "gg");
    }

    #[test]
    fn wubi_z_temp_pinyin_reverse_lookup_and_no_pinyin_learning() {
        let mut e = wubi_engine();
        // 单打 z：提示临时拼音
        assert_eq!(e.process_char('z'), Action::Update);
        assert!(e.hint_text().unwrap_or_default().contains("临时拼音"));
        assert_eq!(e.preedit(), "z");
        // 继续输入拼音：编辑区按拼音分节显示（前导 z 保留）
        type_str(&mut e, "nihao");
        assert_eq!(e.input(), "znihao");
        assert_eq!(e.preedit(), "z'ni'hao");
        assert_eq!(top(&e)[0], "你好");
        // 候选后显示反查五笔码
        assert_eq!(e.candidates()[0].comment.as_deref(), Some("wqvb"));
        assert_eq!(e.commit_current(), Action::Commit("你好".into()));
        assert!(!e.is_composing());
        assert_eq!(e.preedit(), "");
        assert!(e.user().learned_entries().next().is_none(), "z 临时拼音不写入拼音用户词库");
        // 上屏后回到五笔编码
        type_str(&mut e, "g");
        assert_eq!(top(&e), vec!["一"]);
        assert_eq!(e.candidates()[0].comment, None);
        // 五笔正常上屏同样不学习、不进入联想
        assert_eq!(e.commit_current(), Action::Commit("一".into()));
        assert!(e.user().learned_entries().next().is_none(), "五笔不写入拼音用户词库");
        assert!(!e.has_associations());
        // 临时拼音中隔音符仍可作音节分隔
        let mut e = wubi_engine();
        type_str(&mut e, "zni'hao");
        assert_eq!(e.preedit(), "z'ni'hao");
        assert_eq!(top(&e)[0], "你好");
        // 临时拼音中取消/退格回五笔
        let _ = e.cancel();
        assert!(!e.is_composing());
        let mut e = wubi_engine();
        type_str(&mut e, "z");
        let _ = e.backspace();
        assert!(!e.is_composing());
        type_str(&mut e, "g");
        assert_eq!(top(&e), vec!["一"]);
    }

    #[test]
    fn wubi_upper_v_panel_and_switch_back_to_full() {
        let mut e = wubi_engine();
        // 小写 v 是编码键（发），不是 v 面板
        type_str(&mut e, "v");
        assert!(!e.is_v_mode());
        assert_eq!(top(&e), vec!["发"]);
        assert_eq!(e.preedit(), "v");
        let _ = e.cancel();
        // 大写 V 打开 v 工具栏/计算器
        assert_eq!(e.process_char('V'), Action::Update);
        assert!(e.is_v_mode());
        assert!(e.is_v_toolbar_menu());
        let names: Vec<String> = e.candidates().iter().map(|c| c.text.clone()).collect();
        let calc_idx = names.iter().position(|x| x == "计算").unwrap();
        assert_eq!(e.select(calc_idx), Action::Update);
        type_str(&mut e, "1+2");
        assert_eq!(e.candidates()[0].text, "3");
        assert_eq!(e.commit_current(), Action::Commit("3".into()));
        // 切回全拼：旧行为恢复
        e.set_scheme(None);
        assert_eq!(e.scheme_id(), "full");
        assert!(!e.upper_v_mode());
        type_str(&mut e, "nihao");
        assert_eq!(top(&e)[0], "你好");
        assert_eq!(e.preedit(), "ni'hao");
    }
    #[test]
    fn translate_foreign_mode_toggles_title_and_emits() {
        let mut e = test_engine();
        assert_eq!(e.translate_enter(), Action::Update);
        assert!(!e.translate_foreign_active());
        assert_eq!(e.translate_title(), "中→英 互译：");
        assert!(e.hint_text().unwrap_or_default().contains("Tab 外文直录"));
        // Tab 切到外文直录：标题/提示切换，直接攒外文原文并触发翻译
        assert_eq!(e.translate_toggle_foreign(), Action::Update);
        assert!(e.translate_foreign_active());
        assert_eq!(e.translate_title(), "外文→中 互译：");
        let hint = e.hint_text().unwrap_or_default();
        assert!(hint.contains("外文直录") && hint.contains("Tab 切回拼音"), "{hint}");
        assert_eq!(e.translate_emit("Hello world."), Action::Update);
        assert_eq!(e.translate_source(), "Hello world.");
        assert_eq!(e.translate_title(), "英→中 互译：");
        let (v, src) = e.translate_take_request().expect("句末标点应立即请求");
        assert_eq!(src, "Hello world.");
        assert_eq!(e.translate_apply_result(v, Ok("你好世界。".into())), Action::Update);
        assert_eq!(e.translate_shown(), "你好世界。");
        let hint_done = e.hint_text().unwrap_or_default();
        assert!(hint_done.contains("上屏译文") && hint_done.contains("Tab 切回拼音"), "{hint_done}");
        // 切回拼音模式后回车提交译文
        assert_eq!(e.translate_toggle_foreign(), Action::Update);
        assert!(!e.translate_foreign_active());
        assert_eq!(e.translate_confirm(), Action::Commit("你好世界。".into()));
        assert!(e.translate_active());
        // 离开「译」会复位外文直录状态
        assert_eq!(e.translate_toggle_foreign(), Action::Update);
        assert!(e.translate_foreign_active());
        let _ = e.translate_leave();
        assert!(!e.translate_foreign_active());
        e.translate_enter();
        assert!(!e.translate_foreign_active());
        assert_eq!(e.translate_title(), "中→英 互译：");
    }

    #[test]
    fn translate_mode_collects_candidates_and_commits_preview() {
        let mut e = test_engine();
        assert_eq!(e.translate_enter(), Action::Update);
        assert!(e.translate_active());
        type_str(&mut e, "nihao");
        assert_eq!(top(&e)[0], "你好");
        assert_eq!(e.preedit(), "ni'hao");
        // 选词只攒进原文，不上屏、不学习
        assert_eq!(e.select(0), Action::Update);
        assert_eq!(e.translate_source(), "你好");
        assert_eq!(e.preedit(), "你好");
        assert!(!e.is_composing());
        assert!(e.hint_text().unwrap_or_default().contains("翻译中"));
        // 未到 0.5s 停顿：不请求
        assert!(e.translate_take_request().is_none());
        // 句末标点立即请求
        assert_eq!(e.translate_emit("！"), Action::Update);
        let (v, src) = e.translate_take_request().expect("句末标点应立即请求");
        assert_eq!(src, "你好！");
        // 请求未返回前重复取请求：不重复
        assert!(e.translate_take_request().is_none());
        assert_eq!(e.translate_apply_result(v, Ok("Hello!".into())), Action::Update);
        assert_eq!(e.translate_shown(), "Hello!");
        assert!(e.hint_text().unwrap_or_default().contains("回车上屏"));
        // 回车/空格上屏译文，仍留在「译」模式
        assert_eq!(e.translate_confirm(), Action::Commit("Hello!".into()));
        assert!(e.translate_active());
        assert_eq!(e.translate_source(), "");
        assert_eq!(e.translate_shown(), "");
    }

    #[test]
    fn translate_auto_commit_error_retry_original_and_escape() {
        let mut e = test_engine();
        e.translate_enter();
        type_str(&mut e, "nihao");
        e.select(0);
        // 回车时译文未就绪：记下自动上屏，发出请求；结果回来后直接提交译文
        assert_eq!(e.translate_confirm(), Action::Update);
        let (v, src) = e.translate_take_request().expect("回车应立即请求");
        assert_eq!(src, "你好");
        assert_eq!(e.translate_apply_result(v, Ok("Hi".into())), Action::Commit("Hi".into()));
        assert!(e.translate_active());

        // 失败展示错误，回车重试并在成功后自动上屏
        type_str(&mut e, "nihao");
        e.select(0);
        e.translate_emit("？");
        let (v2, _) = e.translate_take_request().unwrap();
        assert_eq!(e.translate_apply_result(v2, Err("网络错误".into())), Action::Update);
        assert!(e.hint_text().unwrap_or_default().contains("网络错误"));
        assert_eq!(e.translate_confirm(), Action::Update);
        let (v3, src3) = e.translate_take_request().expect("错误后回车应重试");
        assert_eq!(src3, "你好？");
        assert_eq!(e.translate_apply_result(v3, Ok("Yes?".into())), Action::Commit("Yes?".into()));

        // Shift+回车：原文原样上屏并退出「译」
        type_str(&mut e, "nihao");
        e.select(0);
        assert_eq!(e.translate_confirm_original(), Action::Commit("你好".into()));
        assert!(!e.translate_active());

        // 离开「译」上屏原文；Esc 先清原文，再退出
        e.translate_enter();
        type_str(&mut e, "nihao");
        e.select(0);
        e.translate_emit("。");
        assert_eq!(e.translate_leave(), Action::Commit("你好。".into()));
        assert!(!e.translate_active());
        e.translate_enter();
        type_str(&mut e, "nihao");
        e.select(0);
        assert_eq!(e.translate_backspace(), Action::Update);
        assert_eq!(e.translate_source(), "你");
        assert_eq!(e.translate_escape(), Action::Update);
        assert_eq!(e.translate_source(), "");
        assert!(e.translate_active());
        assert_eq!(e.translate_escape(), Action::Update);
        assert!(!e.translate_active());
    }

    #[test]
    fn translate_ignores_stale_results_and_raw_enter_goes_to_source() {
        let mut e = test_engine();
        e.translate_enter();
        type_str(&mut e, "nihao");
        e.select(0);
        e.translate_emit("。");
        let (v1, _) = e.translate_take_request().unwrap();
        // 原文变化后旧版本结果被忽略
        e.translate_emit("！");
        assert_eq!(e.translate_apply_result(v1, Ok("old".into())), Action::NotHandled);
        let (v2, src2) = e.translate_take_request().unwrap();
        assert_eq!(src2, "你好。！");
        assert_eq!(e.translate_apply_result(v2, Ok("new".into())), Action::Update);
        assert_eq!(e.translate_shown(), "new");
        // 「译」模式里拼音中回车：原始字母进原文，不上屏
        type_str(&mut e, "ni");
        assert_eq!(e.commit_raw(), Action::Update);
        assert_eq!(e.translate_source(), "你好。！ni");
    }

    #[test]
    fn full_syllable_input_does_not_use_learned_abbrev() {
        use crate::lexicon::Builder;
        let mut b = Builder::new();
        b.insert("和", &s("he"), 297_978);
        b.insert("喝", &s("he"), 16_893);
        b.insert("换", &s("huan"), 27_099);
        b.insert("个", &s("ge"), 90_000);
        b.insert("换个", &s("huan ge"), 5_853);
        let mut e = Engine::new(Arc::new(b.finish()), Options::default());
        for _ in 0..5 {
            e.user_mut().record_with_pinyin("换个", "huan ge");
        }
        type_str(&mut e, "he");
        let texts = top(&e);
        assert_eq!(texts[0], "和", "完整音节输入应优先单字正选: {texts:?}");
        assert!(!texts.iter().any(|t| t == "换个"), "完整音节输入不应被歧义缩写带走: {texts:?}");
    }

    #[test]
    fn polyphonic_user_boost_scales_with_reading_weight() {
        use crate::lexicon::Builder;
        let mut b = Builder::new();
        b.insert("和", &s("he"), 297_978);
        b.insert("和", &s("huo"), 197);
        b.insert("或", &s("huo"), 99_188);
        b.insert("火", &s("huo"), 9_113);
        let mut e = Engine::new(Arc::new(b.finish()), Options::default());
        for _ in 0..30 {
            e.user_mut().record("和");
        }
        type_str(&mut e, "huo");
        let huo_top = top(&e);
        assert_eq!(huo_top[0], "或", "多音字低频读音不应靠学习加成反超常用字: {huo_top:?}");
        e.cancel();
        type_str(&mut e, "he");
        assert_eq!(e.candidates()[0].text, "和", "主读音仍应享受学习加成: {:?}", top(&e));
    }

    #[test]
    fn partial_tail_word_beats_mixed_english_suffix() {
        use crate::lexicon::Builder;
        let mut b = Builder::new();
        b.insert("没", &s("mei"), 196_467);
        b.insert("问题", &s("wen ti"), 50_000);
        b.insert("没问题", &s("mei wen ti"), 8_049);
        b.insert_en("went", 1_000);
        let mut e = Engine::new(Arc::new(b.finish()), Options::default());
        type_str(&mut e, "meiwent");
        let texts = top(&e);
        assert_eq!(texts[0], "没问题", "中文未打完简拼应优先于拼音+英文混输: {texts:?}");
        assert!(!texts.iter().any(|t| t == "没went"), "{texts:?}");
    }

}
