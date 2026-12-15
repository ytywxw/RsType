//! 词库：以音节序列为路径的前缀树（Trie）+ 紧凑扁平数组 + 单文件快照格式 `RSTL`。
//!
//! 文件格式（小端）：
//! ```text
//! magic: [u8;4] = "RSTL"
//! version: u32 = 1
//! syllable_count: u32, [len: u16 + utf8 bytes] * count
//! node_count: u32
//! nodes: [child_start:u32, child_len:u16, entry_start:u32, entry_len:u16] * node_count
//! children: [syllable_id:u16, child_node:u32] * total
//! entries: [text_off:u32, text_len:u16, weight:u32] * total      (24 -> 12 bytes with padding)
//! blob_len: u32, blob bytes
//! ```
//! 节点 0 为根。children 按 syllable_id 升序；同一节点的 entries 按 weight 降序。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::OnceLock;

use crate::syllable;

pub const MAGIC: &[u8; 4] = b"RSTL";
pub const VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeSpan {
    pub child_start: u32,
    pub child_len: u16,
    pub entry_start: u32,
    pub entry_len: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub text_off: u32,
    pub text_len: u16,
    pub weight: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Child {
    pub syllable: u16,
    pub node: u32,
}

/// 英文词条（中英混打用）：按小写 key 排序。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnWord {
    pub text: String,
    pub key: String,
    pub weight: u32,
}

/// 已加载的词库（只读）。
pub struct Lexicon {
    nodes: Vec<NodeSpan>,
    children: Vec<Child>,
    entries: Vec<Entry>,
    blob: Vec<u8>,
    en: Vec<EnWord>,
    /// 词二元语法加成（按 (prev,next) 的 64 位哈希升序）：值 >= 0，
    /// 表示相对 unigram 的对数概率增量；未出现的词对按回退处理（加成为 0）。
    bigrams: Vec<(u64, f32)>,
    /// 常用词缓存（按权重排序，供联想按 bigram 扫描）。
    top_words: OnceLock<Vec<String>>,
}

/// 句首（BOS）的占位词：词对 (BOS, w) 表示 w 出现在句首的概率，
/// 用不可能出现在词条里的控制字符做 key（避免与真实词冲突）。
pub const BOS_SENTINEL: &str = "\u{1}";

/// 词对哈希（FNV-1a 64）。`next` 为空串表示句末（EOS）。
pub fn bigram_hash(prev: &str, next: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in prev.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= 0x1f;
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    for &b in next.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 跳词二元语法（中间隔一个轻量词，如「充|一下|电」里的 充→电）的哈希：
/// 以 0x02 开头与普通词对哈希空间分开，仍复用同一张二分查找表。
pub fn skip_bigram_hash(prev: &str, next: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let feed = |bytes: &[u8], h: &mut u64| {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(&[0x02], &mut h);
    feed(prev.as_bytes(), &mut h);
    h ^= 0x1f;
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    feed(next.as_bytes(), &mut h);
    h
}

impl Lexicon {
    /// 用词条构造词库（先建临时 HashMap，再拍平为紧凑数组）。
    /// 同一编码下重复的词条保留最大权重。
    pub fn build<I>(words: I) -> Self
    where
        I: IntoIterator<Item = (String, Vec<u16>, u32)>,
    {
        let mut builder = Builder::new();
        for (text, syllables, weight) in words {
            builder.insert(&text, &syllables, weight);
        }
        builder.finish()
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let bytes = fs::read(path)?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(data: &[u8]) -> io::Result<Self> {
        let mut r = Reader::new(data);
        let magic = r.take(4)?;
        if magic != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad lexicon magic"));
        }
        let version = r.u32()?;
        if version != VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported lexicon version {version}"),
            ));
        }
        let syl_count = r.u32()? as usize;
        if syl_count != syllable::SYLLABLES.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("syllable table mismatch: file {syl_count}, builtin {}", syllable::SYLLABLES.len()),
            ));
        }
        for i in 0..syl_count {
            let s = r.str16()?;
            if s != syllable::SYLLABLES[i] {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("syllable {i} mismatch: {s}"),
                ));
            }
        }
        let node_count = r.u32()? as usize;
        let mut nodes = Vec::with_capacity(node_count);
        for _ in 0..node_count {
            nodes.push(NodeSpan {
                child_start: r.u32()?,
                child_len: r.u16()?,
                entry_start: r.u32()?,
                entry_len: r.u16()?,
            });
        }
        let total_children = r.u32()? as usize;
        let mut children = Vec::with_capacity(total_children);
        for _ in 0..total_children {
            children.push(Child { syllable: r.u16()?, node: r.u32()? });
        }
        let total_entries = r.u32()? as usize;
        let mut entries = Vec::with_capacity(total_entries);
        for _ in 0..total_entries {
            entries.push(Entry { text_off: r.u32()?, text_len: r.u16()?, weight: r.u32()? });
        }
        let blob_len = r.u32()? as usize;
        let blob = r.take(blob_len)?.to_vec();
        let en_count = r.u32()? as usize;
        let mut en = Vec::with_capacity(en_count);
        for _ in 0..en_count {
            let text_off = r.u32()? as usize;
            let text_len = r.u16()? as usize;
            let weight = r.u32()?;
            let text = std::str::from_utf8(&blob[text_off..text_off + text_len])
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad utf8 in en word"))?
                .to_string();
            let key = text.to_ascii_lowercase();
            en.push(EnWord { text, key, weight });
        }
        let bigram_count = r.u32()? as usize;
        let mut bigrams = Vec::with_capacity(bigram_count);
        for _ in 0..bigram_count {
            let key = u64::from_le_bytes(r.take(8)?.try_into().unwrap());
            let bonus = f32::from_le_bytes(r.take(4)?.try_into().unwrap());
            bigrams.push((key, bonus));
        }
        Ok(Self { nodes, children, entries, blob, en, bigrams, top_words: OnceLock::new() })
    }

    /// 序列化为快照字节。
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.nodes.len() * 12 + self.children.len() * 8);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(syllable::SYLLABLES.len() as u32).to_le_bytes());
        for s in syllable::SYLLABLES {
            out.extend_from_slice(&(s.len() as u16).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        for n in &self.nodes {
            out.extend_from_slice(&n.child_start.to_le_bytes());
            out.extend_from_slice(&n.child_len.to_le_bytes());
            out.extend_from_slice(&n.entry_start.to_le_bytes());
            out.extend_from_slice(&n.entry_len.to_le_bytes());
        }
        out.extend_from_slice(&(self.children.len() as u32).to_le_bytes());
        for c in &self.children {
            out.extend_from_slice(&c.syllable.to_le_bytes());
            out.extend_from_slice(&c.node.to_le_bytes());
        }
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for e in &self.entries {
            out.extend_from_slice(&e.text_off.to_le_bytes());
            out.extend_from_slice(&e.text_len.to_le_bytes());
            out.extend_from_slice(&e.weight.to_le_bytes());
        }
        // 英文词条的文本追加到 blob 副本末尾
        let mut blob = self.blob.clone();
        let mut en_meta: Vec<u8> = Vec::with_capacity(self.en.len() * 10);
        for w in &self.en {
            let off = blob.len() as u32;
            blob.extend_from_slice(w.text.as_bytes());
            en_meta.extend_from_slice(&off.to_le_bytes());
            en_meta.extend_from_slice(&(w.text.len() as u16).to_le_bytes());
            en_meta.extend_from_slice(&w.weight.to_le_bytes());
        }
        out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
        out.extend_from_slice(&blob);
        out.extend_from_slice(&(self.en.len() as u32).to_le_bytes());
        out.extend_from_slice(&en_meta);
        out.extend_from_slice(&(self.bigrams.len() as u32).to_le_bytes());
        for (key, bonus) in &self.bigrams {
            out.extend_from_slice(&key.to_le_bytes());
            out.extend_from_slice(&bonus.to_le_bytes());
        }
        out
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.to_bytes())
    }

    #[inline]
    pub fn root(&self) -> u32 {
        0
    }

    #[inline]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn blob_size(&self) -> usize {
        self.blob.len()
    }

    /// 内存占用近似（字节），用于自检与性能报告。
    pub fn mem_size(&self) -> usize {
        self.nodes.len() * std::mem::size_of::<NodeSpan>()
            + self.children.len() * std::mem::size_of::<Child>()
            + self.entries.len() * std::mem::size_of::<Entry>()
            + self.blob.len()
            + self.en.iter().map(|w| w.text.len() * 2 + std::mem::size_of::<EnWord>()).sum::<usize>()
            + self.bigrams.len() * std::mem::size_of::<(u64, f32)>()
    }

    #[inline]
    pub fn node_children(&self, node: u32) -> &[Child] {
        let s = self.nodes[node as usize];
        &self.children[s.child_start as usize..s.child_start as usize + s.child_len as usize]
    }

    #[inline]
    pub fn node_entries(&self, node: u32) -> &[Entry] {
        let s = self.nodes[node as usize];
        &self.entries[s.entry_start as usize..s.entry_start as usize + s.entry_len as usize]
    }

    #[inline]
    pub fn entry_text(&self, e: Entry) -> &str {
        let off = e.text_off as usize;
        std::str::from_utf8(&self.blob[off..off + e.text_len as usize]).unwrap_or("")
    }

    /// 精确音节边。
    #[inline]
    pub fn child_exact(&self, node: u32, syllable: u16) -> Option<u32> {
        self.node_children(node)
            .binary_search_by_key(&syllable, |c| c.syllable)
            .ok()
            .map(|i| self.node_children(node)[i].node)
    }

    /// 以 prefix 开头的音节边（简拼 / 半成品输入）。
    pub fn children_with_prefix(&self, node: u32, prefix: &str) -> Vec<(u16, u32)> {
        let mut out = Vec::new();
        for c in self.node_children(node) {
            if syllable::name_of(c.syllable).starts_with(prefix) {
                out.push((c.syllable, c.node));
            }
        }
        out
    }

    /// 英文词条总数。
    #[inline]
    pub fn en_count(&self) -> usize {
        self.en.len()
    }

    /// 精确匹配英文词（大小写不敏感），返回权重最高的写法。
    pub fn en_exact(&self, input: &str) -> Option<&EnWord> {
        let key = input.to_ascii_lowercase();
        let i = self.en.partition_point(|w| w.key.as_str() < key.as_str());
        let w = self.en.get(i)?;
        if w.key == key {
            Some(w)
        } else {
            None
        }
    }

    /// 英文前缀匹配（按权重降序，最多 limit 个）。
    pub fn en_prefix(&self, prefix: &str, limit: usize) -> Vec<&EnWord> {
        let key = prefix.to_ascii_lowercase();
        let start = self.en.partition_point(|w| w.key.as_str() < key.as_str());
        let mut out: Vec<&EnWord> = self
            .en
            .iter()
            .skip(start)
            .take_while(|w| w.key.starts_with(&key))
            .collect();
        out.sort_by(|a, b| b.weight.cmp(&a.weight).then_with(|| a.text.cmp(&b.text)));
        out.truncate(limit);
        out
    }

    /// 词对 (prev, next) 的二元语法加成；`next == ""` 表示句末。未收录返回 0。
    /// 常用词列表（权重最高的 900 个 2–4 字词），供联想候选按 bigram 扫描。
    fn top_words(&self) -> &[String] {
        self.top_words.get_or_init(|| {
            use std::cmp::Reverse;
            use std::collections::{BinaryHeap, HashSet};
            let mut heap: BinaryHeap<Reverse<(u32, String)>> = BinaryHeap::new();
            for e in &self.entries {
                let text = self.entry_text(*e);
                let n = text.chars().count();
                if !(1..=4).contains(&n) {
                    continue;
                }
                if !text.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
                    continue;
                }
                if heap.len() < 900 {
                    heap.push(Reverse((e.weight, text.to_string())));
                } else if let Some(Reverse((w, _))) = heap.peek() {
                    if e.weight > *w {
                        heap.pop();
                        heap.push(Reverse((e.weight, text.to_string())));
                    }
                }
            }
            let mut items: Vec<(u32, String)> = heap.into_iter().map(|Reverse(x)| x).collect();
            items.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let mut seen = HashSet::new();
            let mut out = Vec::with_capacity(items.len());
            for (_, w) in items {
                if seen.insert(w.clone()) {
                    out.push(w);
                }
            }
            out
        })
    }

    /// 给定上文词，按 bigram 加成返回最可能的后续词（联想候选）。
    pub fn associations_for(&self, prev: &str) -> Vec<String> {
        if prev.is_empty() || self.top_words().is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(f64, &str)> = Vec::new();
        for w in self.top_words() {
            if w.as_str() == prev {
                continue;
            }
            let b = self.bigram_bonus(prev, w);
            if b >= 0.35 {
                scored.push((b, w.as_str()));
            }
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.into_iter().take(8).map(|(_, w)| w.to_string()).collect()
    }

    pub fn bigram_bonus(&self, prev: &str, next: &str) -> f64 {
        self.bigram_bonus_by_key(bigram_hash(prev, next))
    }

    /// 跳词二元语法加成（prev 与 next 中间隔一个轻量词）。未收录返回 0。
    pub fn skip_bigram_bonus(&self, prev: &str, next: &str) -> f64 {
        self.bigram_bonus_by_key(skip_bigram_hash(prev, next))
    }

    fn bigram_bonus_by_key(&self, key: u64) -> f64 {
        if self.bigrams.is_empty() {
            return 0.0;
        }
        match self.bigrams.binary_search_by_key(&key, |x| x.0) {
            Ok(i) => self.bigrams[i].1 as f64,
            Err(_) => 0.0,
        }
    }

    #[inline]
    pub fn bigram_count(&self) -> usize {
        self.bigrams.len()
    }

    /// 供评测/自检用：按精确音节序列查词条（返回 (text, weight)，按权重降序）。
    pub fn lookup_exact(&self, syllables: &[u16]) -> Vec<(&str, u32)> {
        let mut node = self.root();
        for &s in syllables {
            match self.child_exact(node, s) {
                Some(n) => node = n,
                None => return Vec::new(),
            }
        }
        self.node_entries(node)
            .iter()
            .map(|e| (self.entry_text(*e), e.weight))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// 构建器
// ---------------------------------------------------------------------------

struct BuildNode {
    children: Vec<(u16, u32)>, // (syllable, node)
    entries: Vec<BuildEntry>,  // (text, weight)
}

struct BuildEntry {
    text: String,
    weight: u32,
}

pub struct Builder {
    nodes: Vec<BuildNode>,
    child_index: HashMap<(u32, u16), u32>,
    en: Vec<EnWord>,
    bigrams: Vec<(u64, f32)>,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Builder {
    pub fn new() -> Self {
        Self {
            nodes: vec![BuildNode { children: Vec::new(), entries: Vec::new() }],
            child_index: HashMap::new(),
            en: Vec::new(),
            bigrams: Vec::new(),
        }
    }

    /// 设置词二元语法表（(prev,next) 哈希 → 对数概率加成）。
    pub fn set_bigrams(&mut self, bigrams: Vec<(u64, f32)>) {
        self.bigrams = bigrams;
    }

    /// 统计每个文本跨多音词条的原始权重之和（语料校准 unigram 前的先验用）。
    pub fn text_weight_totals(&self) -> HashMap<String, u64> {
        let mut totals: HashMap<String, u64> = HashMap::new();
        for node in &self.nodes {
            for entry in &node.entries {
                *totals.entry(entry.text.clone()).or_insert(0) += entry.weight as u64;
            }
        }
        totals
    }

    /// 用语料校准后的文本总权重批量更新词条权重（unigram 校准用）：
    /// 同一文本可能有多个读音（如「了」le / liao），按各词条原词典权重占比拆分，
    /// 避免把常用读音的语料词频原样贴到冷僻读音上。表中没有的文本保持原权重。
    pub fn reweight_split(&mut self, text_weights: &HashMap<String, u64>) {
        let totals = self.text_weight_totals();
        for node in &mut self.nodes {
            for entry in &mut node.entries {
                let Some(&total) = totals.get(&entry.text) else { continue };
                let Some(&tw) = text_weights.get(&entry.text) else { continue };
                if total == 0 || tw == 0 {
                    continue;
                }
                let share = (entry.weight as f64) / (total as f64);
                let w = ((tw as f64) * share).round().max(1.0).min(u32::MAX as f64) as u32;
                entry.weight = w;
            }
        }
    }

    /// 插入一个英文词（同一小写 key 保留权重最高、字母顺序最靠前的写法）。
    pub fn insert_en(&mut self, text: &str, weight: u32) {
        let key = text.to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        if let Some(existing) = self.en.iter_mut().find(|w| w.key == key) {
            if weight > existing.weight {
                existing.weight = weight;
            }
            if text < existing.text.as_str() {
                existing.text = text.to_string();
            }
        } else {
            self.en.push(EnWord { text: text.to_string(), key, weight });
        }
    }

    fn walk_or_create(&mut self, node: u32, syllables: &[u16]) -> u32 {
        let mut cur = node;
        for &s in syllables {
            let key = (cur, s);
            if let Some(&nxt) = self.child_index.get(&key) {
                cur = nxt;
            } else {
                let nxt = self.nodes.len() as u32;
                self.nodes.push(BuildNode { children: Vec::new(), entries: Vec::new() });
                self.nodes[cur as usize].children.push((s, nxt));
                self.child_index.insert(key, nxt);
                cur = nxt;
            }
        }
        cur
    }

    /// 插入一个词条；同一节点同名词保留最大权重。
    pub fn insert(&mut self, text: &str, syllables: &[u16], weight: u32) {
        if text.is_empty() || syllables.is_empty() {
            return;
        }
        let node = self.walk_or_create(0, syllables);
        let entries = &mut self.nodes[node as usize].entries;
        if let Some(existing) = entries.iter_mut().find(|e| e.text == text) {
            if weight > existing.weight {
                existing.weight = weight;
            }
        } else {
            entries.push(BuildEntry { text: text.to_string(), weight });
        }
    }

    pub fn finish(mut self) -> Lexicon {
        let mut nodes = Vec::with_capacity(self.nodes.len());
        let mut children: Vec<Child> = Vec::new();
        let mut entries: Vec<Entry> = Vec::new();
        let mut blob: Vec<u8> = Vec::new();
        let mut blob_index: HashMap<String, (u32, u16)> = HashMap::new();

        for bn in &mut self.nodes {
            bn.children.sort_unstable_by_key(|c| c.0);
            bn.entries.sort_unstable_by(|a, b| b.weight.cmp(&a.weight).then_with(|| a.text.cmp(&b.text)));
        }
        self.en.sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.text.cmp(&b.text)));
        let en = std::mem::take(&mut self.en);
        self.bigrams.sort_unstable_by_key(|x| x.0);
        // 哈希碰撞（概率极低）时保留更大的加成
        let mut bigrams: Vec<(u64, f32)> = Vec::with_capacity(self.bigrams.len());
        for (k, v) in self.bigrams.drain(..) {
            match bigrams.last_mut() {
                Some(last) if last.0 == k => {
                    if v > last.1 {
                        last.1 = v;
                    }
                }
                _ => bigrams.push((k, v)),
            }
        }
        for bn in &self.nodes {
            let child_start = children.len() as u32;
            for &(syl, node) in &bn.children {
                children.push(Child { syllable: syl, node });
            }
            let entry_start = entries.len() as u32;
            for be in &bn.entries {
                // 文本去重入 blob
                let (off, len) = if let Some(&(o, l)) = blob_index.get(&be.text) {
                    (o, l)
                } else {
                    let off = blob.len() as u32;
                    let len = be.text.len() as u16;
                    blob.extend_from_slice(be.text.as_bytes());
                    blob_index.insert(be.text.clone(), (off, len));
                    (off, len)
                };
                entries.push(Entry { text_off: off, text_len: len, weight: be.weight });
            }
            nodes.push(NodeSpan {
                child_start,
                child_len: bn.children.len() as u16,
                entry_start,
                entry_len: bn.entries.len() as u16,
            });
        }
        Lexicon { nodes, children, entries, blob, en, bigrams, top_words: OnceLock::new() }
    }
}

// ---------------------------------------------------------------------------
// 读取辅助
// ---------------------------------------------------------------------------

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.pos + n > self.data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated lexicon"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn str16(&mut self) -> io::Result<&'a str> {
        let n = self.u16()? as usize;
        let b = self.take(n)?;
        std::str::from_utf8(b).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad utf8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syllable::id_of;

    fn s(text: &str) -> Vec<u16> {
        text.split(' ').map(|x| id_of(x).unwrap()).collect()
    }

    #[test]
    fn roundtrip_and_lookup() {
        let lex = Lexicon::build(vec![
            ("你好".to_string(), s("ni hao"), 1000),
            ("你".to_string(), s("ni"), 500),
            ("好".to_string(), s("hao"), 600),
            ("泥".to_string(), s("ni"), 100),
            ("你好".to_string(), s("ni hao"), 900), // 小权重应被忽略
        ]);
        assert_eq!(lex.lookup_exact(&s("ni hao")), vec![("你好", 1000)]);
        let bytes = lex.to_bytes();
        let lex2 = Lexicon::from_bytes(&bytes).unwrap();
        assert_eq!(lex2.lookup_exact(&s("ni")), vec![("你", 500), ("泥", 100)]);
        assert_eq!(lex2.lookup_exact(&s("hao")), vec![("好", 600)]);
        assert!(lex2.lookup_exact(&s("zhong")).is_empty());

        // 前缀匹配
        let ni = lex2.child_exact(0, id_of("ni").unwrap()).unwrap();
        let kids = lex2.children_with_prefix(ni, "h");
        assert!(kids.iter().any(|(syl, _)| syllable::name_of(*syl) == "hao"));
    }

    #[test]
    fn reweight_split_distributes_polyphone() {
        let mut b = Builder::new();
        b.insert("了", &s("le"), 1000);
        b.insert("了", &s("liao"), 10);
        b.insert("你好", &s("ni hao"), 500);
        let totals = b.text_weight_totals();
        assert_eq!(totals.get("了"), Some(&1010));
        let mut new_weights = HashMap::new();
        new_weights.insert("了".to_string(), 101u64);
        new_weights.insert("你好".to_string(), 800u64);
        b.reweight_split(&new_weights);
        let lex = b.finish();
        // 常用读音 le 拿走绝大部分权重，冷僻读音 liao 只按原词典占比保留
        assert_eq!(lex.lookup_exact(&s("le")), vec![("了", 100)]);
        assert_eq!(lex.lookup_exact(&s("liao")), vec![("了", 1)]);
        assert_eq!(lex.lookup_exact(&s("ni hao")), vec![("你好", 800)]);
    }

    #[test]
    fn bigram_roundtrip_and_lookup() {
        let mut b = Builder::new();
        b.insert("公园", &s("gong yuan"), 1000);
        b.insert("吧", &s("ba"), 500);
        b.set_bigrams(vec![
            (bigram_hash("公园", "吧"), 1.25),
            (bigram_hash("吧", ""), 2.5),
        ]);
        let lex = b.finish();
        let bytes = lex.to_bytes();
        let lex2 = Lexicon::from_bytes(&bytes).unwrap();
        assert_eq!(lex2.bigram_count(), 2);
        assert!((lex2.bigram_bonus("公园", "吧") - 1.25).abs() < 1e-6);
        assert!((lex2.bigram_bonus("吧", "") - 2.5).abs() < 1e-6);
        assert_eq!(lex2.bigram_bonus("公园", "把"), 0.0);
    }
}
