//! R-32 / E-01：内置输入方案数据（双拼映射）的加载、校验与编码转换。
//!
//! 方案数据以公开键位表为源（`data/schemes/*.txt`），经 `rstype-dict build-scheme`
//! 封装为带版本号与 CRC32 校验的 `.scheme` 文件，安装到
//! `/usr/share/rstype/schemes/`。核心只做声明式映射，不写具体方案分支；
//! 数据缺失或损坏时由调用方回退全拼，不影响核心其它功能。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::paths;
use crate::syllable;
use crate::traditional::crc32;

pub const SCHEME_MAGIC: &[u8; 4] = b"RSSP";
pub const SCHEME_FORMAT_VERSION: u32 = 1;
pub const KIND_SHUANGPIN: u32 = 1;
/// 预留：码表型方案（五笔等，WP-08 实现运行规则）。
pub const KIND_CODETABLE: u32 = 2;
const HEADER_LEN: usize = 20;

/// 内置方案清单（id, 显示名）。`full` 为默认全拼，没有数据文件。
pub const BUILTIN_SCHEMES: &[(&str, &str)] = &[
    ("natural", "自然码"),
    ("flypy", "小鹤双拼"),
    ("mspy", "微软双拼"),
    ("sogou", "搜狗双拼"),
    ("abc", "智能ABC"),
    ("ziguang", "紫光双拼"),
    ("jiajia", "拼音加加"),
];

/// 内置五笔 86 方案 id（码表型，独立数据文件，不在双拼映射清单中）。
pub const WUBI86_SCHEME_ID: &str = "wubi86";
/// 内置五笔 98 方案 id（码表型，独立数据文件）。
pub const WUBI98_SCHEME_ID: &str = "wubi98";
/// 内置码表型方案清单（id, 显示名）：五笔 86 / 五笔 98，各自独立用户词频。
pub const CODETABLE_SCHEMES: &[(&str, &str)] =
    &[(WUBI86_SCHEME_ID, "五笔86"), (WUBI98_SCHEME_ID, "五笔98")];

/// 是否为已知方案 id（含 `full`、双拼映射方案与内置码表型五笔方案）。
pub fn is_known_scheme_id(id: &str) -> bool {
    id == "full"
        || BUILTIN_SCHEMES.iter().any(|(sid, _)| *sid == id)
        || CODETABLE_SCHEMES.iter().any(|(sid, _)| *sid == id)
}

/// 双拼转换结果：全拼文本、各片段在其中的结束偏移、以及各片段对应的原始按键结束偏移。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemeConverted {
    pub pinyin: String,
    /// 每个转换出的片段（完整音节或末尾半成品）在 `pinyin` 中的结束字节偏移（含最后一个）。
    pub boundaries: Vec<usize>,
    /// 与 `boundaries` 一一对应的原始按键结束字节偏移。
    pub raw_bounds: Vec<usize>,
}

/// 已加载的输入方案（映射型双拼 / 码表型五笔等）。
#[derive(Clone, Debug)]
pub enum SchemeData {
    Mapping(Arc<ShuangpinScheme>),
    CodeTable(Arc<CodeTable>),
}

impl SchemeData {
    pub fn id(&self) -> &str {
        match self {
            SchemeData::Mapping(s) => s.id(),
            SchemeData::CodeTable(t) => t.id(),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            SchemeData::Mapping(s) => s.name(),
            SchemeData::CodeTable(t) => t.name(),
        }
    }

    pub fn is_mapping(&self) -> bool {
        matches!(self, SchemeData::Mapping(_))
    }

    pub fn is_codetable(&self) -> bool {
        matches!(self, SchemeData::CodeTable(_))
    }

    pub fn as_mapping(&self) -> Option<&Arc<ShuangpinScheme>> {
        match self {
            SchemeData::Mapping(s) => Some(s),
            SchemeData::CodeTable(_) => None,
        }
    }

    pub fn as_codetable(&self) -> Option<&Arc<CodeTable>> {
        match self {
            SchemeData::Mapping(_) => None,
            SchemeData::CodeTable(t) => Some(t),
        }
    }
}

/// 码表型方案的单条候选（同一编码下按权重降序排列）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeTableEntry {
    pub text: String,
    pub weight: u32,
}

/// 码表型方案数据（五笔 86 等）：声明式编码→候选表，不含具体方案分支。
#[derive(Debug)]
pub struct CodeTable {
    id: String,
    name: String,
    data_version: u32,
    /// 去重后的编码（升序），与 `groups` 一一对应。
    codes: Vec<String>,
    /// `codes[i]` 对应的 `entries` 范围 `[start, end)`。
    groups: Vec<(u32, u32)>,
    /// 全部条目：按编码升序、权重降序、文本升序排列。
    entries: Vec<CodeTableEntry>,
    /// 文本 → 首选全码（权重优先，其次更长、字典序），按文本升序。
    dict: Vec<(String, String)>,
    raw_len: usize,
}

struct CodeRecord {
    code: String,
    weight: u32,
    text: String,
}

impl CodeTable {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn data_version(&self) -> u32 {
        self.data_version
    }

    pub fn file_len(&self) -> usize {
        self.raw_len
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn code_count(&self) -> usize {
        self.codes.len()
    }

    fn build_from_records(mut records: Vec<CodeRecord>, id: String, name: String, data_version: u32, raw_len: usize) -> Result<Self, String> {
        if records.is_empty() {
            return Err("码表没有任何条目".to_string());
        }
        records.sort_by(|a, b| {
            a.code
                .as_bytes()
                .cmp(b.code.as_bytes())
                .then_with(|| b.weight.cmp(&a.weight))
                .then_with(|| a.text.cmp(&b.text))
        });
        let mut codes: Vec<String> = Vec::new();
        let mut groups: Vec<(u32, u32)> = Vec::new();
        let mut entries: Vec<CodeTableEntry> = Vec::with_capacity(records.len());
        for r in &records {
            if codes.last().map(|c| c.as_str()) != Some(r.code.as_str()) {
                codes.push(r.code.clone());
                groups.push((entries.len() as u32, entries.len() as u32));
            }
            entries.push(CodeTableEntry { text: r.text.clone(), weight: r.weight });
            if let Some(g) = groups.last_mut() {
                g.1 = entries.len() as u32;
            }
        }
        // 文本 → 首选编码：权重降序 → 编码更长优先 → 字典序
        let mut by_word: Vec<(&str, &str, u32)> = records
            .iter()
            .map(|r| (r.text.as_str(), r.code.as_str(), r.weight))
            .collect();
        by_word.sort_by(|a, b| {
            a.0.cmp(b.0)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| b.1.len().cmp(&a.1.len()))
                .then_with(|| a.1.cmp(b.1))
        });
        let mut dict: Vec<(String, String)> = Vec::new();
        for (text, code, _w) in by_word {
            if dict.last().map(|(w, _)| w.as_str()) != Some(text) {
                dict.push((text.to_string(), code.to_string()));
            }
        }
        Ok(Self { id, name, data_version, codes, groups, entries, dict, raw_len })
    }

    /// 解析码表二进制 payload（容器头已由 `from_bytes` 校验）。
    fn parse_payload(payload: &[u8], raw_len: usize) -> Result<Self, String> {
        let mut pos = 0usize;
        let read_u16 = |p: &mut usize| -> Result<u16, String> {
            if *p + 2 > payload.len() {
                return Err("码表数据过短".to_string());
            }
            let v = u16::from_le_bytes([payload[*p], payload[*p + 1]]);
            *p += 2;
            Ok(v)
        };
        let read_u32 = |p: &mut usize| -> Result<u32, String> {
            if *p + 4 > payload.len() {
                return Err("码表数据过短".to_string());
            }
            let v = u32::from_le_bytes([payload[*p], payload[*p + 1], payload[*p + 2], payload[*p + 3]]);
            *p += 4;
            Ok(v)
        };
        let read_bytes = |p: &mut usize, n: usize| -> Result<&[u8], String> {
            if *p + n > payload.len() {
                return Err("码表数据过短".to_string());
            }
            let s = &payload[*p..*p + n];
            *p += n;
            Ok(s)
        };
        let id_len = read_u16(&mut pos)? as usize;
        let id = std::str::from_utf8(read_bytes(&mut pos, id_len)?)
            .map_err(|_| "码表方案 id 不是有效 UTF-8".to_string())?
            .to_string();
        if id.is_empty()
            || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        {
            return Err(format!("非法方案 id: {id}"));
        }
        let name_len = read_u16(&mut pos)? as usize;
        let name = std::str::from_utf8(read_bytes(&mut pos, name_len)?)
            .map_err(|_| "码表方案名称不是有效 UTF-8".to_string())?
            .to_string();
        if name.is_empty() {
            return Err("方案名称不能为空".to_string());
        }
        let data_version = read_u32(&mut pos)?;
        if data_version == 0 {
            return Err("码表数据版本不能为 0".to_string());
        }
        let count = read_u32(&mut pos)? as usize;
        if count == 0 || count > 2_000_000 {
            return Err(format!("码表条目数异常: {count}"));
        }
        let mut records = Vec::with_capacity(count);
        for _ in 0..count {
            let code_len = *read_bytes(&mut pos, 1)?.first().unwrap() as usize;
            if !(1..=4).contains(&code_len) {
                return Err(format!("码表编码长度非法: {code_len}"));
            }
            let code_bytes = read_bytes(&mut pos, code_len)?;
            if !code_bytes.iter().all(|b| b.is_ascii_lowercase()) {
                return Err("码表编码含非法字符".to_string());
            }
            let code = std::str::from_utf8(code_bytes).unwrap().to_string();
            let weight = read_u32(&mut pos)?;
            let text_len = *read_bytes(&mut pos, 1)?.first().unwrap() as usize;
            if text_len == 0 {
                return Err("码表存在空条目".to_string());
            }
            let text = std::str::from_utf8(read_bytes(&mut pos, text_len)?)
                .map_err(|_| "码表词条不是有效 UTF-8".to_string())?
                .to_string();
            records.push(CodeRecord { code, weight, text });
        }
        if pos != payload.len() {
            return Err("码表数据长度不一致".to_string());
        }
        Self::build_from_records(records, id, name, data_version, raw_len)
    }

    /// 从二进制方案数据解析并校验（容器头 magic/版本/类型/长度/CRC32 + 码表内容）。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let (kind, payload) = parse_container(bytes)?;
        if kind != KIND_CODETABLE {
            return Err(format!("不支持的方案类型: {kind}"));
        }
        Self::parse_payload(payload, bytes.len())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("读取方案数据 {} 失败: {e}", path.display()))?;
        Self::from_bytes(&bytes).map_err(|e| format!("方案数据 {} 无效: {e}", path.display()))
    }

    /// 精确编码查询（候选已按权重降序排列）。
    pub fn lookup(&self, code: &str) -> &[CodeTableEntry] {
        match self.codes.binary_search_by(|c| c.as_str().cmp(code)) {
            Ok(i) => {
                let (s, e) = self.groups[i];
                &self.entries[s as usize..e as usize]
            }
            Err(_) => &[],
        }
    }

    /// 文本的首选全码（权重优先，其次更长、字典序）。
    pub fn word_code(&self, word: &str) -> Option<&str> {
        self.dict
            .binary_search_by(|(w, _)| w.as_str().cmp(word))
            .ok()
            .map(|i| self.dict[i].1.as_str())
    }

    /// 结构自检（编码组严格升序、范围合法、条目/词条非空、反查表有序）。
    pub fn validate(&self) -> Result<(), String> {
        if self.entries.is_empty() || self.codes.is_empty() || self.codes.len() != self.groups.len() {
            return Err("码表索引为空或长度不一致".to_string());
        }
        let mut prev_code: Option<&str> = None;
        let mut total = 0u32;
        for (i, code) in self.codes.iter().enumerate() {
            if code.is_empty() || code.len() > 4 || !code.bytes().all(|b| b.is_ascii_lowercase()) {
                return Err(format!("码表编码非法: {code}"));
            }
            if prev_code.is_some_and(|p| p >= code.as_str()) {
                return Err("码表编码未按升序排列".to_string());
            }
            prev_code = Some(code.as_str());
            let (s, e) = self.groups[i];
            if s != total || e <= s || e as usize > self.entries.len() {
                return Err(format!("码表分组范围非法: {code}"));
            }
            if self.entries[s as usize..e as usize].iter().any(|x| x.text.is_empty()) {
                return Err(format!("码表存在空词条: {code}"));
            }
            total = e;
        }
        if total as usize != self.entries.len() {
            return Err("码表分组未覆盖全部条目".to_string());
        }
        if self.dict.is_empty() {
            return Err("码表反查表为空".to_string());
        }
        let mut prev_word: Option<&str> = None;
        for (w, c) in &self.dict {
            if w.is_empty() || c.is_empty() {
                return Err("码表反查表存在空项".to_string());
            }
            if prev_word.is_some_and(|p| p >= w.as_str()) {
                return Err("码表反查表未按词条排序".to_string());
            }
            prev_word = Some(w.as_str());
        }
        Ok(())
    }

    /// 当前输入编码对某候选的余码（首选全码以 `typed` 为前缀且更长时返回剩余部分）。
    pub fn remaining_code(&self, word: &str, typed: &str) -> Option<&str> {
        let full = self.word_code(word)?;
        if full.len() > typed.len() && full.starts_with(typed) {
            Some(&full[typed.len()..])
        } else {
            None
        }
    }
}

/// 把码表数据封装为带容器头（magic/版本/类型/长度/CRC32）的 `.scheme` 二进制。
/// `rows` 为 `(文本, 编码, 权重)`；重复的 (编码, 文本) 保留最大权重。
pub fn build_codetable(
    id: &str,
    name: &str,
    data_version: u32,
    rows: &[(String, String, u64)],
) -> Result<Vec<u8>, String> {
    if id.is_empty()
        || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(format!("非法方案 id: {id}"));
    }
    if name.is_empty() {
        return Err("方案名称不能为空".to_string());
    }
    if data_version == 0 {
        return Err("码表数据版本不能为 0".to_string());
    }
    if id.len() > u16::MAX as usize || name.len() > u16::MAX as usize {
        return Err("方案 id/名称过长".to_string());
    }
    if rows.is_empty() {
        return Err("码表没有任何条目".to_string());
    }
    // 去重并确定性排序
    let mut map: HashMap<(String, String), u32> = HashMap::with_capacity(rows.len());
    for (text, code, weight) in rows {
        if text.is_empty() {
            return Err("码表存在空词条".to_string());
        }
        if text.len() > u8::MAX as usize {
            return Err(format!("词条过长: {text}"));
        }
        if code.is_empty() || code.len() > 4 || !code.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err(format!("非法编码: {code}（词条 {text}）"));
        }
        if *weight > u32::MAX as u64 {
            return Err(format!("权重越界: {weight}（词条 {text}）"));
        }
        let key = (code.clone(), text.clone());
        let w = *weight as u32;
        match map.get_mut(&key) {
            Some(old) if *old >= w => {}
            _ => {
                map.insert(key, w);
            }
        }
    }
    let mut records: Vec<CodeRecord> = map
        .into_iter()
        .map(|((code, text), weight)| CodeRecord { code, weight, text })
        .collect();
    records.sort_by(|a, b| {
        a.code
            .as_bytes()
            .cmp(b.code.as_bytes())
            .then_with(|| b.weight.cmp(&a.weight))
            .then_with(|| a.text.cmp(&b.text))
    });
    let mut payload = Vec::with_capacity(16 + records.len() * 15);
    payload.extend_from_slice(&(id.len() as u16).to_le_bytes());
    payload.extend_from_slice(id.as_bytes());
    payload.extend_from_slice(&(name.len() as u16).to_le_bytes());
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(&data_version.to_le_bytes());
    payload.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for r in &records {
        payload.push(r.code.len() as u8);
        payload.extend_from_slice(r.code.as_bytes());
        payload.extend_from_slice(&r.weight.to_le_bytes());
        payload.push(r.text.len() as u8);
        payload.extend_from_slice(r.text.as_bytes());
    }
    Ok(make_container(KIND_CODETABLE, &payload)?)
}

/// 单个双拼方案（映射型：声母键 + 韵母键，零声母固定编码）。
#[derive(Clone, Debug)]
pub struct ShuangpinScheme {
    id: String,
    name: String,
    data_version: u32,
    /// 单键半成品显示（声母键 → 完整声母；a/e/o 等零声母起始键 → 原字母）。
    single: HashMap<u8, String>,
    /// 两键编码表（索引 = 首键 idx * 27 + 次键 idx；idx: a..z=0..25，`;`=26）。
    codes: Vec<Option<&'static str>>,
    /// 音节 → 两键编码（用于自检/查询）。
    syl_codes: HashMap<&'static str, [u8; 2]>,
    raw_len: usize,
}

/// 键字符 → 索引：a..z = 0..25，`;` = 26。
fn key_idx(b: u8) -> Option<usize> {
    match b {
        b'a'..=b'z' => Some((b - b'a') as usize),
        b';' => Some(26),
        _ => None,
    }
}

fn is_initial(s: &str) -> bool {
    matches!(
        s,
        "b" | "p" | "m" | "f" | "d" | "t" | "n" | "l" | "g" | "k" | "h" | "j" | "q" | "x"
            | "zh" | "ch" | "sh" | "r" | "z" | "c" | "s" | "y" | "w"
    )
}

const ZERO_SYLLABLES: &[&str] = &["a", "ai", "an", "ang", "ao", "e", "ei", "en", "eng", "er", "o", "ou"];

fn split_syllable(s: &str) -> Option<(Option<&str>, &str)> {
    if ZERO_SYLLABLES.contains(&s) {
        return Some((None, s));
    }
    if s.starts_with("zh") || s.starts_with("ch") || s.starts_with("sh") {
        return Some((Some(&s[..2]), &s[2..]));
    }
    let mut it = s.char_indices();
    let (_, c) = it.next()?;
    if "bpmfdtnlgkhjqxrzcsyw".contains(c) && s.len() > 1 {
        Some((Some(&s[..1]), &s[1..]))
    } else {
        None
    }
}

impl ShuangpinScheme {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn data_version(&self) -> u32 {
        self.data_version
    }

    pub fn file_len(&self) -> usize {
        self.raw_len
    }

    /// 解析方案源文本（严格校验：字段/映射完整、键位合法、编码唯一或可确定首选）。
    pub fn parse_text(src: &str) -> Result<Self, String> {
        let mut id: Option<String> = None;
        let mut name: Option<String> = None;
        let mut kind: Option<String> = None;
        let mut version: Option<u32> = None;
        let mut initial_line: Option<&str> = None;
        let mut final_line: Option<&str> = None;
        let mut zero_line: Option<&str> = None;
        for (lineno, raw) in src.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                return Err(format!("第 {} 行格式错误（应为 key=value）", lineno + 1));
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "id" => {
                    if id.is_some() {
                        return Err("重复字段 id".to_string());
                    }
                    if v.is_empty()
                        || !v.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
                    {
                        return Err(format!("非法方案 id: {v}"));
                    }
                    id = Some(v.to_string());
                }
                "name" => {
                    if name.is_some() {
                        return Err("重复字段 name".to_string());
                    }
                    if v.is_empty() {
                        return Err("name 不能为空".to_string());
                    }
                    name = Some(v.to_string());
                }
                "kind" => {
                    if kind.is_some() {
                        return Err("重复字段 kind".to_string());
                    }
                    kind = Some(v.to_string());
                }
                "version" => {
                    if version.is_some() {
                        return Err("重复字段 version".to_string());
                    }
                    version = Some(v.parse::<u32>().map_err(|_| format!("非法 version: {v}"))?);
                }
                "initial" => {
                    if initial_line.is_some() {
                        return Err("重复字段 initial".to_string());
                    }
                    initial_line = Some(v);
                }
                "final" => {
                    if final_line.is_some() {
                        return Err("重复字段 final".to_string());
                    }
                    final_line = Some(v);
                }
                "zero" => {
                    if zero_line.is_some() {
                        return Err("重复字段 zero".to_string());
                    }
                    zero_line = Some(v);
                }
                other => return Err(format!("未知字段: {other}")),
            }
        }
        let id = id.ok_or("缺少字段 id")?;
        let name = name.ok_or("缺少字段 name")?;
        let kind = kind.ok_or("缺少字段 kind")?;
        if kind != "shuangpin" {
            return Err(format!("不支持的方案类型: {kind}"));
        }
        let data_version = version.ok_or("缺少字段 version")?;
        if data_version == 0 {
            return Err("version 不能为 0".to_string());
        }
        let initial_tokens = initial_line.ok_or("缺少字段 initial")?;
        let final_tokens = final_line.ok_or("缺少字段 final")?;
        let zero_tokens = zero_line.ok_or("缺少字段 zero")?;

        // 声母：完整声母 → 键
        let mut initial_key: HashMap<String, u8> = HashMap::new();
        for tok in initial_tokens.split_whitespace() {
            let Some((full, key)) = tok.split_once(':') else {
                return Err(format!("initial 条目格式错误: {tok}"));
            };
            if !is_initial(full) {
                return Err(format!("initial 含未知声母: {full}"));
            }
            let kb = key.as_bytes();
            if kb.len() != 1 || key_idx(kb[0]).is_none() {
                return Err(format!("initial 键非法: {key}"));
            }
            if initial_key.insert(full.to_string(), kb[0]).is_some() {
                return Err(format!("initial 重复声母: {full}"));
            }
        }
        for ini in [
            "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x", "zh", "ch",
            "sh", "r", "z", "c", "s", "y", "w",
        ] {
            if !initial_key.contains_key(ini) {
                return Err(format!("initial 缺少声母: {ini}"));
            }
        }
        let mut initial_by_key: HashMap<u8, String> = HashMap::new();
        for (full, &key) in &initial_key {
            if let Some(prev) = initial_by_key.insert(key, full.clone()) {
                return Err(format!("initial 键冲突: {key} 同时映射 {prev} 与 {full}"));
            }
        }

        // 韵母：完整韵母 → 键
        let mut final_key: HashMap<String, u8> = HashMap::new();
        for tok in final_tokens.split_whitespace() {
            let Some((fin, key)) = tok.split_once(':') else {
                return Err(format!("final 条目格式错误: {tok}"));
            };
            if fin.is_empty() || !fin.bytes().all(|b| b.is_ascii_lowercase()) {
                return Err(format!("final 非法韵母: {fin}"));
            }
            let kb = key.as_bytes();
            if kb.len() != 1 || key_idx(kb[0]).is_none() {
                return Err(format!("final 键非法: {key}"));
            }
            if final_key.insert(fin.to_string(), kb[0]).is_some() {
                return Err(format!("final 重复韵母: {fin}"));
            }
        }

        // 零声母音节：音节 → 固定两键编码
        let mut zero_code: HashMap<String, [u8; 2]> = HashMap::new();
        for tok in zero_tokens.split_whitespace() {
            let Some((syl, code)) = tok.split_once(':') else {
                return Err(format!("zero 条目格式错误: {tok}"));
            };
            if !ZERO_SYLLABLES.contains(&syl) {
                return Err(format!("zero 含非零声音节: {syl}"));
            }
            let cb = code.as_bytes();
            if cb.len() != 2 || key_idx(cb[0]).is_none() || key_idx(cb[1]).is_none() {
                return Err(format!("zero 编码必须为两个合法键: {code}"));
            }
            if zero_code.insert(syl.to_string(), [cb[0], cb[1]]).is_some() {
                return Err(format!("zero 重复音节: {syl}"));
            }
        }
        for z in ZERO_SYLLABLES {
            if !zero_code.contains_key(*z) {
                return Err(format!("zero 缺少音节: {z}"));
            }
        }

        // 生成全部 414 音节的编码表
        let mut codes: Vec<Option<&'static str>> = vec![None; 27 * 27];
        let mut syl_codes: HashMap<&'static str, [u8; 2]> = HashMap::new();
        for &s in syllable::SYLLABLES {
            let code = if let Some(c) = zero_code.get(s) {
                *c
            } else {
                let (ini, fin) = split_syllable(s).ok_or_else(|| format!("无法拆分音节: {s}"))?;
                let ini = ini.unwrap();
                let fkey = if matches!(ini, "j" | "q" | "x" | "y") && fin == "u" {
                    // j/q/x/y 后的 u 实际是 ü，按 ü 的韵母键编码
                    *final_key
                        .get("v")
                        .ok_or_else(|| format!("final 缺少韵母 v（ü）: {s}"))?
                } else {
                    *final_key
                        .get(fin)
                        .ok_or_else(|| format!("final 缺少韵母 {fin}（音节 {s}）"))?
                };
                let ikey = *initial_key
                    .get(ini)
                    .ok_or_else(|| format!("initial 缺少声母 {ini}（音节 {s}）"))?;
                [ikey, fkey]
            };
            let idx = key_idx(code[0]).unwrap() * 27 + key_idx(code[1]).unwrap();
            match codes[idx] {
                None => codes[idx] = Some(s),
                Some(prev) => {
                    // 同一编码对应多个音节时（各方案仅有 lo/luo 同码），取音节更长者作首选
                    if s.len() > prev.len() {
                        codes[idx] = Some(s);
                    }
                }
            }
            syl_codes.insert(s, code);
        }
        let mut single: HashMap<u8, String> = HashMap::new();
        for (&key, full) in &initial_by_key {
            single.insert(key, full.clone());
        }
        for &b in b"aeo" {
            single.entry(b).or_insert_with(|| (b as char).to_string());
        }

        Ok(Self {
            id,
            name,
            data_version,
            single,
            codes,
            syl_codes,
            raw_len: src.len(),
        })
    }

    fn lookup_pair(&self, first: u8, second: u8) -> Option<&'static str> {
        let a = key_idx(first)?;
        let b = key_idx(second)?;
        self.codes[a * 27 + b]
    }

    fn push_single(&self, out: &mut String, key: u8) {
        if let Some(s) = self.single.get(&key) {
            out.push_str(s);
        }
    }

    /// 查询某音节的方案编码（测试/工具用）。
    pub fn encode_syllable(&self, syl: &str) -> Option<String> {
        let code = self.syl_codes.get(syl)?;
        Some(format!("{}{}", code[0] as char, code[1] as char))
    }

    /// 覆盖的音节数量（应为 414）。
    pub fn syllable_count(&self) -> usize {
        self.syl_codes.len()
    }

    /// 两键编码解码为首选音节（测试/工具用）。
    pub fn decode_code(&self, code: &str) -> Option<&'static str> {
        let b = code.as_bytes();
        if b.len() != 2 {
            return None;
        }
        self.lookup_pair(b[0], b[1])
    }

    /// 把双拼原始按键串转换为全拼音节串，并记录音节边界与原始按键位置。
    ///
    /// 规则：每两个按键组成一个音节（末尾不足两键时按单键声母/零声母起始显示为半成品）；
    /// `'` 作为强制分隔符（不进入全拼文本）；无法组成合法组合的按键按单键显示兜底。
    pub fn convert(&self, raw: &str) -> SchemeConverted {
        let bytes = raw.as_bytes();
        let mut pinyin = String::with_capacity(raw.len() * 2);
        let mut boundaries: Vec<usize> = Vec::with_capacity(bytes.len() / 2 + 1);
        let mut raw_bounds: Vec<usize> = Vec::with_capacity(bytes.len() / 2 + 1);
        let mut pending: Option<(u8, usize)> = None; // (key, raw_end)
        let push_boundary = |pinyin: &String, boundaries: &mut Vec<usize>, raw_bounds: &mut Vec<usize>, raw_end: usize| {
            let p = pinyin.len();
            if boundaries.last().copied().unwrap_or(0) < p {
                boundaries.push(p);
                raw_bounds.push(raw_end);
            }
        };
        for (i, &orig) in bytes.iter().enumerate() {
            if orig == b'\'' {
                if let Some((k, end)) = pending.take() {
                    self.push_single(&mut pinyin, k);
                    push_boundary(&pinyin, &mut boundaries, &mut raw_bounds, end);
                }
                continue;
            }
            let key = orig.to_ascii_lowercase();
            if key_idx(key).is_none() {
                if let Some((k, end)) = pending.take() {
                    self.push_single(&mut pinyin, k);
                    push_boundary(&pinyin, &mut boundaries, &mut raw_bounds, end);
                }
                continue;
            }
            if let Some((first, _end)) = pending.take() {
                if let Some(syl) = self.lookup_pair(first, key) {
                    pinyin.push_str(syl);
                } else {
                    self.push_single(&mut pinyin, first);
                    self.push_single(&mut pinyin, key);
                }
                push_boundary(&pinyin, &mut boundaries, &mut raw_bounds, i + 1);
            } else {
                pending = Some((key, i + 1));
            }
        }
        if let Some((k, end)) = pending.take() {
            self.push_single(&mut pinyin, k);
            push_boundary(&pinyin, &mut boundaries, &mut raw_bounds, end);
        }
        SchemeConverted { pinyin, boundaries, raw_bounds }
    }
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn read_u32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

/// 解析并校验 `.scheme` 容器头：magic/格式版本/长度/CRC32，返回 (类型, payload)。
fn parse_container(bytes: &[u8]) -> Result<(u32, &[u8]), String> {
    if bytes.len() < HEADER_LEN {
        return Err("方案数据过短".to_string());
    }
    if &bytes[..4] != SCHEME_MAGIC {
        return Err("方案数据标识不匹配".to_string());
    }
    let version = read_u32(bytes, 4);
    if version != SCHEME_FORMAT_VERSION {
        return Err(format!("不支持的方案格式版本: {version}"));
    }
    let kind = read_u32(bytes, 8);
    let len = read_u32(bytes, 12) as usize;
    let crc = read_u32(bytes, 16);
    if bytes.len() != HEADER_LEN + len {
        return Err("方案数据长度不一致".to_string());
    }
    let payload = &bytes[HEADER_LEN..];
    if crc32(payload) != crc {
        return Err("方案数据校验失败（CRC32 不匹配）".to_string());
    }
    Ok((kind, payload))
}

fn make_container(kind: u32, payload: &[u8]) -> Result<Vec<u8>, String> {
    if payload.len() > u32::MAX as usize {
        return Err("方案数据过大".to_string());
    }
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(SCHEME_MAGIC);
    put_u32(&mut out, SCHEME_FORMAT_VERSION);
    put_u32(&mut out, kind);
    put_u32(&mut out, payload.len() as u32);
    put_u32(&mut out, crc32(payload));
    out.extend_from_slice(payload);
    Ok(out)
}

/// 把方案源文本封装为带 magic/版本/类型/长度/CRC32 的二进制数据。
pub fn build_scheme(src: &str) -> Result<Vec<u8>, String> {
    let _ = ShuangpinScheme::parse_text(src)?;
    make_container(KIND_SHUANGPIN, src.as_bytes())
}

impl ShuangpinScheme {
    /// 从二进制方案数据解析并校验（magic/版本/类型/长度/CRC32/映射内容）。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let (kind, payload) = parse_container(bytes)?;
        if kind != KIND_SHUANGPIN {
            return Err(format!("不支持的方案类型: {kind}"));
        }
        let src = std::str::from_utf8(payload).map_err(|_| "方案数据不是有效 UTF-8".to_string())?;
        let mut s = Self::parse_text(src)?;
        s.raw_len = bytes.len();
        Ok(s)
    }

    /// 从文件加载并校验方案数据。
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("读取方案数据 {} 失败: {e}", path.display()))?;
        Self::from_bytes(&bytes).map_err(|e| format!("方案数据 {} 无效: {e}", path.display()))
    }
}

/// 方案文件查找顺序：`RSTYPE_SCHEMES`（目录，独占）→ data_dir/schemes
/// → `/usr/share/rstype/schemes` → 用户数据目录 → `/usr/local/share/rstype/schemes`。
pub fn scheme_candidates(id: &str, data_dir: Option<&Path>) -> Vec<PathBuf> {
    if id.is_empty()
        || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Vec::new();
    }
    let file = format!("{id}.scheme");
    if let Some(dir) = std::env::var_os("RSTYPE_SCHEMES").filter(|v| !v.is_empty()) {
        return vec![PathBuf::from(dir).join(&file)];
    }
    let mut v = Vec::new();
    if let Some(d) = data_dir {
        v.push(d.join("schemes").join(&file));
    }
    v.push(PathBuf::from("/usr/share/rstype/schemes").join(&file));
    v.push(paths::data_dir().join("schemes").join(&file));
    v.push(PathBuf::from("/usr/local/share/rstype/schemes").join(&file));
    v
}

/// 按 id 与数据目录加载任意类型方案（映射型/码表型）；找不到、损坏、id 不一致或类型未知时
/// 返回带「已回退全拼」的错误信息（调用方回退全拼）。
pub fn load_scheme_any(id: &str, data_dir: Option<&Path>) -> Result<SchemeData, String> {
    if id == "full" {
        return Err("全拼为默认方案，无需加载方案数据".to_string());
    }
    let candidates = scheme_candidates(id, data_dir);
    if candidates.is_empty() {
        return Err(format!("未知输入方案: {id}（已回退全拼）"));
    }
    let mut last_err = format!("未找到输入方案数据 {id}.scheme（已回退全拼）");
    for p in candidates {
        if !p.exists() {
            continue;
        }
        let parsed: Result<SchemeData, String> = (|| {
            let bytes = fs::read(&p)
                .map_err(|e| format!("读取方案数据 {} 失败: {e}", p.display()))?;
            let (kind, _payload) = parse_container(&bytes)
                .map_err(|e| format!("方案数据 {} 无效: {e}", p.display()))?;
            let scheme = match kind {
                KIND_SHUANGPIN => SchemeData::Mapping(Arc::new(
                    ShuangpinScheme::from_bytes(&bytes)
                        .map_err(|e| format!("方案数据 {} 无效: {e}", p.display()))?,
                )),
                KIND_CODETABLE => SchemeData::CodeTable(Arc::new(
                    CodeTable::from_bytes(&bytes)
                        .map_err(|e| format!("方案数据 {} 无效: {e}", p.display()))?,
                )),
                other => {
                    return Err(format!(
                        "方案数据 {} 的类型不受支持: {other}",
                        p.display()
                    ));
                }
            };
            if scheme.id() != id {
                return Err(format!("方案数据 {} 的 id 与请求不一致", p.display()));
            }
            Ok(scheme)
        })();
        match parsed {
            Ok(s) => return Ok(s),
            Err(e) => last_err = format!("{e}（已回退全拼）"),
        }
    }
    Err(last_err)
}

/// 按 id 与数据目录加载映射型方案（双拼）；找不到/损坏/非映射型时返回错误（调用方回退全拼）。
pub fn load_scheme(id: &str, data_dir: Option<&Path>) -> Result<Arc<ShuangpinScheme>, String> {
    if id == "full" {
        return Err("全拼为默认方案，无需加载方案数据".to_string());
    }
    match load_scheme_any(id, data_dir)? {
        SchemeData::Mapping(s) => Ok(s),
        SchemeData::CodeTable(_) => Err(format!("方案 {id} 不是双拼映射方案（已回退全拼）")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    const NATURAL: &str = include_str!("../../../data/schemes/natural.txt");
    const FLYPY: &str = include_str!("../../../data/schemes/flypy.txt");
    const MSPY: &str = include_str!("../../../data/schemes/mspy.txt");
    const SOGOU: &str = include_str!("../../../data/schemes/sogou.txt");
    const ABC: &str = include_str!("../../../data/schemes/abc.txt");
    const ZIGUANG: &str = include_str!("../../../data/schemes/ziguang.txt");
    const JIAJIA: &str = include_str!("../../../data/schemes/jiajia.txt");

    #[test]
    fn all_builtin_schemes_parse_and_match_known_codes() {
        let cases: &[(&str, &str, &[(&str, &str)])] = &[
            (
                "natural",
                NATURAL,
                &[
                    ("zhong", "vs"), ("guo", "go"), ("ming", "my"), ("tian", "tm"),
                    ("shuang", "ud"), ("qu", "qv"), ("lv", "lv"), ("xue", "xt"),
                    ("ai", "ai"), ("an", "an"), ("ang", "ah"), ("er", "er"),
                    ("shui", "uv"), ("xian", "xm"), ("jun", "jp"), ("jue", "jt"),
                ],
            ),
            (
                "flypy",
                FLYPY,
                &[
                    ("zhong", "vs"), ("guo", "go"), ("ming", "mk"), ("tian", "tm"),
                    ("shuang", "ul"), ("qu", "qv"), ("lv", "lv"), ("xue", "xt"),
                    ("xiao", "xn"), ("shui", "uv"), ("ai", "ai"), ("er", "er"),
                ],
            ),
            (
                "mspy",
                MSPY,
                &[
                    ("zhong", "vs"), ("ming", "m;"), ("tian", "tm"), ("shuang", "ud"),
                    ("qu", "qy"), ("lv", "ly"), ("xue", "xt"), ("ai", "ol"),
                    ("an", "oj"), ("er", "or"), ("shui", "uv"),
                ],
            ),
            (
                "sogou",
                SOGOU,
                &[("ming", "m;"), ("qu", "qy"), ("lv", "ly"), ("ai", "ol"), ("shuang", "ud")],
            ),
            (
                "abc",
                ABC,
                &[
                    ("zhong", "as"), ("shuang", "vt"), ("ming", "my"), ("qu", "qv"),
                    ("shi", "vi"), ("xue", "xm"), ("ai", "ol"), ("er", "or"), ("xian", "xw"),
                ],
            ),
            (
                "jiajia",
                JIAJIA,
                &[
                    ("zhong", "vy"), ("shuang", "ih"), ("ming", "mq"), ("shi", "ii"),
                    ("xue", "xx"), ("ai", "as"), ("er", "eq"), ("xian", "xj"),
                ],
            ),
            (
                "ziguang",
                ZIGUANG,
                &[
                    ("zhong", "uh"), ("shuang", "ig"), ("ming", "m;"), ("qu", "qv"),
                    ("ai", "op"), ("er", "oj"), ("xue", "xn"), ("xian", "xf"),
                    ("shi", "ii"),
                ],
            ),
        ];
        for (id, src, samples) in cases {
            let s = ShuangpinScheme::parse_text(src).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(s.id(), *id);
            assert_eq!(s.syllable_count(), syllable::SYLLABLES.len());
            for (syl, code) in *samples {
                assert_eq!(
                    s.encode_syllable(syl).as_deref(),
                    Some(*code),
                    "{id}: {syl} 编码不符"
                );
                assert_eq!(s.decode_code(code), Some(*syl), "{id}: {code} 解码不符");
            }
            // 所有音节都能编码为两键且能解回同一首选音节
            for &syl in syllable::SYLLABLES {
                let code = s.encode_syllable(syl).unwrap_or_else(|| panic!("{id}: 缺少 {syl}"));
                assert_eq!(code.len(), 2);
                assert!(s.decode_code(&code).is_some(), "{id}: {syl} → {code} 无法解码");
            }
        }
    }

    #[test]
    fn convert_decodes_pairs_zero_trailing_and_apostrophe() {
        let s = ShuangpinScheme::parse_text(NATURAL).unwrap();
        let c = s.convert("vsgo");
        assert_eq!(c.pinyin, "zhongguo");
        assert_eq!(c.boundaries, vec![5, 8]);
        assert_eq!(c.raw_bounds, vec![2, 4]);

        // 零声母：ai / an / ang / er
        assert_eq!(s.convert("ai").pinyin, "ai");
        assert_eq!(s.convert("ah").pinyin, "ang");
        assert_eq!(s.convert("er").pinyin, "er");

        // 隔音符强制分隔，与按对分组一致
        let c = s.convert("vs'go");
        assert_eq!(c.pinyin, "zhongguo");
        assert_eq!(c.boundaries, vec![5, 8]);

        // 末尾半成品：单键 v → zh；vs + g → zhongg
        let c = s.convert("v");
        assert_eq!(c.pinyin, "zh");
        assert_eq!(c.boundaries, vec![2]);
        let c = s.convert("vsg");
        assert_eq!(c.pinyin, "zhongg");
        assert_eq!(c.boundaries, vec![5, 6]);
        assert_eq!(c.raw_bounds, vec![2, 3]);

        // 分号韵母（微软/搜狗/紫光）：m; → ming
        let ms = ShuangpinScheme::parse_text(MSPY).unwrap();
        assert_eq!(ms.convert("m;").pinyin, "ming");
        assert_eq!(ms.convert("m;").boundaries, vec![4]);
        // 无效按键组合不致崩溃，保持有界输出
        let bad = s.convert("zz;q");
        assert!(bad.pinyin.len() <= 8);
    }

    #[test]
    fn build_parse_and_reject_corruption() {
        let bytes = build_scheme(NATURAL).unwrap();
        let s = ShuangpinScheme::from_bytes(&bytes).unwrap();
        assert_eq!(s.id(), "natural");
        assert_eq!(s.name(), "自然码");
        assert_eq!(s.file_len(), bytes.len());
        assert_eq!(s.data_version(), 1);

        // 篡改 payload → CRC 失败
        let mut bad = bytes.clone();
        let n = bad.len();
        bad[n - 2] ^= 0x01;
        assert!(ShuangpinScheme::from_bytes(&bad).unwrap_err().contains("校验"));
        // 截断 / magic 错误 / 版本错误
        assert!(ShuangpinScheme::from_bytes(&bytes[..bytes.len() - 5]).is_err());
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(ShuangpinScheme::from_bytes(&bad_magic).is_err());
        let mut bad_ver = bytes.clone();
        bad_ver[4] = 9;
        assert!(ShuangpinScheme::from_bytes(&bad_ver).is_err());

        // 源文本校验
        assert!(ShuangpinScheme::parse_text("id=x\nunknown=1\n").is_err());
        let missing_zero = NATURAL.replace("zero=a:aa ai:ai an:an ang:ah ao:ao e:ee ei:ei en:en eng:eg er:er o:oo ou:ou", "zero=a:aa");
        assert!(ShuangpinScheme::parse_text(&missing_zero).unwrap_err().contains("zero"));
        let dup_key = NATURAL.replace("zh:v", "zh:i");
        assert!(ShuangpinScheme::parse_text(&dup_key).unwrap_err().contains("冲突"));
        assert!(ShuangpinScheme::parse_text("id=natural\nname=自然码\nkind=wubi\nversion=1\n").is_err());
    }

    #[test]
    fn scheme_ids_known_and_missing_returns_error() {
        let _env_lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(is_known_scheme_id("full"));
        assert!(is_known_scheme_id(WUBI86_SCHEME_ID));
        assert!(is_known_scheme_id(WUBI98_SCHEME_ID));
        assert!(!is_known_scheme_id("wubi99"));
        for &(id, _) in BUILTIN_SCHEMES {
            assert!(is_known_scheme_id(id));
        }
        assert!(!is_known_scheme_id("nope"));
        // 非法 id 不产生查找路径；不存在的显式数据目录返回错误而非 panic
        assert!(scheme_candidates("../x", None).is_empty());
        // 隔离方案查找目录，避免命中本机已安装的方案数据
        struct EnvGuard(Option<std::ffi::OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("RSTYPE_SCHEMES", v),
                    None => std::env::remove_var("RSTYPE_SCHEMES"),
                }
            }
        }
        let _env = EnvGuard(std::env::var_os("RSTYPE_SCHEMES"));
        std::env::set_var("RSTYPE_SCHEMES", "/nonexistent-rstype-schemes-dir");
        let err = load_scheme("natural", Some(Path::new("/nonexistent-rstype-data"))).unwrap_err();
        assert!(!err.is_empty());
        assert!(err.contains("回退全拼"));
        // full 不需要数据文件
        assert!(load_scheme("full", None).is_err());
        assert!(load_scheme("../x", None).is_err());
    }

    fn sample_codetable_rows() -> Vec<(String, String, u64)> {
        vec![
            ("一".to_string(), "g".to_string(), 100),
            ("好".to_string(), "vb".to_string(), 50),
            ("好".to_string(), "vbg".to_string(), 90),
            ("中国".to_string(), "khlg".to_string(), 80),
            ("工".to_string(), "a".to_string(), 10),
            ("工".to_string(), "aaa".to_string(), 60),
            ("工".to_string(), "aaaa".to_string(), 60),
        ]
    }

    #[test]
    fn codetable_build_parse_lookup_reverse_and_corruption() {
        let rows = sample_codetable_rows();
        let bytes = build_codetable("wubi86", "五笔86", 1, &rows).unwrap();
        let t = CodeTable::from_bytes(&bytes).unwrap();
        assert_eq!(t.id(), "wubi86");
        assert_eq!(t.name(), "五笔86");
        assert_eq!(t.data_version(), 1);
        assert_eq!(t.file_len(), bytes.len());
        assert_eq!(t.entry_count(), 7);
        assert_eq!(t.code_count(), 7);
        assert_eq!(t.lookup("g").len(), 1);
        assert_eq!(t.lookup("g")[0].text, "一");
        assert_eq!(t.lookup("g")[0].weight, 100);
        assert_eq!(t.lookup("vbg")[0].text, "好");
        assert_eq!(t.lookup("khlg")[0].text, "中国");
        assert!(t.lookup("x").is_empty());
        // 首选全码：权重优先，其次更长，再字典序
        assert_eq!(t.word_code("好"), Some("vbg"));
        assert_eq!(t.word_code("工"), Some("aaaa"));
        assert_eq!(t.word_code("一"), Some("g"));
        assert!(t.word_code("不存在").is_none());
        // 余码
        assert_eq!(t.remaining_code("好", "vb"), Some("g"));
        assert_eq!(t.remaining_code("好", "vbg"), None);
        assert_eq!(t.remaining_code("工", "a"), Some("aaa"));
        assert_eq!(t.remaining_code("一", "g"), None);
        assert_eq!(t.remaining_code("中国", "kh"), Some("lg"));

        // 重复 (编码, 词条) 保留最大权重
        let dup = vec![
            ("一".to_string(), "g".to_string(), 100),
            ("一".to_string(), "g".to_string(), 200),
        ];
        let dt = CodeTable::from_bytes(&build_codetable("t", "测试", 1, &dup).unwrap()).unwrap();
        assert_eq!(dt.entry_count(), 1);
        assert_eq!(dt.lookup("g")[0].weight, 200);

        // 容器/类型/校验损坏拒绝
        assert!(CodeTable::from_bytes(&build_scheme(NATURAL).unwrap()).is_err());
        assert!(ShuangpinScheme::from_bytes(&bytes).is_err());
        let mut bad = bytes.clone();
        let n = bad.len();
        bad[n - 2] ^= 0x01;
        assert!(CodeTable::from_bytes(&bad).unwrap_err().contains("校验"));
        assert!(CodeTable::from_bytes(&bytes[..bytes.len() - 3]).is_err());
        // 非法构建输入
        let row = |t: &str, c: &str, w: u64| (t.to_string(), c.to_string(), w);
        assert!(build_codetable("", "名", 1, &rows).is_err());
        assert!(build_codetable("id", "", 1, &rows).is_err());
        assert!(build_codetable("id", "名", 0, &rows).is_err());
        assert!(build_codetable("id", "名", 1, &[]).is_err());
        assert!(build_codetable("id", "名", 1, &[row("", "a", 1)]).is_err());
        assert!(build_codetable("id", "名", 1, &[row("字", "", 1)]).is_err());
        assert!(build_codetable("id", "名", 1, &[row("字", "abcde", 1)]).is_err());
        assert!(build_codetable("id", "名", 1, &[row("字", "A", 1)]).is_err());
        assert!(build_codetable("id", "名", 1, &[row("字", "a", u32::MAX as u64 + 1)]).is_err());
        // 篡改 payload 内容（重建正确长度/CRC 后仍应被内容校验拒绝：非法 UTF-8 词条）
        let raw = build_codetable("w", "五", 1, &[row("一", "g", 1)]).unwrap();
        let mut bad_payload = raw[HEADER_LEN..].to_vec();
        let last = bad_payload.len() - 1;
        bad_payload[last] = 0xff;
        let mut rebuilt = Vec::new();
        rebuilt.extend_from_slice(SCHEME_MAGIC);
        rebuilt.extend_from_slice(&SCHEME_FORMAT_VERSION.to_le_bytes());
        rebuilt.extend_from_slice(&KIND_CODETABLE.to_le_bytes());
        rebuilt.extend_from_slice(&(bad_payload.len() as u32).to_le_bytes());
        rebuilt.extend_from_slice(&crc32(&bad_payload).to_le_bytes());
        rebuilt.extend_from_slice(&bad_payload);
        assert!(CodeTable::from_bytes(&rebuilt).is_err());
    }

    #[test]
    fn load_scheme_any_supports_mapping_and_codetable() {
        let _env_lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("rstype-scheme-load-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("natural.scheme"), build_scheme(NATURAL).unwrap()).unwrap();
        fs::write(
            dir.join("wubi86.scheme"),
            build_codetable("wubi86", "五笔86", 1, &sample_codetable_rows()).unwrap(),
        )
        .unwrap();
        struct EnvGuard(Option<std::ffi::OsString>);
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("RSTYPE_SCHEMES", v),
                    None => std::env::remove_var("RSTYPE_SCHEMES"),
                }
            }
        }
        let _env = EnvGuard(std::env::var_os("RSTYPE_SCHEMES"));
        std::env::set_var("RSTYPE_SCHEMES", &dir);
        let m = load_scheme_any("natural", None).unwrap();
        assert!(m.is_mapping());
        assert_eq!(m.name(), "自然码");
        let c = load_scheme_any("wubi86", None).unwrap();
        assert!(c.is_codetable());
        assert_eq!(c.id(), "wubi86");
        assert_eq!(c.as_codetable().unwrap().lookup("khlg")[0].text, "中国");
        assert!(load_scheme("wubi86", None).is_err());
        assert!(load_scheme_any("missing", None).unwrap_err().contains("回退全拼"));
        let _ = fs::remove_dir_all(&dir);
    }
}
