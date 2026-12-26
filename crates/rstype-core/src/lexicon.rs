//! 词库：以音节序列为路径的前缀树（Trie）+ 紧凑扁平数组 + 单文件快照格式 `RSTL`。
//!
//! 加载优先使用 `mmap` 只读映射（不复制、按需分页），进程启动/词库加载接近零拷贝；
//! 只有在无法映射时才回退到整文件读入内存。快照仍是自描述小端格式，可跨进程共享页缓存。
//!
//! 文件格式（小端，段内为紧打包，无结构体填充）：
//! ```text
//! magic: [u8;4] = "RSTL"
//! version: u32 = 2
//! syllable_count: u32, [len: u16 + utf8 bytes] * count
//! node_count: u32
//! nodes: [child_start:u32, child_len:u16, entry_start:u32, entry_len:u16] * node_count   (12B)
//! child_count: u32
//! children: [syllable_id:u16, child_node:u32] * total                                    (6B)
//! entry_count: u32
//! entries: [text_off:u32, text_len:u16, weight:u32] * total                              (10B)
//! blob_len: u32, blob bytes（中文词条文本 + 英文词条文本）
//! en_count: u32
//! en: [text_off:u32, text_len:u16, weight:u32] * en_count（按小写 key 排序，文本在 blob 内）(10B)
//! bigram_count: u32
//! bigrams: [key:u64, bonus:f32] * bigram_count（按 key 升序）                            (12B)
//! ```
//! 节点 0 为根。children 按 syllable_id 升序；同一节点的 entries 按 weight 降序。

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::syllable;

pub const MAGIC: &[u8; 4] = b"RSTL";
pub const VERSION: u32 = 2;

const NODE_SIZE: usize = 12;
const CHILD_SIZE: usize = 6;
const ENTRY_SIZE: usize = 10;
const EN_SIZE: usize = 10;
const BIGRAM_SIZE: usize = 12;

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

/// 词库底层字节存储：`mmap` 只读映射或自有 `Vec<u8>`（测试 / 构建期）。
enum Data {
    Owned(Vec<u8>),
    Mapped { ptr: *const u8, len: usize },
}

impl Data {
    #[inline]
    fn bytes(&self) -> &[u8] {
        match self {
            Data::Owned(v) => v.as_slice(),
            // SAFETY: ptr/len 来自成功的 mmap，生命周期由 Drop 中的 munmap 管理。
            Data::Mapped { ptr, len } => unsafe { std::slice::from_raw_parts(*ptr, *len) },
        }
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        if let Data::Mapped { ptr, len } = self {
            // SAFETY: 与 mmap 的地址/长度一一对应，只解映射一次。
            unsafe {
                sys::munmap(*ptr as *mut std::ffi::c_void, *len);
            }
        }
    }
}

// SAFETY: mmap 区域只读且不可变，`Lexicon` 通过 `&self` 访问，跨线程共享安全。
unsafe impl Send for Data {}
unsafe impl Sync for Data {}

#[cfg(unix)]
mod sys {
    use std::ffi::c_void;
    extern "C" {
        pub fn mmap(
            addr: *mut c_void,
            length: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        pub fn munmap(addr: *mut c_void, length: usize) -> i32;
    }
    pub const PROT_READ: i32 = 1;
    pub const MAP_PRIVATE: i32 = 2;
    pub const MAP_FAILED: *mut c_void = !0usize as *mut c_void;
}

#[inline]
fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

#[inline]
fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn le64(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

#[inline]
fn lef32(b: &[u8]) -> f32 {
    f32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// 解析后的段偏移（文件内绝对偏移）。
#[derive(Clone, Copy)]
struct Layout {
    node_off: usize,
    node_count: usize,
    child_off: usize,
    entry_off: usize,
    entry_count: usize,
    blob_off: usize,
    blob_len: usize,
    en_off: usize,
    en_count: usize,
    bigram_off: usize,
    bigram_count: usize,
}

/// 已加载的词库（只读）。
pub struct Lexicon {
    data: Data,
    layout: Layout,
    /// 词库文件路径（用于读取/写入 top_words 旁路缓存；from_bytes 构造时为 None）。
    path: Option<std::path::PathBuf>,
    /// 常用词缓存（按权重排序，供联想按 bigram 扫描）。
    top_words: OnceLock<Vec<String>>,
    /// 单字在各读音节点里的最大权重（惰性构建，用于多音字用户学习加成按读音缩放）。
    char_max_weight: OnceLock<HashMap<char, u32>>,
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

impl Layout {
    fn parse(data: &[u8]) -> io::Result<Self> {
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
                format!(
                    "syllable table mismatch: file {syl_count}, builtin {}",
                    syllable::SYLLABLES.len()
                ),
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
        let node_off = r.skip(node_count.checked_mul(NODE_SIZE).ok_or_else(trunc)?)?;
        let child_count = r.u32()? as usize;
        let child_off = r.skip(child_count.checked_mul(CHILD_SIZE).ok_or_else(trunc)?)?;
        let entry_count = r.u32()? as usize;
        let entry_off = r.skip(entry_count.checked_mul(ENTRY_SIZE).ok_or_else(trunc)?)?;
        let blob_len = r.u32()? as usize;
        let blob_off = r.skip(blob_len)?;
        let en_count = r.u32()? as usize;
        let en_off = r.skip(en_count.checked_mul(EN_SIZE).ok_or_else(trunc)?)?;
        let bigram_count = r.u32()? as usize;
        let bigram_off = r.skip(bigram_count.checked_mul(BIGRAM_SIZE).ok_or_else(trunc)?)?;
        if r.pos != data.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("lexicon has {} trailing bytes", data.len() - r.pos),
            ));
        }
        if node_count == 0 || child_count > u32::MAX as usize || entry_count > u32::MAX as usize {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad counts"));
        }
        Ok(Self {
            node_off,
            node_count,
            child_off,
            entry_off,
            entry_count,
            blob_off,
            blob_len,
            en_off,
            en_count,
            bigram_off,
            bigram_count,
        })
    }
}

fn trunc() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "truncated lexicon")
}

fn top_words_sidecar_path(lexicon_path: &Path) -> PathBuf {
    let mut os = lexicon_path.as_os_str().to_os_string();
    os.push(".topwords");
    PathBuf::from(os)
}

/// 读取并校验 top_words 旁路缓存（必须与当前 lexicon 文件字节数一致，避免词库更新后用到旧缓存）。
fn load_top_words_sidecar(lexicon_path: &Path, size: usize) -> Option<Vec<String>> {
    let text = fs::read_to_string(top_words_sidecar_path(lexicon_path)).ok()?;
    let mut lines = text.lines();
    let header = lines.next()?;
    if header.trim() != format!("# rstype-topwords v1 size={size}") {
        return None;
    }
    let mut out = Vec::new();
    for line in lines {
        let w = line.trim();
        if w.is_empty() || w.starts_with('#') {
            continue;
        }
        out.push(w.to_string());
        if out.len() >= 900 {
            break;
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 英文词库缺失但日常输入常见的科技/产品词（小写 key；文件词库已收录时以文件为准）。
/// 让 `vscode`、`nodejs` 这类未收录词也能参与中英混打/夹心混打的已知英文判断。
const BUILTIN_EN: &[&str] = &[
    "vscode", "vscodium", "chatgpt", "openai", "claude", "deepseek", "copilot", "k8s",
    "kubernetes", "gitlab", "gitee", "mysql", "redis", "mongodb", "sqlite", "postgresql",
    "javascript", "typescript", "nodejs", "vite", "npm", "pnpm", "yarn", "kotlin", "golang",
    "cargo", "ubuntu", "debian", "kylin", "uos", "macos", "ios", "iphone", "ipad",
    "qq", "tiktok", "douyin", "bilibili", "wps", "office", "excel", "powerpoint",
    "bluetooth", "usb", "hdmi", "pdf", "ppt", "exe", "api", "sdk", "http", "https", "json",
    "yaml", "toml", "xml", "html", "css", "sql", "bash", "shell", "ssh", "svn", "vim",
    "neovim", "emacs", "idea", "pycharm", "webstorm", "androidstudio", "xcode", "figma",
    "photoshop", "notion", "slack", "discord", "telegram", "whatsapp", "youtube", "google",
    "twitter", "facebook", "instagram", "netflix", "spotify", "steam", "openwrt", "vmware",
    "virtualbox", "qemu", "wsl", "powershell", "nginx", "apache", "docker", "linux", "python",
    "github", "git", "java",
];

fn builtin_en_map() -> &'static HashMap<String, u32> {
    static MAP: OnceLock<HashMap<String, u32>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m = HashMap::new();
        for (i, w) in BUILTIN_EN.iter().enumerate() {
            m.entry((*w).to_string()).or_insert(1000 - i as u32);
        }
        m
    })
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

    /// 加载词库：优先 `mmap` 只读映射（零拷贝、按需分页），失败时回退整文件读入。
    pub fn load(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            if let Ok(file) = fs::File::open(path) {
                let len = file.metadata()?.len() as usize;
                if len > 0 {
                    // SAFETY: 只读映射私有文件；fd 在 mmap 后即可关闭，映射仍有效。
                    let ptr = unsafe {
                        sys::mmap(
                            std::ptr::null_mut(),
                            len,
                            sys::PROT_READ,
                            sys::MAP_PRIVATE,
                            std::os::unix::io::AsRawFd::as_raw_fd(&file),
                            0,
                        )
                    };
                    if ptr != sys::MAP_FAILED {
                        let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
                        let layout = match Layout::parse(slice) {
                            Ok(l) => l,
                            Err(_) => {
                                unsafe { sys::munmap(ptr, len) };
                                return Err(io::Error::new(io::ErrorKind::InvalidData, "bad lexicon layout"));
                            }
                        };
                        let top_words = OnceLock::new();
                        if let Some(words) = load_top_words_sidecar(path, len) {
                            let _ = top_words.set(words);
                        }
                        return Ok(Self {
                            data: Data::Mapped { ptr: ptr as *const u8, len },
                            layout,
                            path: Some(path.to_path_buf()),
                            top_words,
                            char_max_weight: OnceLock::new(),
                        });
                    }
                }
            }
        }
        let bytes = fs::read(path)?;
        Self::from_owned_with_path(bytes, Some(path.to_path_buf()))
    }

    fn from_owned(bytes: Vec<u8>) -> io::Result<Self> {
        Self::from_owned_with_path(bytes, None)
    }

    fn from_owned_with_path(bytes: Vec<u8>, path: Option<std::path::PathBuf>) -> io::Result<Self> {
        let layout = Layout::parse(&bytes)?;
        Ok(Self {
            data: Data::Owned(bytes),
            layout,
            path,
            top_words: OnceLock::new(),
            char_max_weight: OnceLock::new(),
        })
    }

    pub fn from_bytes(data: &[u8]) -> io::Result<Self> {
        Self::from_owned(data.to_vec())
    }

    /// 序列化快照字节（已加载的词库直接返回原始字节副本）。
    pub fn to_bytes(&self) -> Vec<u8> {
        self.data.bytes().to_vec()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.data.bytes())?;
        // 同步生成 top_words 旁路缓存（失败不影响词库本身）
        let _ = self.write_top_words_cache(path);
        Ok(())
    }

    /// 预生成/刷新 `lexicon.bin.topwords` 旁路缓存，避免首次联想扫描全部词条（约 120ms）。
    pub fn write_top_words_cache(&self, lexicon_path: &Path) -> io::Result<usize> {
        let words = self.top_words();
        let side = top_words_sidecar_path(lexicon_path);
        let mut out = format!("# rstype-topwords v1 size={}\n", self.data.bytes().len());
        for w in words {
            out.push_str(w);
            out.push('\n');
        }
        let tmp = side.with_extension("topwords.tmp");
        fs::write(&tmp, out.as_bytes())?;
        fs::rename(&tmp, &side)?;
        Ok(words.len())
    }

    /// 是否以 mmap 只读映射方式加载。
    pub fn is_mmap(&self) -> bool {
        matches!(self.data, Data::Mapped { .. })
    }

    #[inline]
    pub fn root(&self) -> u32 {
        0
    }

    #[inline]
    pub fn node_count(&self) -> usize {
        self.layout.node_count
    }

    #[inline]
    pub fn entry_count(&self) -> usize {
        self.layout.entry_count
    }

    #[inline]
    pub fn blob_size(&self) -> usize {
        self.layout.blob_len
    }

    /// 映射/持有字节数（字节），用于自检与性能报告。
    pub fn mem_size(&self) -> usize {
        self.data.bytes().len()
    }

    #[inline]
    fn bytes(&self) -> &[u8] {
        self.data.bytes()
    }

    #[inline]
    fn node_span(&self, node: u32) -> NodeSpan {
        let base = self.layout.node_off + node as usize * NODE_SIZE;
        let b = &self.bytes()[base..base + NODE_SIZE];
        NodeSpan {
            child_start: le32(&b[0..4]),
            child_len: le16(&b[4..6]),
            entry_start: le32(&b[6..10]),
            entry_len: le16(&b[10..12]),
        }
    }

    #[inline]
    fn child_at(&self, i: usize) -> Child {
        let base = self.layout.child_off + i * CHILD_SIZE;
        let b = &self.bytes()[base..base + CHILD_SIZE];
        Child { syllable: le16(&b[0..2]), node: le32(&b[2..6]) }
    }

    #[inline]
    fn entry_at(&self, i: usize) -> Entry {
        let base = self.layout.entry_off + i * ENTRY_SIZE;
        let b = &self.bytes()[base..base + ENTRY_SIZE];
        Entry {
            text_off: le32(&b[0..4]),
            text_len: le16(&b[4..6]),
            weight: le32(&b[6..10]),
        }
    }

    #[inline]
    pub fn node_entry_count(&self, node: u32) -> usize {
        self.node_span(node).entry_len as usize
    }

    /// 节点下第 `idx` 个词条（按权重降序）。
    #[inline]
    pub fn node_entry(&self, node: u32, idx: usize) -> Entry {
        let s = self.node_span(node);
        self.entry_at(s.entry_start as usize + idx)
    }

    #[inline]
    pub fn entry_text(&self, e: Entry) -> &str {
        let off = self.layout.blob_off + e.text_off as usize;
        let len = e.text_len as usize;
        std::str::from_utf8(&self.bytes()[off..off + len]).unwrap_or("")
    }

    /// 精确音节边。
    #[inline]
    pub fn child_exact(&self, node: u32, syllable: u16) -> Option<u32> {
        let s = self.node_span(node);
        let start = s.child_start as usize;
        let len = s.child_len as usize;
        let mut lo = 0usize;
        let mut hi = len;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let c = self.child_at(start + mid);
            match c.syllable.cmp(&syllable) {
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
                Ordering::Equal => return Some(c.node),
            }
        }
        None
    }

    /// 以 prefix 开头的音节边（简拼 / 半成品输入）。
    pub fn children_with_prefix(&self, node: u32, prefix: &str) -> Vec<(u16, u32)> {
        let s = self.node_span(node);
        let start = s.child_start as usize;
        let mut out = Vec::new();
        for i in 0..s.child_len as usize {
            let c = self.child_at(start + i);
            if syllable::name_of(c.syllable).starts_with(prefix) {
                out.push((c.syllable, c.node));
            }
        }
        out
    }

    /// 收集拼音以 `syl_prefix` 开头的多字词（如 nei → 内容/内部/内心；a → 爱情/安排…）。
    /// 用于单音节输入时在单字之后补充常用词候选；按词频降序取前 `max_words` 个。
    pub fn words_with_syllable_prefix(&self, syl_prefix: &str, max_words: usize) -> Vec<(String, u32)> {
        if max_words == 0 || syl_prefix.is_empty() {
            return Vec::new();
        }
        let roots = self.children_with_prefix(0, syl_prefix);
        if roots.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<(String, u32)> = Vec::new();
        let mut stack: Vec<(u32, usize)> = roots.into_iter().map(|(_, n)| (n, 1)).collect();
        let collect_limit = (max_words * 40).max(256);
        let mut budget = 12_000usize;
        while let Some((node, depth)) = stack.pop() {
            if budget == 0 || out.len() >= collect_limit {
                break;
            }
            budget -= 1;
            let take = self.node_entry_count(node).min(64);
            for i in 0..take {
                let e = self.node_entry(node, i);
                let text = self.entry_text(e);
                if text.chars().count() >= 2 {
                    out.push((text.to_string(), e.weight));
                    if out.len() >= collect_limit {
                        break;
                    }
                }
            }
            if depth < 4 {
                let span = self.node_span(node);
                let start = span.child_start as usize;
                for j in 0..span.child_len as usize {
                    stack.push((self.child_at(start + j).node, depth + 1));
                }
            }
        }
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.truncate(max_words);
        out
    }

    #[inline]
    fn en_at(&self, i: usize) -> (u32, u16, u32) {
        let base = self.layout.en_off + i * EN_SIZE;
        let b = &self.bytes()[base..base + EN_SIZE];
        (le32(&b[0..4]), le16(&b[4..6]), le32(&b[6..10]))
    }

    #[inline]
    fn en_text(&self, off: u32, len: u16) -> &str {
        let start = self.layout.blob_off + off as usize;
        let end = start + len as usize;
        std::str::from_utf8(&self.bytes()[start..end]).unwrap_or("")
    }

    /// 英文词条总数。
    #[inline]
    pub fn en_count(&self) -> usize {
        self.layout.en_count
    }

    /// 精确匹配英文词（大小写不敏感），返回权重最高的写法。
    pub fn en_exact(&self, input: &str) -> Option<EnWord> {
        let key = input.to_ascii_lowercase();
        let mut lo = 0usize;
        let mut hi = self.layout.en_count;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (off, len, weight) = self.en_at(mid);
            let text = self.en_text(off, len);
            match cmp_ascii_ci(text.as_bytes(), key.as_bytes()) {
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
                Ordering::Equal => {
                    return Some(EnWord { text: text.to_string(), key, weight });
                }
            }
        }
        builtin_en_map().get(&key).map(|&weight| EnWord { text: key.clone(), key, weight })
    }

    /// 前缀匹配英文词（按权重降序，最多 `limit` 条），用于英文输入过程中的补全
    /// （如 gith → GitHub、jav → Java）。大小写不敏感。
    pub fn en_prefix(&self, prefix: &str, limit: usize) -> Vec<EnWord> {
        if prefix.is_empty() || limit == 0 {
            return Vec::new();
        }
        let key = prefix.to_ascii_lowercase();
        let mut out: Vec<EnWord> = Vec::new();
        // 文件词库按 key 升序排列：二分找到首个 >= key 的位置后顺序扫描前缀区间。
        let mut lo = 0usize;
        let mut hi = self.layout.en_count;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (off, len, _) = self.en_at(mid);
            let text = self.en_text(off, len);
            if cmp_ascii_ci(text.as_bytes(), key.as_bytes()) == Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        for i in lo..self.layout.en_count {
            let (off, len, weight) = self.en_at(i);
            let text = self.en_text(off, len);
            let lower = text.to_ascii_lowercase();
            if !lower.starts_with(&key) {
                break;
            }
            if lower.len() > key.len() {
                out.push(EnWord { text: text.to_string(), key: lower, weight });
            }
        }
        // 内置词表补充（文件词库缺失该词时仍能补全），按 key 去重保留更高权重。
        for (w, &weight) in builtin_en_map().iter() {
            let w = w.as_str();
            if w.starts_with(&key) && w.len() > key.len() && !out.iter().any(|x| x.key == w) {
                out.push(EnWord { text: w.to_string(), key: w.to_string(), weight });
            }
        }
        out.sort_by(|a, b| b.weight.cmp(&a.weight).then_with(|| a.key.cmp(&b.key)));
        out.truncate(limit);
        out
    }

    /// 常用词列表（权重最高的 900 个 1–4 字词），供联想候选按 bigram 扫描。
    fn top_words(&self) -> &[String] {
        self.top_words.get_or_init(|| {
            use std::cmp::Reverse;
            use std::collections::{BinaryHeap, HashSet};
            let mut heap: BinaryHeap<Reverse<(u32, String)>> = BinaryHeap::new();
            for i in 0..self.layout.entry_count {
                let e = self.entry_at(i);
                let text = self.entry_text(e);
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
            // 首次扫描较慢（约 120ms）：若加载自文件，顺便落盘旁路缓存供下次快速加载
            if let Some(p) = &self.path {
                let side = top_words_sidecar_path(p);
                let mut buf = format!("# rstype-topwords v1 size={}\n", self.data.bytes().len());
                for w in &out {
                    buf.push_str(w);
                    buf.push('\n');
                }
                let tmp = side.with_extension("topwords.tmp");
                if fs::write(&tmp, buf.as_bytes()).is_ok() {
                    let _ = fs::rename(&tmp, &side);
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
        let count = self.layout.bigram_count;
        if count == 0 {
            return 0.0;
        }
        let base = self.layout.bigram_off;
        let bytes = self.bytes();
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let rec = &bytes[base + mid * BIGRAM_SIZE..base + (mid + 1) * BIGRAM_SIZE];
            let k = le64(&rec[0..8]);
            match k.cmp(&key) {
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
                Ordering::Equal => return lef32(&rec[8..12]) as f64,
            }
        }
        0.0
    }

    #[inline]
    pub fn bigram_count(&self) -> usize {
        self.layout.bigram_count
    }

    /// 供评测/自检用：按精确音节序列查词条（返回 (text, weight)，按权重降序）。
    fn ensure_char_max_weight(&self) -> &HashMap<char, u32> {
        self.char_max_weight.get_or_init(|| {
            let mut map: HashMap<char, u32> = HashMap::new();
            for node in 0..self.node_count() as u32 {
                let cnt = self.node_entry_count(node);
                for i in 0..cnt {
                    let e = self.node_entry(node, i);
                    // 单字 UTF-8 长度 2–4 字节，先快速过滤多字词条
                    if e.text_len < 2 || e.text_len > 4 {
                        continue;
                    }
                    let mut it = self.entry_text(e).chars();
                    let Some(ch) = it.next() else { continue };
                    if it.next().is_some() {
                        continue;
                    }
                    let slot = map.entry(ch).or_insert(0);
                    if e.weight > *slot {
                        *slot = e.weight;
                    }
                }
            }
            map
        })
    }

    /// 单字用户学习加成的读音缩放：多音字在权重较低的读音节点上只按比例拿一部分加成，
    /// 避免「和」这类高频字在罕见读音（huo）上靠学习加成压过该读音真正的常用字（或）。
    /// 非单字或权重未知时返回 1.0（全额）。
    pub fn char_boost_scale(&self, text: &str, weight: u32) -> f64 {
        let mut it = text.chars();
        let Some(ch) = it.next() else { return 1.0 };
        if it.next().is_some() {
            return 1.0;
        }
        match self.ensure_char_max_weight().get(&ch) {
            Some(&max) if max > 0 => (weight as f64 / max as f64).clamp(0.0, 1.0),
            _ => 1.0,
        }
    }

    pub fn lookup_exact(&self, syllables: &[u16]) -> Vec<(&str, u32)> {
        let mut node = self.root();
        for &s in syllables {
            match self.child_exact(node, s) {
                Some(n) => node = n,
                None => return Vec::new(),
            }
        }
        let count = self.node_entry_count(node);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let e = self.node_entry(node, i);
            out.push((self.entry_text(e), e.weight));
        }
        out
    }
}

/// ASCII 大小写不敏感比较（用于英文词条的 key 二分）。
fn cmp_ascii_ci(a: &[u8], b: &[u8]) -> Ordering {
    let n = a.len().min(b.len());
    for i in 0..n {
        let ca = a[i].to_ascii_lowercase();
        let cb = b[i].to_ascii_lowercase();
        if ca != cb {
            return ca.cmp(&cb);
        }
    }
    a.len().cmp(&b.len())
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
            bn.entries
                .sort_unstable_by(|a, b| b.weight.cmp(&a.weight).then_with(|| a.text.cmp(&b.text)));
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
        let bytes = encode_snapshot(&nodes, &children, &entries, &blob, &en, &bigrams);
        Lexicon::from_owned(bytes).expect("encoded lexicon layout is valid")
    }
}

fn encode_snapshot(
    nodes: &[NodeSpan],
    children: &[Child],
    entries: &[Entry],
    blob_base: &[u8],
    en: &[EnWord],
    bigrams: &[(u64, f32)],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        64 + nodes.len() * NODE_SIZE
            + children.len() * CHILD_SIZE
            + entries.len() * ENTRY_SIZE
            + blob_base.len()
            + en.len() * EN_SIZE
            + bigrams.len() * BIGRAM_SIZE,
    );
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&(syllable::SYLLABLES.len() as u32).to_le_bytes());
    for s in syllable::SYLLABLES {
        out.extend_from_slice(&(s.len() as u16).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
    out.extend_from_slice(&(nodes.len() as u32).to_le_bytes());
    for n in nodes {
        out.extend_from_slice(&n.child_start.to_le_bytes());
        out.extend_from_slice(&n.child_len.to_le_bytes());
        out.extend_from_slice(&n.entry_start.to_le_bytes());
        out.extend_from_slice(&n.entry_len.to_le_bytes());
    }
    out.extend_from_slice(&(children.len() as u32).to_le_bytes());
    for c in children {
        out.extend_from_slice(&c.syllable.to_le_bytes());
        out.extend_from_slice(&c.node.to_le_bytes());
    }
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for e in entries {
        out.extend_from_slice(&e.text_off.to_le_bytes());
        out.extend_from_slice(&e.text_len.to_le_bytes());
        out.extend_from_slice(&e.weight.to_le_bytes());
    }
    // 英文词条的文本追加到 blob 副本末尾
    let mut blob = blob_base.to_vec();
    let mut en_meta: Vec<u8> = Vec::with_capacity(en.len() * EN_SIZE);
    for w in en {
        let off = blob.len() as u32;
        blob.extend_from_slice(w.text.as_bytes());
        en_meta.extend_from_slice(&off.to_le_bytes());
        en_meta.extend_from_slice(&(w.text.len() as u16).to_le_bytes());
        en_meta.extend_from_slice(&w.weight.to_le_bytes());
    }
    out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
    out.extend_from_slice(&blob);
    out.extend_from_slice(&(en.len() as u32).to_le_bytes());
    out.extend_from_slice(&en_meta);
    out.extend_from_slice(&(bigrams.len() as u32).to_le_bytes());
    for (key, bonus) in bigrams {
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(&bonus.to_le_bytes());
    }
    out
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
        if self.pos.checked_add(n).map_or(true, |end| end > self.data.len()) {
            return Err(trunc());
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    /// 跳过 n 字节并返回跳过前的起始偏移。
    fn skip(&mut self, n: usize) -> io::Result<usize> {
        let start = self.pos;
        if start.checked_add(n).map_or(true, |end| end > self.data.len()) {
            return Err(trunc());
        }
        self.pos = start + n;
        Ok(start)
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(le16(self.take(2)?))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(le32(self.take(4)?))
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
