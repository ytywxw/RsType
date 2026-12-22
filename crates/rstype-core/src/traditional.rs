//! R-12 繁体输出：OpenCC 简→繁（s2t）映射表的紧凑二进制格式、加载与转换。
//!
//! 数据来源：OpenCC `STCharacters.txt` / `STPhrases.txt`（Apache-2.0，许可声明见
//! `THIRD_PARTY_NOTICES.md`），由 `rstype-dict build-trad` 生成 `trad.bin`。
//! 本模块只做进程内查表转换，不联网、不依赖第三方库；表缺失或损坏时调用方回退简体输出。
//!
//! 文件格式（小端）：
//! - 头部 44 字节：magic `RSTRAD01`(8) + version u32(=1) + flags u32(0)
//!   + char_count u32 + phrase_count u32 + chars_off u32 + phrases_off u32
//!   + blob_off u32 + blob_len u32 + crc32 u32（校验头部之后的全部字节）；
//! - 字表：每项 12 字节 `cp:u32 + out_off:u32 + out_len:u16 + reserved:u16`，按码点升序；
//! - 词组表：每项 12 字节 `src_off:u32 + out_off:u32 + src_len:u16 + out_len:u16`，按源串字节升序；
//! - 字符串池：字表/词组表引用的 UTF-8 字节（偏移相对字符串池起点）。

use std::fs;
use std::path::{Path, PathBuf};

use crate::paths;

pub const MAGIC: &[u8; 8] = b"RSTRAD01";
pub const VERSION: u32 = 1;
const HEADER_LEN: usize = 44;
const CHAR_ENTRY_LEN: usize = 12;
const PHRASE_ENTRY_LEN: usize = 12;

/// 繁体输出映射表（解析后的只读视图）。
#[derive(Clone, Debug)]
pub struct TradTable {
    blob: Vec<u8>,
    chars: Vec<CharEntry>,
    phrases: Vec<PhraseEntry>,
    max_phrase_len: usize,
    version: u32,
    file_len: usize,
}

#[derive(Clone, Copy, Debug)]
struct CharEntry {
    cp: u32,
    out_off: u32,
    out_len: u16,
}

#[derive(Clone, Copy, Debug)]
struct PhraseEntry {
    src_off: u32,
    out_off: u32,
    src_len: u16,
    out_len: u16,
}

fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

impl TradTable {
    /// 从文件加载并校验映射表。
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        Self::parse(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// 解析并校验 `trad.bin` 字节内容（格式错误、校验失败、乱序都返回错误）。
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < HEADER_LEN {
            return Err("文件过短".to_string());
        }
        if &bytes[0..8] != MAGIC {
            return Err("格式标识不匹配".to_string());
        }
        let version = read_u32(bytes, 8);
        if version != VERSION {
            return Err(format!("不支持的版本 {version}（期望 {VERSION}）"));
        }
        let flags = read_u32(bytes, 12);
        if flags != 0 {
            return Err(format!("不支持的标志位 {flags}"));
        }
        let char_count = read_u32(bytes, 16) as usize;
        let phrase_count = read_u32(bytes, 20) as usize;
        let chars_off = read_u32(bytes, 24) as usize;
        let phrases_off = read_u32(bytes, 28) as usize;
        let blob_off = read_u32(bytes, 32) as usize;
        let blob_len = read_u32(bytes, 36) as usize;
        let want_crc = read_u32(bytes, 40);
        if bytes.len() < HEADER_LEN + blob_len
            || chars_off != HEADER_LEN
            || phrases_off < chars_off
            || blob_off < phrases_off
        {
            return Err("段落偏移非法".to_string());
        }
        let chars_end = char_count
            .checked_mul(CHAR_ENTRY_LEN)
            .and_then(|n| chars_off.checked_add(n))
            .ok_or_else(|| "字表长度溢出".to_string())?;
        let phrases_end = phrase_count
            .checked_mul(PHRASE_ENTRY_LEN)
            .and_then(|n| phrases_off.checked_add(n))
            .ok_or_else(|| "词组表长度溢出".to_string())?;
        if chars_end != phrases_off || phrases_end != blob_off || blob_off + blob_len != bytes.len() {
            return Err("段落长度不一致".to_string());
        }
        let got_crc = crc32(&bytes[HEADER_LEN..]);
        if got_crc != want_crc {
            return Err(format!("校验失败（期望 {want_crc:08x}，实际 {got_crc:08x}）"));
        }
        let blob = bytes[blob_off..].to_vec();
        let mut chars = Vec::with_capacity(char_count);
        let mut prev_cp: Option<u32> = None;
        for i in 0..char_count {
            let o = chars_off + i * CHAR_ENTRY_LEN;
            let cp = read_u32(bytes, o);
            let out_off = read_u32(bytes, o + 4);
            let out_len = read_u16(bytes, o + 8);
            let reserved = read_u16(bytes, o + 10);
            if reserved != 0 {
                return Err(format!("字表第 {i} 项保留位非零"));
            }
            if prev_cp.is_some_and(|p| cp <= p) {
                return Err(format!("字表第 {i} 项未按码点升序"));
            }
            prev_cp = Some(cp);
            if char::from_u32(cp).is_none() {
                return Err(format!("字表第 {i} 项码点非法"));
            }
            let out = slice_blob(&blob, out_off, out_len as usize)
                .ok_or_else(|| format!("字表第 {i} 项输出越界"))?;
            std::str::from_utf8(out).map_err(|_| format!("字表第 {i} 项输出不是 UTF-8"))?;
            chars.push(CharEntry { cp, out_off, out_len });
        }
        let mut phrases = Vec::with_capacity(phrase_count);
        let mut prev_src: Option<&[u8]> = None;
        let mut max_phrase_len = 0usize;
        for i in 0..phrase_count {
            let o = phrases_off + i * PHRASE_ENTRY_LEN;
            let src_off = read_u32(bytes, o);
            let out_off = read_u32(bytes, o + 4);
            let src_len = read_u16(bytes, o + 8);
            let out_len = read_u16(bytes, o + 10);
            let src = slice_blob(&blob, src_off, src_len as usize)
                .ok_or_else(|| format!("词组表第 {i} 项源串越界"))?;
            if src_len == 0 || std::str::from_utf8(src).is_err() {
                return Err(format!("词组表第 {i} 项源串非法"));
            }
            if let Some(prev) = prev_src {
                if src <= prev {
                    return Err(format!("词组表第 {i} 项未按源串升序或重复"));
                }
            }
            prev_src = Some(src);
            let out = slice_blob(&blob, out_off, out_len as usize)
                .ok_or_else(|| format!("词组表第 {i} 项输出越界"))?;
            if std::str::from_utf8(out).is_err() {
                return Err(format!("词组表第 {i} 项输出不是 UTF-8"));
            }
            max_phrase_len = max_phrase_len.max(src_len as usize);
            phrases.push(PhraseEntry { src_off, out_off, src_len, out_len });
        }
        Ok(Self { blob, chars, phrases, max_phrase_len, version, file_len: bytes.len() })
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn file_len(&self) -> usize {
        self.file_len
    }

    pub fn char_count(&self) -> usize {
        self.chars.len()
    }

    pub fn phrase_count(&self) -> usize {
        self.phrases.len()
    }

    fn char_out(&self, cp: u32) -> Option<&str> {
        let idx = self.chars.binary_search_by_key(&cp, |e| e.cp).ok()?;
        let e = self.chars[idx];
        std::str::from_utf8(slice_blob(&self.blob, e.out_off, e.out_len as usize)?).ok()
    }

    fn phrase_out(&self, src: &[u8]) -> Option<&str> {
        let idx = self
            .phrases
            .binary_search_by(|e| {
                let s = slice_blob(&self.blob, e.src_off, e.src_len as usize).unwrap_or(&[]);
                s.cmp(src)
            })
            .ok()?;
        let e = self.phrases[idx];
        std::str::from_utf8(slice_blob(&self.blob, e.out_off, e.out_len as usize)?).ok()
    }

    /// 简→繁转换：优先按最长词组匹配，其余字符按字表映射（未收录字符原样保留）。
    pub fn convert(&self, input: &str) -> String {
        if input.is_empty() || (self.chars.is_empty() && self.phrases.is_empty()) {
            return input.to_string();
        }
        let mut out = String::with_capacity(input.len());
        let mut pos = 0usize;
        while pos < input.len() {
            let rest = &input[pos..];
            let mut matched = false;
            if !self.phrases.is_empty() && self.max_phrase_len > 0 {
                // 按字符边界收集不超过最长词组字节数的候选长度（从长到短尝试）。
                let mut ends: Vec<usize> = Vec::new();
                for (off, ch) in rest.char_indices() {
                    let end = off + ch.len_utf8();
                    if end > self.max_phrase_len {
                        break;
                    }
                    ends.push(end);
                }
                for &end in ends.iter().rev() {
                    if let Some(mapped) = self.phrase_out(&rest.as_bytes()[..end]) {
                        out.push_str(mapped);
                        pos += end;
                        matched = true;
                        break;
                    }
                }
            }
            if matched {
                continue;
            }
            let ch = rest.chars().next().unwrap();
            match self.char_out(ch as u32) {
                Some(mapped) => out.push_str(mapped),
                None => out.push(ch),
            }
            pos += ch.len_utf8();
        }
        out
    }
}

fn slice_blob(blob: &[u8], off: u32, len: usize) -> Option<&[u8]> {
    let start = off as usize;
    let end = start.checked_add(len)?;
    blob.get(start..end)
}

/// 用字表与词组对构建 `trad.bin` 字节内容（输入可为任意顺序；重复源串保留首次出现，空项报错）。
pub fn build_trad_table(chars: &[(String, String)], phrases: &[(String, String)]) -> Result<Vec<u8>, String> {
    let mut char_map: Vec<(u32, String)> = Vec::with_capacity(chars.len());
    for (src, out) in chars {
        let mut it = src.chars();
        let ch = it.next().ok_or_else(|| "字表存在空源字".to_string())?;
        if it.next().is_some() {
            return Err(format!("字表源项必须为单字: {src:?}"));
        }
        if out.is_empty() {
            return Err(format!("字表输出为空: {src:?}"));
        }
        char_map.push((ch as u32, out.clone()));
    }
    char_map.sort_by_key(|(cp, _)| *cp);
    char_map.dedup_by_key(|(cp, _)| *cp);

    let mut phrase_map: Vec<(&str, &str)> = Vec::with_capacity(phrases.len());
    for (src, out) in phrases {
        if src.is_empty() || out.is_empty() {
            return Err(format!("词组源串或输出为空: {src:?} => {out:?}"));
        }
        if src.len() > u16::MAX as usize || out.len() > u16::MAX as usize {
            return Err(format!("词组过长: {src:?}"));
        }
        phrase_map.push((src.as_str(), out.as_str()));
    }
    phrase_map.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    phrase_map.dedup_by(|a, b| a.0 == b.0);

    let mut blob: Vec<u8> = Vec::new();
    let chars_off = HEADER_LEN;
    let phrases_off = chars_off + char_map.len() * CHAR_ENTRY_LEN;
    let blob_off = phrases_off + phrase_map.len() * PHRASE_ENTRY_LEN;

    let mut char_table = Vec::with_capacity(char_map.len() * CHAR_ENTRY_LEN);
    for (cp, out) in &char_map {
        let off = blob.len() as u32;
        blob.extend_from_slice(out.as_bytes());
        char_table.extend_from_slice(&cp.to_le_bytes());
        char_table.extend_from_slice(&off.to_le_bytes());
        char_table.extend_from_slice(&(out.len() as u16).to_le_bytes());
        char_table.extend_from_slice(&0u16.to_le_bytes());
    }
    let mut phrase_table = Vec::with_capacity(phrase_map.len() * PHRASE_ENTRY_LEN);
    for (src, out) in &phrase_map {
        let src_off = blob.len() as u32;
        blob.extend_from_slice(src.as_bytes());
        let out_off = blob.len() as u32;
        blob.extend_from_slice(out.as_bytes());
        phrase_table.extend_from_slice(&src_off.to_le_bytes());
        phrase_table.extend_from_slice(&out_off.to_le_bytes());
        phrase_table.extend_from_slice(&(src.len() as u16).to_le_bytes());
        phrase_table.extend_from_slice(&(out.len() as u16).to_le_bytes());
    }

    let mut out = Vec::with_capacity(blob_off + blob.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(char_map.len() as u32).to_le_bytes());
    out.extend_from_slice(&(phrase_map.len() as u32).to_le_bytes());
    out.extend_from_slice(&(chars_off as u32).to_le_bytes());
    out.extend_from_slice(&(phrases_off as u32).to_le_bytes());
    out.extend_from_slice(&(blob_off as u32).to_le_bytes());
    out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
    let crc = crc32(&[char_table.as_slice(), phrase_table.as_slice(), blob.as_slice()].concat());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&char_table);
    out.extend_from_slice(&phrase_table);
    out.extend_from_slice(&blob);
    Ok(out)
}

/// 解析 OpenCC 字表/词表文本（`源<TAB>候选1 候选2...`，取首个候选），返回 `(chars, phrases)`。
/// `STCharacters.txt` 得到字表；`STPhrases.txt` 得到词组表（两者格式相同，按源串字数区分：
/// 单字并入字表、多字并入词组表）。忽略空行与 `#` 注释行。
pub fn parse_opencc_text(text: &str) -> (Vec<(String, String)>, Vec<(String, String)>) {
    let mut chars = Vec::new();
    let mut phrases = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((src, rest)) = line.split_once('\t') else { continue };
        let Some(first) = rest.split(' ').find(|s| !s.is_empty()) else { continue };
        if src.is_empty() || first.is_empty() {
            continue;
        }
        if src.chars().count() == 1 {
            chars.push((src.to_string(), first.to_string()));
        } else {
            phrases.push((src.to_string(), first.to_string()));
        }
    }
    (chars, phrases)
}

/// 映射表候选路径：`RSTYPE_TRAD` 设置时仅使用该路径；否则 data_dir（若有）→ 系统安装目录 →
/// 用户数据目录 → `/usr/local/share/rstype`。
pub fn trad_candidates(data_dir: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = std::env::var_os("RSTYPE_TRAD").filter(|v| !v.is_empty()) {
        return vec![PathBuf::from(p)];
    }
    let mut v = Vec::new();
    if let Some(d) = data_dir {
        v.push(d.join("trad.bin"));
    }
    v.push(PathBuf::from("/usr/share/rstype/trad.bin"));
    v.push(paths::data_dir().join("trad.bin"));
    v.push(PathBuf::from("/usr/local/share/rstype/trad.bin"));
    v
}

/// 按候选路径加载第一个存在的映射表；找不到或全部损坏时返回错误（调用方回退简体）。
pub fn load_trad_default(data_dir: Option<&Path>) -> Result<TradTable, String> {
    let mut last_err = "未找到 trad.bin（繁体映射数据缺失）".to_string();
    for p in trad_candidates(data_dir) {
        if p.exists() {
            match TradTable::load(&p) {
                Ok(t) => return Ok(t),
                Err(e) => last_err = e,
            }
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_table() -> TradTable {
        let bytes = build_trad_table(
            &[
                ("国".to_string(), "國".to_string()),
                ("发".to_string(), "發".to_string()),
                ("后".to_string(), "後".to_string()),
                ("学".to_string(), "學".to_string()),
            ],
            &[
                ("中国".to_string(), "中國".to_string()),
                ("头发".to_string(), "頭髮".to_string()),
                ("开发".to_string(), "開發".to_string()),
            ],
        )
        .unwrap();
        TradTable::parse(&bytes).unwrap()
    }

    #[test]
    fn convert_phrases_chars_and_fallback() {
        let t = sample_table();
        assert_eq!(t.char_count(), 4);
        assert_eq!(t.phrase_count(), 3);
        assert_eq!(t.convert("中国"), "中國");
        // 最长词组匹配优先：头发→頭髮，而非 头+发→头发 的逐字映射
        assert_eq!(t.convert("头发"), "頭髮");
        assert_eq!(t.convert("开发"), "開發");
        assert_eq!(t.convert("中国头发"), "中國頭髮");
        // 未收录字原样保留；ASCII/标点/emoji 不变
        assert_eq!(t.convert("中国 ABC 123，😀"), "中國 ABC 123，😀");
        assert_eq!(t.convert(""), "");
        // 版本与文件大小可查询
        assert_eq!(t.version(), VERSION);
        assert!(t.file_len() > HEADER_LEN);
    }

    #[test]
    fn parse_rejects_corruption_and_bad_order() {
        let bytes = build_trad_table(
            &[("国".to_string(), "國".to_string())],
            &[("中国".to_string(), "中國".to_string())],
        )
        .unwrap();
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() ^= 0x01;
        assert!(TradTable::parse(&bad).is_err(), "内容篡改应被校验拒绝");
        assert!(TradTable::parse(&bytes[..10]).is_err(), "截断文件应被拒绝");
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(TradTable::parse(&bad_magic).is_err());
        // 重复/乱序源串在构建时被去重排序，解析仍成功
        let dup = build_trad_table(
            &[("国".to_string(), "國".to_string())],
            &[
                ("开发".to_string(), "開發".to_string()),
                ("中国".to_string(), "中國".to_string()),
                ("开发".to_string(), "開發".to_string()),
            ],
        )
        .unwrap();
        let t = TradTable::parse(&dup).unwrap();
        assert_eq!(t.phrase_count(), 2);
        assert_eq!(t.convert("开发中国"), "開發中國");
    }

    #[test]
    fn opencc_text_parsing_takes_first_candidate() {
        let (chars, phrases) = parse_opencc_text(
            "国\t國 国\n发\t發 髮\n# 注释\n\n中国\t中國\n一动不动\t一动不动 一动不动\n",
        );
        assert_eq!(chars, vec![("国".to_string(), "國".to_string()), ("发".to_string(), "發".to_string())]);
        assert_eq!(phrases.len(), 2);
        assert_eq!(phrases[0], ("中国".to_string(), "中國".to_string()));
        assert_eq!(phrases[1], ("一动不动".to_string(), "一动不动".to_string()));
    }
}
