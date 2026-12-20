//! 剪贴板历史纯数据处理：文本转义、TSV 读写、条目裁剪规则。
//!
//! 供 C ABI（`rstype-ffi`）与独立剪贴板服务（`rstype-clipboardd`）共用，
//! 保证两侧读到同一份 `clipboard.tsv` 格式、同样的 50 条上限与保留天数规则。

use std::io::Write;
use std::path::Path;

use crate::engine::ClipEntry;

/// 历史最多保留条目数。
pub const CLIPBOARD_MAX_ITEMS: usize = 50;
/// 单条文本最大字符数（超出不记录）。
pub const CLIPBOARD_TEXT_MAX_CHARS: usize = 2000;

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 历史文件行首标记是否表示图片条目。
pub fn raw_is_image(flag: &str) -> bool {
    matches!(flag, "i" | "I" | "P")
}

pub fn encode_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

pub fn decode_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// 从历史文件读取未过期条目（保持文件顺序，去重/排序由调用方决定）。
pub fn load_history(path: &Path, retention_days: u64) -> Vec<ClipEntry> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let now = now_unix();
    let max_age = retention_days.saturating_mul(86400);
    let mut out = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let flag = parts.next().unwrap_or("u");
        let ts = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(now);
        let body = parts.next().unwrap_or("");
        if body.is_empty() {
            continue;
        }
        let pinned = flag == "p" || flag == "P";
        let is_image = raw_is_image(flag);
        if !pinned && max_age > 0 && now > ts && now - ts > max_age {
            continue;
        }
        let text = decode_text(body);
        let image = if is_image { Some(text.clone()) } else { None };
        if text.is_empty() || (image.is_none() && text.chars().count() > CLIPBOARD_TEXT_MAX_CHARS) {
            continue;
        }
        if image.is_some() && !Path::new(&text).exists() {
            continue;
        }
        out.push(ClipEntry { text, pinned, ts, image });
    }
    out
}

/// 原子写回历史文件（与旧版格式完全兼容）。
pub fn save_history(path: &Path, entries: &[ClipEntry]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = String::from("# RsType clipboard history (local only; p=pinned)\n");
    for e in entries {
        let flag = match (e.image.is_some(), e.pinned) {
            (false, false) => "u",
            (false, true) => "p",
            (true, false) => "i",
            (true, true) => "P",
        };
        out.push_str(flag);
        out.push('\t');
        out.push_str(&e.ts.to_string());
        out.push('\t');
        out.push_str(&encode_text(&e.text));
        out.push('\n');
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(out.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// 剪贴板历史纯内存模型：固定时间戳可注入，便于单测。
#[derive(Debug, Clone)]
pub struct ClipboardHistory {
    entries: Vec<ClipEntry>,
    retention_days: u64,
}

impl ClipboardHistory {
    pub fn new(retention_days: u64) -> Self {
        Self { entries: Vec::new(), retention_days }
    }

    pub fn from_file(path: &Path, retention_days: u64) -> Self {
        let entries = load_history(path, retention_days);
        let mut h = Self { entries: Vec::new(), retention_days };
        h.set_entries(entries);
        h
    }

    pub fn retention_days(&self) -> u64 {
        self.retention_days
    }

    pub fn entries(&self) -> &[ClipEntry] {
        &self.entries
    }

    /// 替换整个列表（去重、置顶优先、按时间倒序、截断 50）。
    pub fn set_entries(&mut self, entries: Vec<ClipEntry>) {
        let mut seen = std::collections::HashSet::new();
        let mut v: Vec<ClipEntry> = entries
            .into_iter()
            .filter(|e| !e.text.is_empty())
            .filter(|e| match &e.image {
                Some(p) => Path::new(p).exists(),
                None => e.text.chars().count() <= CLIPBOARD_TEXT_MAX_CHARS,
            })
            .filter(|e| seen.insert(e.text.clone()))
            .collect();
        v.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.ts.cmp(&a.ts)));
        v.truncate(CLIPBOARD_MAX_ITEMS);
        self.entries = v;
    }

    fn trim(&mut self) {
        while self.entries.len() > CLIPBOARD_MAX_ITEMS {
            if let Some(pos) = self.entries.iter().rposition(|e| !e.pinned) {
                self.entries.remove(pos);
            } else {
                self.entries.pop();
            }
        }
    }

    fn resort(&mut self) {
        self.entries
            .sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.ts.cmp(&a.ts)));
    }

    /// 插入文本条目：去空格尾换行、去重、保留置顶状态，返回是否记录。
    pub fn insert_text(&mut self, text: &str, ts: u64) -> bool {
        let t = text.trim_end_matches(['\n', '\r']);
        if t.trim().is_empty() || t.chars().count() > CLIPBOARD_TEXT_MAX_CHARS {
            return false;
        }
        let old_pinned = self
            .entries
            .iter()
            .find(|e| e.text == t)
            .map(|e| e.pinned)
            .unwrap_or(false);
        self.entries.retain(|x| x.text != t);
        self.entries.insert(
            0,
            ClipEntry { text: t.to_string(), pinned: old_pinned, ts, image: None },
        );
        self.trim();
        self.resort();
        true
    }

    /// 插入图片条目（`path` 为本地 PNG 路径，须存在）。
    pub fn insert_image(&mut self, path: &str, ts: u64) -> bool {
        let path = path.trim();
        if path.is_empty() || !Path::new(path).is_file() {
            return false;
        }
        let old_pinned = self
            .entries
            .iter()
            .find(|e| e.text == path)
            .map(|e| e.pinned)
            .unwrap_or(false);
        self.entries.retain(|x| x.text != path);
        self.entries.insert(
            0,
            ClipEntry {
                text: path.to_string(),
                pinned: old_pinned,
                ts,
                image: Some(path.to_string()),
            },
        );
        self.trim();
        self.resort();
        true
    }

    pub fn toggle_pin(&mut self, key: &str) -> bool {
        let mut changed = false;
        for e in &mut self.entries {
            if e.text == key {
                e.pinned = !e.pinned;
                changed = true;
                break;
            }
        }
        if changed {
            self.resort();
        }
        changed
    }

    pub fn delete(&mut self, key: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.text != key);
        self.entries.len() != before
    }

    /// 清空全部历史；返回是否有变化。
    pub fn clear(&mut self) -> bool {
        let had = !self.entries.is_empty();
        self.entries.clear();
        had
    }

    /// 清理过期条目（置顶不过期）；返回是否有变化。
    pub fn prune(&mut self, now: u64) -> bool {
        let max_age = self.retention_days.saturating_mul(86400);
        if max_age == 0 {
            return false;
        }
        let before = self.entries.len();
        self.entries
            .retain(|e| e.pinned || now <= e.ts || now - e.ts <= max_age);
        self.entries.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!(
            "rstype-clip-core-{}-{}-{}",
            tag,
            std::process::id(),
            now_unix()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn text_escape_roundtrip() {
        let s = "第一行\n第二行\t\\结尾\r";
        assert_eq!(decode_text(&encode_text(s)), s);
    }

    #[test]
    fn history_rules() {
        let dir = tmp_dir("rules");
        let img = dir.join("img-10x20-abc.png");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\n").unwrap();
        let mut h = ClipboardHistory::new(7);
        assert!(h.insert_text(" 带换行\n", 100));
        assert_eq!(h.entries()[0].text, " 带换行");
        assert!(!h.insert_text("   ", 101));
        assert!(!h.insert_text(&"长".repeat(2001), 101));
        // 去重并保留置顶
        assert!(h.toggle_pin(" 带换行"));
        assert!(h.insert_text(" 带换行", 200));
        assert_eq!(h.entries().len(), 1);
        assert!(h.entries()[0].pinned);
        assert_eq!(h.entries()[0].ts, 200);
        // 图片
        assert!(h.insert_image(img.to_str().unwrap(), 300));
        assert!(h.entries().iter().any(|e| e.image.is_some()));
        assert!(!h.insert_image("/nonexistent/x.png", 301));
        // 上限 50 且置顶不淘汰
        for i in 0..60 {
            h.insert_text(&format!("条目 {i}"), 400 + i);
        }
        assert_eq!(h.entries().len(), 50);
        assert!(h.entries().iter().any(|e| e.pinned && e.text == " 带换行"));
        // 删除 / 清空
        assert!(h.delete("条目 59"));
        assert!(!h.delete("不存在"));
        assert!(h.clear());
        assert!(h.entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_pinned_and_expires_others() {
        let mut h = ClipboardHistory::new(7);
        h.insert_text("旧", 1000);
        h.insert_text("置顶旧", 1001);
        h.toggle_pin("置顶旧");
        h.insert_text("新", 1000 + 8 * 86400);
        assert!(h.prune(1000 + 8 * 86400));
        let texts: Vec<&str> = h.entries().iter().map(|e| e.text.as_str()).collect();
        assert!(texts.contains(&"置顶旧"));
        assert!(texts.contains(&"新"));
        assert!(!texts.contains(&"旧"));
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tmp_dir("io");
        let path = dir.join("clipboard.tsv");
        let img = dir.join("img-2x2-x.png");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\n").unwrap();
        let now = now_unix();
        let old = now.saturating_sub(10 * 86400);
        let mut h = ClipboardHistory::new(7);
        h.insert_text("第一行\n第二行\t\\", now);
        h.insert_text("置顶旧条目", old);
        h.toggle_pin("置顶旧条目");
        h.insert_image(img.to_str().unwrap(), now);
        h.insert_text("过期条目", old);
        save_history(&path, h.entries()).unwrap();
        let loaded = ClipboardHistory::from_file(&path, 7);
        assert_eq!(loaded.entries().len(), 3, "{:?}", loaded.entries());
        assert!(loaded.entries().iter().any(|e| e.text == "第一行\n第二行\t\\"));
        assert!(loaded.entries().iter().any(|e| e.pinned && e.text == "置顶旧条目"));
        assert!(loaded.entries().iter().any(|e| e.image.is_some()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
