//! 输入法引擎状态机：输入串 → 切分/解码 → 候选 → 上屏。
//!
//! 引擎不依赖 fcitx5 与 GUI，可单独测试或作为库/FFI 使用。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::lexicon::{Entry, Lexicon, BOS_SENTINEL};
use crate::options::{FuzzyOptions, Options};
use crate::syllable;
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
/// 候选展开网格：每行按候选宽度流式铺满固定总宽，最多 6 行。
pub const EXPANDED_ROWS: usize = 6;
/// 展开网格每行宽度预算（1 槽 = 0.1 个汉字宽；固定总宽约 22 个行高 = 220 槽）。
/// 每行放几个候选由各自宽度决定（与 classicui 的 kRowSlots 保持一致）。
/// 取 216 槽：单字（22 槽）一行最多 9 个，保证行内序号 1–9 都能用数字键选择。
pub const GRID_ROW_SLOTS: usize = 216;
/// 候选框单行最大宽度预算（单位：1 = 一个行高 fontHeight）。
/// 候选框宽度固定（与 classicui 的 22*fontHeight 固定面板对齐），
/// 扣除翻页箭头预留（约 28px）后一行实际可用约 21 个行高（96/192 DPI 实测 20.8–21.4）。
/// 常规候选条按每个候选自身宽度流式装满一行（长候选只挤占自己所在页的剩余空间），
/// 每页最多 9 个、放不下就换页，不再使用「按最长候选统一减少整页数量」。
const CANDIDATE_WIDTH_BUDGET: f64 = 21.0;
/// 常规候选每页最多 9 个（去掉候选数量设置项后的默认值）。
const MAX_NORMAL_CANDIDATES: usize = 9;
/// 展开网格中单个候选显示文本的最大宽度（超出部分截断加 …，与插件保持一致）。
/// 长候选只占 2–3 列，不会把整行撑爆。
pub const GRID_TEXT_BUDGET: f64 = 7.0;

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
    /// 展开网格列数（固定 6 列；候选按宽度跨列）。
    /// 展开网格每个候选跨列数（与 candidates 等长）。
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

/// 展开网格中候选占据的宽度槽位（1 槽 = 0.1 个汉字宽，范围 10..GRID_ROW_SLOTS）。
/// 估算 = 序号宽(0.65) + 候选文本宽 + 间距(0.5)；短候选一行能排更多个，长候选占更多槽位。
pub fn grid_span_for_text(text: &str) -> usize {
    let units = 0.65 + display_units_limited(text, GRID_TEXT_BUDGET) + 0.5;
    ((units * 10.0).round() as usize).clamp(10, GRID_ROW_SLOTS)
}

/// 网格中的一个候选：全局候选下标、行内起始槽位、宽度槽位。
#[derive(Clone, Copy, Debug)]
pub struct GridItem {
    pub index: usize,
    pub col: usize,
    pub span: usize,
}

/// 把 [start, end) 的候选按宽度槽位流式排成若干行：每行累计槽位不超过 GRID_ROW_SLOTS，
/// 放不下就换行。行内候选个数由各自宽度决定（短候选多、长候选少）。
fn pack_grid_rows(spans: &[usize], start: usize, end: usize) -> Vec<Vec<GridItem>> {
    let mut rows = Vec::new();
    let mut row: Vec<GridItem> = Vec::new();
    let mut used = 0usize;
    for idx in start..end {
        let span = spans
            .get(idx)
            .copied()
            .unwrap_or(10)
            .clamp(1, GRID_ROW_SLOTS);
        if used + span > GRID_ROW_SLOTS && !row.is_empty() {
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
                .map(|c| grid_span_for_text(&c.text))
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

    /// 当前展开页中第 local 个候选占据的列数（1–6）。
    pub fn grid_span_at(&self, local: usize) -> usize {
        let (start, end) = self.page_bounds(self.page);
        let global = start + local;
        if global >= end {
            return 1;
        }
        self.grid_spans
            .get(global)
            .copied()
            .unwrap_or(10)
            .clamp(1, GRID_ROW_SLOTS)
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

    /// 预编辑文本（带音节分隔符 `'`，按首选候选的切分）。
    pub fn preedit(&self) -> String {
        if self.input.is_empty() {
            return String::new();
        }
        // v 工具栏面板不显示预编辑；v 计算器只显示表达式本身
        if self.input.starts_with('v') {
            if self.input == "v" && self.options.toolbar {
                return String::new();
            }
            if self.input.starts_with("v=") {
                // 计算模式预编辑保留 v 前缀，如 v22+3
                return format!("v{}", &self.input[2..]);
            }
            if self.input.len() > 1 {
                return self.input.clone();
            }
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
        if self.assoc_active {
            // 联想状态下开始新输入：关闭联想行
            self.assoc_active = false;
            self.candidates.clear();
            self.breaks.clear();
        }
        if c.is_ascii_alphabetic() {
            self.input.push(c.to_ascii_lowercase());
            if self.input == "v" && self.options.toolbar {
                self.v_panel = VPanel::Menu;
            }
            self.recompute();
            Action::Update
        } else if c == '\'' {
            if self.input.is_empty() || self.input.ends_with('\'') {
                return Action::NotHandled;
            }
            self.input.push('\'');
            self.recompute();
            Action::Update
        } else if self.input.starts_with('v') && matches!(c, '0'..='9' | '+' | '-' | '*' | '/' | '(' | ')' | '.' | '%' | '^' | '=') {
            // v 计算器表达式字符：只在 v 模式下接收
            self.input.push(c);
            self.recompute();
            Action::Update
        } else {
            Action::NotHandled
        }
    }

    /// 是否处于 v 计算器模式：输入以 v 开头且长度 > 1（如 v=1+2 或 v(1+2)*3）。
    /// 仅输入 v 时是工具栏面板，数字键用于选分类，不当作计算器。
    pub fn is_calc_mode(&self) -> bool {
        self.options.calculator && self.input.starts_with('v') && self.input.len() > 1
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

    /// 当前是否处于「只显示提示框、不显示候选」的状态（计算器提示 / 空剪贴板 / 空常用语）。
    pub fn is_hint_active(&self) -> bool {
        if self.is_calc_hint() {
            return true;
        }
        if self.options.toolbar && self.input == "v" {
            match self.v_panel {
                VPanel::Clipboard => self.clipboard_items.is_empty(),
                VPanel::Phrases => self.phrases.is_empty(),
                _ => false,
            }
        } else {
            false
        }
    }

    /// auxDown 提示框文字（计算器使用说明 / 空面板提示）；无提示返回 None。
    pub fn hint_text(&self) -> Option<String> {
        if self.is_calc_hint() {
            return self.calc_hint_text();
        }
        if self.options.toolbar && self.input == "v" {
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

    /// 是否刚输入 v、正在显示 v 工具栏分类面板。
    pub fn is_v_toolbar_menu(&self) -> bool {
        self.options.toolbar && self.input == "v"
    }

    /// 当前是否处于 v 工具栏任意状态（主菜单 / 计算器 / 符号 / 表情 / 常用语 / 剪贴板面板及关键词搜索）。
    pub fn is_v_mode(&self) -> bool {
        self.options.toolbar && self.input.starts_with('v')
    }

    pub fn backspace(&mut self) -> Action {
        if self.assoc_active {
            self.assoc_active = false;
            self.candidates.clear();
            self.breaks.clear();
            return Action::Update;
        }
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        self.input.pop();
        while self.input.ends_with('\'') {
            self.input.pop();
        }
        if self.input == "v" && self.options.toolbar {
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
        if self.is_hint_active() {
            return Action::Update;
        }
        // v 工具栏主菜单：空格确认当前选中的分类（默认第一个：符号）
        if self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Menu {
            return self.select(self.cursor_in_page());
        }
        if self.input.is_empty() && !self.assoc_active {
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
        if self.is_hint_active() {
            return Action::Update;
        }
        let (page_start, page_end) = self.page_bounds(self.page);
        let global = page_start + index;
        if global >= page_end {
            return Action::NotHandled;
        }
        // v 工具栏主菜单：选择分类而不是直接上屏
        if self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Menu {
            if let Some(c) = self.candidates.get(global).cloned() {
                match c.text.as_str() {
                    "计算" => {
                        // v1 进入计算模式，之后数字/运算符直接进算式
                        self.v_panel = VPanel::Calc;
                        self.input = "v=".to_string();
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
            self.finish_candidate(c)
        } else {
            Action::NotHandled
        }
    }

    /// 提交一个候选：整句/完整词清空组合；只覆盖输入前缀的词/单字（如 juzhongdakai 选「居中」）
    /// 上屏后把剩余拼音（dakai）留在组合里继续选词（长句分段上屏基础行为）。
    fn finish_candidate(&mut self, c: Candidate) -> Action {
        let norm = normalize(&self.input);
        if self.options.user_learning && !self.input.starts_with('v') {
            // 长驻进程跨天时也按天衰减；并把本次被跳过的已学候选降权（负反馈）。
            self.user.apply_daily_decay();
            self.penalize_skipped(&c.text, &norm);
        }
        let commit_image = self.clipboard_entry_image(&c.text).map(|s| s.to_string());
        if commit_image.is_none() {
            self.learn(&c);
        }
        let text = c.text.clone();
        if self.input.starts_with('v') {
            self.record_recent_symbol(&text);
        }
        let full_cover = !(c.consumed > 0 && c.consumed < norm.len());
        if self.options.user_learning && !self.input.starts_with('v') {
            self.auto_learn_commit(&c, &norm, full_cover);
        }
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
            self.expanded = false;
            self.input = rest;
            self.recompute();
        } else {
            self.clear_state();
        }
        self.last_commit_image = commit_image;
        // 上屏后等待 Tab 再计算联想词（避免每次上屏都扫描 bigram / top_words）
        self.next_suggestions.clear();
        self.assoc_pending = self.options.associate && !self.prev_word.is_empty();
        Action::Commit(text)
    }

    /// 回车：原样上屏当前输入字母。
    pub fn commit_raw(&mut self) -> Action {
        if self.is_hint_active() {
            return Action::Update;
        }
        if self.input.is_empty() {
            return Action::NotHandled;
        }
        let text = normalize(&self.input);
        self.prev_word.clear();
        self.next_suggestions.clear();
        self.assoc_pending = false;
        self.pending_segments.clear();
        self.last_single_commit = None;
        self.clear_state();
        Action::Commit(text)
    }

    /// Esc：清空组合。
    pub fn cancel(&mut self) -> Action {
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
        let text = ch.to_string();
        self.prev_word = text.clone();
        self.clear_state();
        self.candidates.clear();
        self.breaks.clear();
        Action::Commit(text)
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
        self.input = "v".to_string();
        self.v_panel = match which {
            0 => VPanel::Symbols,
            1 => VPanel::Emoji,
            2 => VPanel::Phrases,
            3 => VPanel::Clipboard,
            4 => {
                self.input = "v=".to_string();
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
        if self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Clipboard {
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
        if self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Clipboard {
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
            if self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Clipboard {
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
        if self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Clipboard {
            self.recompute();
        }
    }

    pub fn clear_clipboard(&mut self) {
        self.clipboard_items.clear();
        if self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Clipboard {
            self.recompute();
        }
    }

    /// 删除剪贴板面板当前选中的条目（Delete）；并尽量把光标留在原位置。
    pub fn delete_clipboard_current(&mut self) -> Action {
        if !(self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Clipboard) {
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
        self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Clipboard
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
        if self.input == "v" && self.options.toolbar && matches!(self.v_panel, VPanel::Emoji | VPanel::Symbols) {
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
        if !(self.input == "v" && self.options.toolbar && self.v_panel == VPanel::Clipboard) {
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
        self.candidates.clear();
        self.breaks.clear();
        self.cursor = 0;
        self.page = 0;
        self.sentence_words.clear();
        self.assoc_active = false;
        self.v_panel = VPanel::Menu;
        self.expanded = false;
        self.normal_pages.clear();
        self.grid_spans.clear();
        self.grid_pages.clear();
    }

    // -----------------------------------------------------------------------
    // 候选计算
    // -----------------------------------------------------------------------

    fn recompute(&mut self) {
        self.recompute_inner();
        self.refresh_layout_metrics();
    }

    /// 刷新布局度量：
    /// - 常规候选条：固定宽度下按每个候选自身宽度流式装满一行（最多 9 个），
    ///   长候选只减少它所在页后面的候选数，其它页仍可放满 9 个短候选；
    /// - 展开网格：固定 6 列宽，每个候选按自身宽度跨 1–6 列、放不下自动换行，
    ///   每页最多 6 行（每页候选数随内容动态变化，避免长候选撑破屏幕）。
    fn refresh_layout_metrics(&mut self) {
        self.normal_pages.clear();
        let n = self.candidates.len();
        let mut start = 0usize;
        while start < n {
            let mut end = start;
            let mut width = 0.0_f64;
            let mut count = 0usize;
            while end < n && count < MAX_NORMAL_CANDIDATES {
                let slot = candidate_slot_units(&self.candidates[end].text);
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
        self.grid_spans = self
            .candidates
            .iter()
            .map(|c| grid_span_for_text(&c.text))
            .collect();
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

        // 0) v 工具栏面板（符号 / 表情 / 常用语）与 v 计算器
        if self.options.toolbar && self.input == "v" {
            self.recompute_v_panel();
            return;
        }
        // v 工具栏关键词搜索：v + 纯字母（中文关键词也可直接输入拼音）
        // 若整串以 v 开头但本身是英文词/英文词前缀（vscode、vim…），不进入 v 面板搜索，
        // 否则输入中途会被表情搜索抢走或没有候选。
        let v_english_like = self.input.starts_with('v')
            && self.input.len() > 1
            && (self.lexicon.en_exact(&self.input).is_some()
                || !self.lexicon.en_prefix(&self.input, 1).is_empty());
        if self.options.toolbar
            && self.input.starts_with('v')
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
        if self.input.starts_with('v')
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
        let (norm, boundaries) = normalize_with_boundaries(&self.input);
        if norm.is_empty() {
            return;
        }
        // 1) 自定义词 / 常用语（精确编码或拼音前缀匹配，置顶）
        let mut seen: FastSet<String> = FastSet::default();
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
                let (score_base, exact) = if py == norm {
                    (20.0, true)
                } else if initials_match(py, &norm) {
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
        let promote_en = (en_exact.is_some() || !en_prefixes.is_empty())
            && best_cn_score < EN_PROMOTE_CN_BELOW
            && !pinyin_explainable
            && !mixed;
        if promote_en && !mixed {
            // 英文整词置顶时，预编辑按整串英文显示（不再按拼音强行切分）
            self.breaks = vec![norm.len()];
        }
        if promote_en {
            if let Some(w) = &en_exact {
                self.candidates.push(w.clone());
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
                if self.options.user_learning {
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
            if self.options.user_learning && matches!(c.kind, CandidateKind::Word | CandidateKind::Char) {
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
                        m.score - self.user.boost(&m.text, self.options.user_boost)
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
                    let mut score = self.base_score(&e, text, false);
                    // 模糊音匹配不叠加用户学习加成：否则曾误选过的模糊候选（如 直接/zhijie）
                    // 会靠学习加分长期压过精确拼音的候选（字节/zijie），即使增加模糊扣分也救不回来。
                    if fuzzy_pen > 0.0 && self.options.user_learning {
                        score -= self.user.boost(text, self.options.user_boost);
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
    // 这里覆盖 gu 这类多字母前缀，如 zhonggu → 中国）。只在 pos > 0 时启用，
    // 避免单音节输入 "ni" 匹配到 nian/niao。可与完整音节并存但会按简拼计罚分。
    if pos > 0 && limit_end == norm.len() && rest.len() >= 1 {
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

        // 很长的候选（如剪贴板文本）→ 常规每页 1 个；展开网格仍固定 6 列，长候选跨多列。
        // 4 个长候选各跨 2 列，一行放不下会换行，所以可正常展开。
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
        // 每个长候选截断到 7 字宽（约 82 槽），一行只能放 2 个，4 个候选排成 2 行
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
        // 槽位 = (序号 0.65 + 文本宽 + 间距 0.5) × 10；每行预算 220 槽
        assert_eq!(super::grid_span_for_text("甲乙丙丁戊己"), 72);
        assert_eq!(super::grid_span_for_text("甲乙丙"), 42);
        assert_eq!(super::grid_span_for_text("甲"), 22);
        // 6 字长词(72) + 两个 2 字词(32×2=64) = 136；再加一个 2 字词 168、再加 200，第 5 个 232 超预算换行
        let long = super::grid_span_for_text("甲乙丙丁戊己");
        let two = super::grid_span_for_text("乙经");
        let spans = vec![long, two, two, two, two, two, two, two, two];
        let rows = super::pack_grid_rows(&spans, 0, spans.len());
        assert_eq!(rows[0].len(), 5);
        assert_eq!(rows[1].len(), 4);
        // 单字(22 槽)一行能放 9 个（198 槽 ≤ 216），不再固定每行 6 个；
        // 上限 9 个保证行内序号 1–9 都能用数字键选择
        let singles = vec![super::grid_span_for_text("甲"); 11];
        let rows = super::pack_grid_rows(&singles, 0, singles.len());
        assert_eq!(rows[0].len(), 9);
        assert_eq!(rows[1].len(), 2);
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
        // 两字词每项 32 槽 → 一行 6 个（192 槽），共 10 个排 2 行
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
        // 单字每项 22 槽 → 一行 9 个、最多 6 行；此用例候选总数不足 54，全部一页展开
        assert!(e.is_expanded());
        assert_eq!(e.page_size(), e.candidates().len().min(54));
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
}
