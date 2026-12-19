//! FFI 侧全局打字统计管理器（Phase R RF-07 / R-45a）。
//!
//! 计数逻辑在 `rstype_core::stats`，文件存储独立在 `rstype-stats`；这里只做：
//! - 进程级单例（插件可能建多个引擎实例/输入上下文，但统计是全天的同一份）；
//! - 默认关闭；开启后按天聚合、每 30 秒或显式 flush 时落盘；
//! - 只累计键计数/总按键/上屏字数/活跃时长，不保存任何文本内容。

use std::ffi::CString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use rstype_core::datetime;
use rstype_core::paths;
use rstype_core::stats::{ActiveClock, StatsDay};
use rstype_stats::StatsStore;

const FLUSH_INTERVAL_SECS: u64 = 30;

/// 无锁快速路径：统计关闭（默认）时按键热路径只读一次原子量，不加锁。
static ENABLED: AtomicBool = AtomicBool::new(false);

struct Manager {
    enabled: bool,
    retention_days: u32,
    dir: PathBuf,
    day: Option<StatsDay>,
    active: ActiveClock,
    last_flush_secs: u64,
    json_cache: CString,
}

impl Manager {
    fn new() -> Self {
        Self {
            enabled: false,
            retention_days: rstype_stats::DEFAULT_RETENTION_DAYS,
            dir: paths::stats_dir(),
            day: None,
            active: ActiveClock::new(),
            last_flush_secs: 0,
            json_cache: CString::new("").unwrap(),
        }
    }

    fn store(&self) -> StatsStore {
        StatsStore::new(self.dir.clone(), self.retention_days)
    }

    fn flush_locked(&mut self) {
        if let Some(day) = self.day.as_ref() {
            let _ = self.store().save_day(day);
        }
        self.last_flush_secs = now_secs();
    }

    /// 切换日期时把上一天落盘并重新加载当天数据。
    fn ensure_day_locked(&mut self, today: &str) {
        if let Some(day) = self.day.as_ref() {
            if day.date == today {
                return;
            }
            let _ = self.store().save_day(day);
            self.day = None;
            self.active.reset();
        }
        // 首次开启/换天：从存储加载当天已有数据继续累计
        self.day = Some(self.store().load_day(today));
    }

    fn maybe_flush_locked(&mut self, now: u64) {
        if self.last_flush_secs == 0 || now.saturating_sub(self.last_flush_secs) >= FLUSH_INTERVAL_SECS {
            self.flush_locked();
        }
    }
}

fn manager() -> &'static Mutex<Manager> {
    static MGR: OnceLock<Mutex<Manager>> = OnceLock::new();
    MGR.get_or_init(|| Mutex::new(Manager::new()))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn with_manager<T>(f: impl FnOnce(&mut Manager) -> T, default: T) -> T {
    match manager().lock() {
        Ok(mut g) => f(&mut g),
        Err(_) => default,
    }
}

/// 引擎创建/重载配置时调用：同步开关、保留期与存储目录（`dir` 为 None 用默认 `paths::stats_dir()`）。
pub fn configure(enabled: bool, retention_days: u32, dir: Option<PathBuf>) {
    let dir = dir.unwrap_or_else(paths::stats_dir);
    with_manager(
        |m| {
            let dir_changed = m.dir != dir;
            if dir_changed {
                if m.day.is_some() {
                    m.flush_locked();
                }
                m.day = None;
                m.active.reset();
                m.dir = dir;
                m.last_flush_secs = 0;
            }
            m.retention_days = retention_days.clamp(1, rstype_stats::MAX_RETENTION_DAYS);
            if m.enabled && !enabled && m.day.is_some() {
                m.flush_locked();
            }
            m.enabled = enabled;
            ENABLED.store(enabled, Ordering::SeqCst);
            if !enabled {
                m.day = None;
                m.active.reset();
            }
        },
        (),
    );
}

/// 记一次按键（只保存键标签计数，不保存按键序列/内容）。
pub fn note_key(code: u32) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    with_manager(
        |m| {
            if !m.enabled {
                return;
            }
            let now = now_secs();
            let today = datetime::now_date_string();
            m.ensure_day_locked(&today);
            let active_add = m.active.touch(now);
            if let Some(day) = m.day.as_mut() {
                day.record_key(code);
                if active_add > 0 {
                    day.record_active_seconds(active_add);
                }
            }
            m.maybe_flush_locked(now);
        },
        (),
    );
}

/// 记一次上屏字数（只取字符数，不保留文本）。
pub fn note_commit(chars: u64) {
    if chars == 0 || !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    with_manager(
        |m| {
            if !m.enabled {
                return;
            }
            let now = now_secs();
            let today = datetime::now_date_string();
            m.ensure_day_locked(&today);
            if let Some(day) = m.day.as_mut() {
                day.record_committed_chars(chars);
            }
            m.maybe_flush_locked(now);
        },
        (),
    );
}

/// 立即落盘（引擎释放/退出前调用）。
pub fn flush() {
    with_manager(
        |m| {
            if m.day.is_some() {
                m.flush_locked();
            }
        },
        (),
    );
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// 运行时开关（v0.2 设置页负责把选择写回 `StatsEnabled` 配置键）；关闭时先落盘再停止累计。
pub fn set_enabled(on: bool) {
    with_manager(
        |m| {
            if m.enabled && !on && m.day.is_some() {
                m.flush_locked();
            }
            m.enabled = on;
            ENABLED.store(on, Ordering::SeqCst);
            if !on {
                m.day = None;
                m.active.reset();
            }
        },
        (),
    );
}

/// 清空全部统计文件与内存累计，返回删除的文件数。
pub fn clear_all() -> u32 {
    with_manager(
        |m| {
            m.day = None;
            m.active.reset();
            m.last_flush_secs = 0;
            m.store().clear_all().unwrap_or(0) as u32
        },
        0,
    )
}

/// 今日统计 JSON（只含五个封闭字段）；返回缓冲有效期到下次调用。
pub fn today_json() -> *const std::ffi::c_char {
    with_manager(
        |m| {
            let today = datetime::now_date_string();
            m.ensure_day_locked(&today);
            let json = m
                .day
                .as_ref()
                .map(|d| d.to_json())
                .unwrap_or_else(|| StatsDay::new(&today).to_json());
            m.json_cache = CString::new(json).unwrap_or_else(|_| CString::new("{}").unwrap());
            m.json_cache.as_ptr()
        },
        std::ptr::null(),
    )
}
