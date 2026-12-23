//! N-06 开发者模式日志（devlog）。
//!
//! 仅记录**上屏事件**，供排序专项错误归因与生成评测用例；默认关闭（关闭时不建文件、零开销）。
//! - 本机 `~/.local/share/rstype/devlog.jsonl`（0600，JSONL），字段封闭；
//! - 不记录未上屏按键、剪贴板内容；密码框由适配层透传标志、核心跳过；
//! - 达到体积上限自动轮转到 `devlog.jsonl.1`（只保留一份旧文件）；
//! - 不参与常规诊断日志导出、不上传、不参与同步与插件。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::datetime;

/// 单文件体积上限（达到后轮转到 `.1`）。
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// 每条记录最多保留的候选数。
pub const MAX_CANDIDATES: usize = 10;
/// 上文最多保留的字符数。
pub const MAX_CONTEXT_CHARS: usize = 20;
/// 文件权限（仅当前用户可读写）。
pub const FILE_MODE: u32 = 0o600;

#[derive(Clone, Debug, PartialEq)]
pub struct DevlogCandidate {
    pub text: String,
    pub score: f64,
}

/// 一条上屏事件记录（字段封闭，不新增未在文档声明的字段）。
#[derive(Clone, Debug, PartialEq)]
pub struct DevlogRecord {
    pub time: String,
    pub version: String,
    pub app: String,
    pub scheme: String,
    pub raw_keys: String,
    pub pinyin: String,
    pub commit_text: String,
    pub context: String,
    pub candidates: Vec<DevlogCandidate>,
    pub selected: Option<usize>,
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

impl DevlogRecord {
    /// 序列化为单行 JSON（字段顺序固定，便于 diff 与工具处理）。
    pub fn to_json(&self) -> String {
        let mut s = String::with_capacity(256 + self.commit_text.len());
        s.push_str("{\"version\":\"");
        s.push_str(&json_escape(&self.version));
        s.push_str("\",\"time\":\"");
        s.push_str(&json_escape(&self.time));
        s.push_str("\",\"app\":\"");
        s.push_str(&json_escape(&self.app));
        s.push_str("\",\"scheme\":\"");
        s.push_str(&json_escape(&self.scheme));
        s.push_str("\",\"raw_keys\":\"");
        s.push_str(&json_escape(&self.raw_keys));
        s.push_str("\",\"pinyin\":\"");
        s.push_str(&json_escape(&self.pinyin));
        s.push_str("\",\"commit_text\":\"");
        s.push_str(&json_escape(&self.commit_text));
        s.push_str("\",\"context\":\"");
        s.push_str(&json_escape(&self.context));
        s.push_str("\",\"candidates\":[");
        for (i, c) in self.candidates.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let score = if c.score.is_finite() { c.score } else { 0.0 };
            s.push_str("{\"text\":\"");
            s.push_str(&json_escape(&c.text));
            s.push_str("\",\"score\":");
            s.push_str(&format!("{}", score));
            s.push('}');
        }
        s.push_str("],\"selected\":");
        match self.selected {
            Some(i) => s.push_str(&i.to_string()),
            None => s.push_str("null"),
        }
        s.push('}');
        s
    }
}

/// 当前本地时间的可读字符串（`YYYY-MM-DD HH:MM:SS`）。
pub fn now_string() -> String {
    let t = datetime::now();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// 上文只保留末尾 `MAX_CONTEXT_CHARS` 个字。
pub fn truncate_context(s: &str) -> String {
    let count = s.chars().count();
    if count <= MAX_CONTEXT_CHARS {
        return s.to_string();
    }
    s.chars().skip(count - MAX_CONTEXT_CHARS).collect()
}

/// 轮转备份文件路径：`devlog.jsonl` → `devlog.jsonl.1`。
pub fn rotated_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "devlog.jsonl".to_string());
    path.with_file_name(format!("{name}.1"))
}

/// 追加一行 JSONL（自动创建目录、0600、超过 `MAX_BYTES` 时轮转到 `.1`）。
pub fn append_line(path: &Path, line: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let need = (line.len() + 1) as u64;
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() > 0 && meta.len() + need > MAX_BYTES {
            let bak = rotated_path(path);
            let _ = fs::remove_file(&bak);
            fs::rename(path, &bak)?;
        }
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true).mode(FILE_MODE);
    let mut f = opts.open(path)?;
    // 旧文件可能由更宽松权限创建：显式收紧到 0600
    let _ = f.set_permissions(fs::Permissions::from_mode(FILE_MODE));
    f.write_all(line.as_bytes())?;
    f.write_all(b"\n")?;
    f.flush()
}

/// 统计条数与占用字节数（含 `.1` 备份）。
pub fn stats(path: &Path) -> (usize, u64) {
    let mut entries = 0usize;
    let mut bytes = 0u64;
    for p in [path.to_path_buf(), rotated_path(path)] {
        if let Ok(meta) = fs::metadata(&p) {
            bytes += meta.len();
            if let Ok(text) = fs::read_to_string(&p) {
                entries += text.lines().filter(|l| !l.trim().is_empty()).count();
            }
        }
    }
    (entries, bytes)
}

/// 清空 devlog 与备份；返回删除的文件数。
pub fn clear(path: &Path) -> io::Result<u32> {
    let mut removed = 0u32;
    for p in [path.to_path_buf(), rotated_path(path)] {
        match fs::remove_file(&p) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rstype-devlog-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn json_escapes_and_closed_fields() {
        let rec = DevlogRecord {
            time: "2026-12-22 22:30:01".into(),
            version: "0.3.0".into(),
            app: "app\"x".into(),
            scheme: "full".into(),
            raw_keys: "ni'hao".into(),
            pinyin: "ni'hao".into(),
            commit_text: "你好\n".into(),
            context: "上文".into(),
            candidates: vec![
                DevlogCandidate { text: "你好".into(), score: 12.5 },
                DevlogCandidate { text: "拟好".into(), score: f64::NAN },
            ],
            selected: Some(0),
        };
        let j = rec.to_json();
        assert!(j.contains("\"app\":\"app\\\"x\""), "{j}");
        assert!(j.contains("\"commit_text\":\"你好\\n\""), "{j}");
        assert!(j.contains("\"score\":0}"), "{j}");
        assert!(j.ends_with("\"selected\":0}"), "{j}");
        for key in ["version", "time", "app", "scheme", "raw_keys", "pinyin", "commit_text", "context", "candidates", "selected"] {
            assert!(j.contains(&format!("\"{key}\":")), "missing {key}");
        }
        assert_eq!(j.lines().count(), 1);
    }

    #[test]
    fn context_truncates_to_last_20_chars() {
        let s = "一二三四五六七八九十一二三四五六七八九十甲乙";
        assert_eq!(truncate_context(s), "三四五六七八九十一二三四五六七八九十甲乙");
        assert_eq!(truncate_context("短"), "短");
    }

    #[test]
    fn append_creates_0600_rotates_and_clears() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp_dir("append");
        let path = dir.join("devlog.jsonl");
        append_line(&path, "{\"a\":1}").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // 达到上限后轮转到 .1 并重新开始
        let big = "x".repeat((MAX_BYTES as usize) - 2);
        append_line(&path, &big).unwrap();
        append_line(&path, "{\"b\":2}").unwrap();
        assert!(rotated_path(&path).exists());
        assert!(fs::metadata(&path).unwrap().len() < MAX_BYTES);
        let (entries, bytes) = stats(&path);
        assert!(entries >= 2);
        assert!(bytes > 0);
        let removed = clear(&path).unwrap();
        assert_eq!(removed, 2);
        assert!(!path.exists());
        assert!(!rotated_path(&path).exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
