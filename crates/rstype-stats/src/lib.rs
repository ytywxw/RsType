//! 打字统计独立存储（Phase R RF-07 / R-45a）。
//!
//! 统计文件与 fcitx5、FFI 无关，按天落在 `stats_dir()/YYYY-MM-DD.json`：
//! - `load_day(date)`：读取某天（缺失/损坏返回空日）；
//! - `save_day(&day)`：原子写入并顺手按保留期清理旧文件；
//! - `clear_all()`：一键清空；
//! - `list_days()`：按日期升序返回（供热力图/连续天数等只读汇总使用）。
//!
//! 文件里只有 `rstype_core::stats::StatsDay` 的五个封闭字段，不含任何内容类数据。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rstype_core::stats::{date_to_days, is_valid_date, StatsDay};
use rstype_core::{datetime, paths};

/// 统计保留天数上限（配置里 `StatsRetentionDays` 默认 90，clamp 到 1..=365）。
pub const MAX_RETENTION_DAYS: u32 = 365;

/// 默认保留天数。
pub const DEFAULT_RETENTION_DAYS: u32 = 90;

/// 统计存储（目录 + 保留期）。
#[derive(Clone, Debug)]
pub struct StatsStore {
    dir: PathBuf,
    retention_days: u32,
}

impl StatsStore {
    pub fn new(dir: PathBuf, retention_days: u32) -> Self {
        Self {
            dir,
            retention_days: retention_days.clamp(1, MAX_RETENTION_DAYS),
        }
    }

    /// 默认存储：`paths::stats_dir()`，保留期来自配置。
    pub fn default_store(retention_days: u32) -> Self {
        Self::new(paths::stats_dir(), retention_days)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn retention_days(&self) -> u32 {
        self.retention_days
    }

    fn day_path(&self, date: &str) -> PathBuf {
        self.dir.join(format!("{}.json", date))
    }

    /// 读取某天统计；文件不存在、日期非法或内容损坏时返回该日期的空统计。
    pub fn load_day(&self, date: &str) -> StatsDay {
        if !is_valid_date(date) {
            return StatsDay::new(date);
        }
        match fs::read_to_string(self.day_path(date)) {
            Ok(text) => StatsDay::from_json(&text).unwrap_or_else(|| StatsDay::new(date)),
            Err(_) => StatsDay::new(date),
        }
    }

    /// 读取今天（本机日期）的统计。
    pub fn load_today(&self) -> StatsDay {
        self.load_day(&datetime::now_date_string())
    }

    /// 原子写入单日统计，并按保留期清理过期文件。返回被清理的过期文件数。
    pub fn save_day(&self, day: &StatsDay) -> io::Result<usize> {
        if !is_valid_date(&day.date) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid stats date",
            ));
        }
        fs::create_dir_all(&self.dir)?;
        let path = self.day_path(&day.date);
        let tmp = self.dir.join(format!(".{}.json.tmp", day.date));
        {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)?;
            f.write_all(day.to_json().as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp, &path)?;
        Ok(self.prune(&day.date).unwrap_or(0))
    }

    /// 清理超过保留期的 `YYYY-MM-DD.json` 文件；`today` 为基准日期。
    pub fn prune(&self, today: &str) -> io::Result<usize> {
        let Some(today_days) = date_to_days(today) else {
            return Ok(0);
        };
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(ref e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut removed = 0usize;
        let keep = i64::from(self.retention_days);
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_valid_date(stem) {
                continue;
            }
            let Some(days) = date_to_days(stem) else {
                continue;
            };
            let age = today_days - days;
            if age >= keep {
                if fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    /// 清空统计目录下的全部 `YYYY-MM-DD.json`（保留其它无关文件）；返回删除数量。
    pub fn clear_all(&self) -> io::Result<usize> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(ref e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut removed = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if is_valid_date(stem) && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// 按日期升序返回全部有效统计文件。
    pub fn list_days(&self) -> Vec<StatsDay> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_valid_date(stem) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                if let Some(day) = StatsDay::from_json(&text) {
                    if day.date == stem {
                        out.push(day);
                    }
                }
            }
        }
        out.sort_by(|a, b| a.date.cmp(&b.date));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rstype-stats-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn save_load_and_roundtrip() {
        let dir = temp_dir("roundtrip");
        let store = StatsStore::new(dir.clone(), 90);
        let mut day = StatsDay::new("2026-12-19");
        day.record_key(0x6e);
        day.record_committed_chars(2);
        assert_eq!(store.save_day(&day).unwrap(), 0);
        assert_eq!(store.load_day("2026-12-19"), day);
        // 缺失日期返回空统计；损坏文件也返回空统计
        assert_eq!(store.load_day("2026-12-18").total_keys, 0);
        fs::write(dir.join("2026-12-17.json"), "not json").unwrap();
        assert_eq!(store.load_day("2026-12-17").total_keys, 0);
        // 非法日期不落盘
        assert!(store.save_day(&StatsDay::new("bad")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_respects_retention_and_clear_all() {
        let dir = temp_dir("prune");
        let store = StatsStore::new(dir.clone(), 3);
        for date in ["2026-12-15", "2026-12-16", "2026-12-17", "2026-12-18", "2026-12-19"] {
            let day = StatsDay::new(date);
            store.save_day(&day).unwrap();
        }
        // save_day 写入时已按保留期 3 天自动清理 12-15/12-16，显式 prune 无新增过期
        let removed = store.prune("2026-12-19").unwrap();
        assert_eq!(removed, 0);
        let dates: Vec<String> = store.list_days().into_iter().map(|d| d.date).collect();
        assert_eq!(dates, vec!["2026-12-17", "2026-12-18", "2026-12-19"]);
        // 无关文件不被清理/删除
        fs::write(dir.join("notes.txt"), "keep").unwrap();
        assert_eq!(store.clear_all().unwrap(), 3);
        assert!(dir.join("notes.txt").exists());
        assert!(store.list_days().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_day_prunes_old_files_automatically() {
        let dir = temp_dir("autoprune");
        let store = StatsStore::new(dir.clone(), 2);
        store.save_day(&StatsDay::new("2026-12-01")).unwrap();
        let removed = store.save_day(&StatsDay::new("2026-12-19")).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(store.list_days().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
