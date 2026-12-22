//! R-83 字库 `glyph.bin`：笔画序列、部件拆字与常用度排名（供 `u` 模式使用）。
//!
//! 数据来源与许可（详见 `THIRD_PARTY_NOTICES.md`）：
//! - 字表：通用规范汉字表 8105 字（`togscc`，MIT）；
//! - 笔顺：`chinese-character-strokes`（ISC）为主，缺失的扩展区字用 Conway Stroke Data
//!   （CC-BY-4.0）补齐；
//! - 拆字：`hanzi_chaizi`（Apache-2.0）；
//! - 常用度：Conway `ranking-simplified.txt`（公有领域）。
//!
//! 文件格式（小端，扁平偏移、可直接 mmap）：
//! ```text
//! header 32 字节：
//!   magic: [u8;4] = "RSGL"
//!   version: u32 = 1
//!   flags: u32 = 0
//!   count: u32
//!   strokes_off: u32        // 笔画池起始
//!   comps_off: u32          // 部件池起始
//!   total_len: u32          // 文件总长
//!   crc32: u32              // 校验 32 字节之后的全部字节
//! entries: [cp:u32, strokes_off:u32, strokes_len:u16, comps_off:u32,
//!           comp_count:u8, reserved:u8, rank:u32] * count   (20 字节/项，按 cp 升序)
//! strokes 池：每字一条 ASCII 数字序列（'1'=横 '2'=竖 '3'=撇 '4'=捺/点 '5'=折）
//! comps 池：每部件一个 u32 码点（2–4 个部件，顺序即拆字顺序）
//! ```
//! 笔画/部件偏移相对各自池起点；`rank` 为常用度排名（1 最常用，0 表示未排名）。

use std::fs;
use std::path::{Path, PathBuf};

use crate::paths;
use crate::traditional::crc32;

pub const MAGIC: &[u8; 4] = b"RSGL";
pub const VERSION: u32 = 1;
const HEADER_LEN: usize = 32;
const ENTRY_LEN: usize = 20;
const MAX_COMPS: usize = 4;
const MAX_STROKES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphEntry {
    pub ch: char,
    strokes_off: u32,
    pub strokes_len: u16,
    comps_off: u32,
    pub comp_count: u8,
    pub rank: u32,
}

/// 解析后的字库数据（文件字节 + 索引表）。
#[derive(Clone, Debug)]
pub struct GlyphData {
    bytes: Vec<u8>,
    entries: Vec<GlyphEntry>,
    strokes_off: usize,
    comps_off: usize,
    version: u32,
}

/// 构建 `glyph.bin` 用的一条记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphBuildEntry {
    pub ch: char,
    /// 笔画序列，每字符为 `'1'`..`'5'`（1 横 2 竖 3 撇 4 捺/点 5 折）。
    pub strokes: String,
    /// 部件（2–4 个；空表示无拆字数据）。
    pub comps: Vec<char>,
    /// 常用度排名（1 起，0 未排名）。
    pub rank: u32,
}

fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

impl GlyphData {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        Self::parse(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < HEADER_LEN {
            return Err("文件过短".to_string());
        }
        if &bytes[0..4] != MAGIC {
            return Err("格式标识不匹配".to_string());
        }
        let version = read_u32(bytes, 4);
        if version != VERSION {
            return Err(format!("不支持的版本 {version}（期望 {VERSION}）"));
        }
        let flags = read_u32(bytes, 8);
        if flags != 0 {
            return Err(format!("不支持的标志位 {flags}"));
        }
        let count = read_u32(bytes, 12) as usize;
        let strokes_off = read_u32(bytes, 16) as usize;
        let comps_off = read_u32(bytes, 20) as usize;
        let total_len = read_u32(bytes, 24) as usize;
        let want_crc = read_u32(bytes, 28);
        if total_len != bytes.len() {
            return Err(format!("文件长度不符（头部 {total_len}，实际 {}）", bytes.len()));
        }
        let entries_end = HEADER_LEN
            .checked_add(count.checked_mul(ENTRY_LEN).ok_or_else(|| "条目数溢出".to_string())?)
            .ok_or_else(|| "条目区溢出".to_string())?;
        if entries_end > bytes.len() || strokes_off < entries_end || comps_off < strokes_off || comps_off > bytes.len() {
            return Err("分段偏移非法".to_string());
        }
        let got_crc = crc32(&bytes[HEADER_LEN..]);
        if got_crc != want_crc {
            return Err(format!("校验失败（期望 {want_crc:08x}，实际 {got_crc:08x}）"));
        }
        let stroke_pool = &bytes[strokes_off..comps_off];
        let comp_pool = &bytes[comps_off..];
        let mut entries = Vec::with_capacity(count);
        let mut prev_cp: Option<u32> = None;
        for i in 0..count {
            let o = HEADER_LEN + i * ENTRY_LEN;
            let cp = read_u32(bytes, o);
            let so = read_u32(bytes, o + 4);
            let sl = read_u16(bytes, o + 8);
            let co = read_u32(bytes, o + 10);
            let cc = bytes[o + 14];
            let reserved = bytes[o + 15];
            let rank = read_u32(bytes, o + 16);
            if reserved != 0 {
                return Err(format!("条目 {i} 保留位非零"));
            }
            let ch = char::from_u32(cp).ok_or_else(|| format!("条目 {i} 码点非法"))?;
            if prev_cp.is_some_and(|p| cp <= p) {
                return Err(format!("条目 {i} 未按码点升序"));
            }
            prev_cp = Some(cp);
            let sl_usize = sl as usize;
            if sl_usize == 0 || sl_usize > MAX_STROKES {
                return Err(format!("条目 {ch} 笔画数非法（{sl}）"));
            }
            let s_end = (so as usize).checked_add(sl_usize).ok_or_else(|| "笔画偏移溢出".to_string())?;
            if s_end > stroke_pool.len() {
                return Err(format!("条目 {ch} 笔画越界"));
            }
            if !stroke_pool[so as usize..s_end].iter().all(|b| (b'1'..=b'5').contains(b)) {
                return Err(format!("条目 {ch} 含非法笔画数字"));
            }
            let cc_usize = cc as usize;
            if cc_usize > MAX_COMPS {
                return Err(format!("条目 {ch} 部件数过多（{cc}）"));
            }
            let c_end = (co as usize)
                .checked_add(cc_usize.checked_mul(4).ok_or_else(|| "部件偏移溢出".to_string())?)
                .ok_or_else(|| "部件偏移溢出".to_string())?;
            if c_end > comp_pool.len() {
                return Err(format!("条目 {ch} 部件越界"));
            }
            if cc_usize == 1 {
                return Err(format!("条目 {ch} 拆字部件数不能为 1"));
            }
            for k in 0..cc_usize {
                let comp_cp = read_u32(comp_pool, co as usize + k * 4);
                if char::from_u32(comp_cp).is_none() {
                    return Err(format!("条目 {ch} 部件码点非法"));
                }
            }
            entries.push(GlyphEntry {
                ch,
                strokes_off: so,
                strokes_len: sl,
                comps_off: co,
                comp_count: cc,
                rank,
            });
        }
        Ok(Self { bytes: bytes.to_vec(), entries, strokes_off, comps_off, version })
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn file_len(&self) -> usize {
        self.bytes.len()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry_by_index(&self, index: usize) -> Option<GlyphEntry> {
        self.entries.get(index).copied()
    }

    /// 按汉字查询条目（按码点二分）。
    pub fn lookup(&self, ch: char) -> Option<GlyphEntry> {
        let cp = ch as u32;
        self.entries.binary_search_by_key(&cp, |e| e.ch as u32).ok().map(|i| self.entries[i])
    }

    /// 某条目的笔画序列（ASCII 数字字节，'1'..'5'）。
    pub fn strokes(&self, e: GlyphEntry) -> &[u8] {
        let pool = &self.bytes[self.strokes_off..self.comps_off];
        let off = e.strokes_off as usize;
        &pool[off..off + e.strokes_len as usize]
    }

    /// 某条目第 `i` 个部件字。
    pub fn component_at(&self, e: GlyphEntry, i: usize) -> Option<char> {
        if i >= e.comp_count as usize {
            return None;
        }
        let pool = &self.bytes[self.comps_off..];
        let off = e.comps_off as usize + i * 4;
        char::from_u32(read_u32(pool, off))
    }

    /// 某条目的全部部件字。
    pub fn comps(&self, e: GlyphEntry) -> Vec<char> {
        (0..e.comp_count as usize).filter_map(|i| self.component_at(e, i)).collect()
    }
}

/// 构建 `glyph.bin` 字节内容（输入顺序任意；按码点排序去重，重复码点报错；空数据报错）。
pub fn build_glyph(entries: &[GlyphBuildEntry]) -> Result<Vec<u8>, String> {
    if entries.is_empty() {
        return Err("字库条目为空".to_string());
    }
    let mut sorted: Vec<&GlyphBuildEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| e.ch as u32);
    for pair in sorted.windows(2) {
        if pair[0].ch == pair[1].ch {
            return Err(format!("重复汉字条目: {}", pair[0].ch));
        }
    }
    let mut stroke_pool: Vec<u8> = Vec::new();
    let mut comp_pool: Vec<u8> = Vec::new();
    let mut table: Vec<u8> = Vec::with_capacity(sorted.len() * ENTRY_LEN);
    for e in &sorted {
        let sl = e.strokes.len();
        if sl == 0 || sl > MAX_STROKES {
            return Err(format!("{} 笔画数为 {sl}，超出 1..={MAX_STROKES}", e.ch));
        }
        if !e.strokes.bytes().all(|b| (b'1'..=b'5').contains(&b)) {
            return Err(format!("{} 笔画序列只能包含 1..5 数字: {:?}", e.ch, e.strokes));
        }
        if e.comps.len() == 1 || e.comps.len() > MAX_COMPS {
            return Err(format!("{} 部件数 {} 非法（允许 0 或 2..={MAX_COMPS}）", e.ch, e.comps.len()));
        }
        if e.comps.iter().any(|c| !is_cjk(*c)) {
            return Err(format!("{} 含非汉字部件", e.ch));
        }
        let so = stroke_pool.len() as u32;
        stroke_pool.extend_from_slice(e.strokes.as_bytes());
        let co = comp_pool.len() as u32;
        for c in &e.comps {
            comp_pool.extend_from_slice(&(*c as u32).to_le_bytes());
        }
        table.extend_from_slice(&(e.ch as u32).to_le_bytes());
        table.extend_from_slice(&so.to_le_bytes());
        table.extend_from_slice(&(sl as u16).to_le_bytes());
        table.extend_from_slice(&co.to_le_bytes());
        table.push(e.comps.len() as u8);
        table.push(0);
        table.extend_from_slice(&e.rank.to_le_bytes());
    }
    let strokes_off = HEADER_LEN + table.len();
    let comps_off = strokes_off + stroke_pool.len();
    let total_len = comps_off + comp_pool.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
    out.extend_from_slice(&(strokes_off as u32).to_le_bytes());
    out.extend_from_slice(&(comps_off as u32).to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    let mut payload = table;
    payload.extend_from_slice(&stroke_pool);
    payload.extend_from_slice(&comp_pool);
    let crc = crc32(&payload);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

fn is_cjk(c: char) -> bool {
    let u = c as u32;
    (0x3400..=0x4dbf).contains(&u)
        || (0x4e00..=0x9fff).contains(&u)
        || (0x20000..=0x323af).contains(&u)
        || (0xf900..=0xfaff).contains(&u)
}

/// 字库候选路径：`RSTYPE_GLYPH` 设置时仅使用该路径；否则 data_dir（若有）→ 系统安装目录 →
/// 用户数据目录 → `/usr/local/share/rstype`。
pub fn glyph_candidates(data_dir: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = std::env::var_os("RSTYPE_GLYPH").filter(|v| !v.is_empty()) {
        return vec![PathBuf::from(p)];
    }
    let mut v = Vec::new();
    if let Some(d) = data_dir {
        v.push(d.join("glyph.bin"));
    }
    v.push(PathBuf::from("/usr/share/rstype/glyph.bin"));
    v.push(paths::data_dir().join("glyph.bin"));
    v.push(PathBuf::from("/usr/local/share/rstype/glyph.bin"));
    v
}

/// 按候选路径加载第一个存在的字库；找不到或全部损坏时返回错误（调用方置灰 u 模式并保持全拼）。
pub fn load_glyph_default(data_dir: Option<&Path>) -> Result<GlyphData, String> {
    let mut last_err = "未找到 glyph.bin（u 模式数据缺失，已回退全拼）".to_string();
    for p in glyph_candidates(data_dir) {
        if p.exists() {
            match GlyphData::load(&p) {
                Ok(g) => return Ok(g),
                Err(e) => last_err = e,
            }
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        build_glyph(&[
            GlyphBuildEntry {
                ch: '明',
                strokes: "25113511".to_string(),
                comps: vec!['日', '月'],
                rank: 50,
            },
            GlyphBuildEntry {
                ch: '淼',
                strokes: "253425342534".to_string(),
                comps: vec!['水', '水', '水'],
                rank: 0,
            },
            GlyphBuildEntry {
                ch: '一',
                strokes: "1".to_string(),
                comps: vec![],
                rank: 1,
            },
        ])
        .unwrap()
    }

    #[test]
    fn glyph_build_parse_and_lookup() {
        let bytes = sample();
        let g = GlyphData::parse(&bytes).unwrap();
        assert_eq!(g.version(), VERSION);
        assert_eq!(g.len(), 3);
        assert_eq!(g.file_len(), bytes.len());
        // 按码点排序：一(U+4E00) < 明(U+660E) < 淼(U+6DFC)
        let chars: Vec<char> = (0..g.len()).map(|i| g.entry_by_index(i).unwrap().ch).collect();
        assert_eq!(chars, vec!['一', '明', '淼']);

        let ming = g.lookup('明').unwrap();
        assert_eq!(g.strokes(ming), b"25113511");
        assert_eq!(g.comps(ming), vec!['日', '月']);
        assert_eq!(ming.rank, 50);
        assert_eq!(g.component_at(ming, 0), Some('日'));
        assert_eq!(g.component_at(ming, 2), None);

        let miao = g.lookup('淼').unwrap();
        assert_eq!(g.strokes(miao), b"253425342534");
        assert_eq!(g.comps(miao), vec!['水', '水', '水']);
        assert_eq!(miao.comp_count, 3);
        assert_eq!(miao.rank, 0);

        let yi = g.lookup('一').unwrap();
        assert_eq!(g.strokes(yi), b"1");
        assert!(g.comps(yi).is_empty());
        assert_eq!(yi.rank, 1);
        assert!(g.lookup('中').is_none());
    }

    #[test]
    fn glyph_parse_rejects_corruption() {
        let bytes = sample();
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() ^= 0x01;
        assert!(GlyphData::parse(&bad).is_err(), "内容篡改应被校验拒绝");
        assert!(GlyphData::parse(&bytes[..10]).is_err(), "截断文件应被拒绝");
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(GlyphData::parse(&bad_magic).is_err());
        // 版本不认识
        let mut bad_ver = bytes.clone();
        bad_ver[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert!(GlyphData::parse(&bad_ver).is_err());
        // 校验和覆盖元数据变更（改总长）
        let mut bad_len = bytes.clone();
        bad_len[24..28].copy_from_slice(&((bytes.len() - 1) as u32).to_le_bytes());
        assert!(GlyphData::parse(&bad_len).is_err());
    }

    #[test]
    fn glyph_build_validates_input() {
        assert!(build_glyph(&[]).is_err());
        let dup = vec![
            GlyphBuildEntry { ch: '明', strokes: "1".into(), comps: vec![], rank: 0 },
            GlyphBuildEntry { ch: '明', strokes: "2".into(), comps: vec![], rank: 0 },
        ];
        assert!(build_glyph(&dup).is_err(), "重复条目应报错");
        let bad_digit = vec![GlyphBuildEntry { ch: '明', strokes: "2516".into(), comps: vec![], rank: 0 }];
        assert!(build_glyph(&bad_digit).is_err(), "非法笔画数字应报错");
        let empty_strokes = vec![GlyphBuildEntry { ch: '明', strokes: "".into(), comps: vec![], rank: 0 }];
        assert!(build_glyph(&empty_strokes).is_err());
        let one_comp = vec![GlyphBuildEntry { ch: '明', strokes: "1".into(), comps: vec!['日'], rank: 0 }];
        assert!(build_glyph(&one_comp).is_err(), "单部件不是拆字");
        let too_many = vec![GlyphBuildEntry { ch: '明', strokes: "1".into(), comps: vec!['日', '月', '水', '火', '土'], rank: 0 }];
        assert!(build_glyph(&too_many).is_err());
        let bad_comp = vec![GlyphBuildEntry { ch: '明', strokes: "1".into(), comps: vec!['日', 'A'], rank: 0 }];
        assert!(build_glyph(&bad_comp).is_err());
    }

    #[test]
    fn glyph_missing_path_errors() {
        let p = std::env::temp_dir().join(format!("rstype-no-glyph-{}.bin", std::process::id()));
        let _ = fs::remove_file(&p);
        assert!(GlyphData::load(&p).is_err());
    }
}
