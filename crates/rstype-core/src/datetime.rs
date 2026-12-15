//! 当前本地日期/时间/星期（`riqi` / `shijian` / `xingqi` 特殊候选）。

use std::ffi::c_int;
use std::time::{SystemTime, UNIX_EPOCH};

#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: i64,
    tm_zone: *const i8,
}

extern "C" {
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
}

#[derive(Clone, Copy, Debug)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 = 周日, 1 = 周一 ... 6 = 周六
    pub weekday: u32,
}

pub fn now() -> LocalTime {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut tm = Tm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 1,
        tm_mon: 0,
        tm_year: 70,
        tm_wday: 4,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: std::ptr::null(),
    };
    // 某些环境（如极简容器）可能没有 glibc 的 localtime_r 数据，失败时退回 UTC 计算
    let ok = unsafe { !localtime_r(&secs, &mut tm).is_null() };
    if ok && tm.tm_year >= 70 && (0..=11).contains(&tm.tm_mon) {
        LocalTime {
            year: tm.tm_year + 1900,
            month: (tm.tm_mon + 1) as u32,
            day: tm.tm_mday as u32,
            hour: tm.tm_hour as u32,
            minute: tm.tm_min as u32,
            second: tm.tm_sec as u32,
            weekday: tm.tm_wday.rem_euclid(7) as u32,
        }
    } else {
        utc_fallback(secs)
    }
}

fn utc_fallback(secs: i64) -> LocalTime {
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (hour, minute, second) = ((tod / 3600) as u32, ((tod % 3600) / 60) as u32, (tod % 60) as u32);
    // 1970-01-01 是周四(4)
    let weekday = (days + 4).rem_euclid(7) as u32;
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    LocalTime {
        year: year as i32,
        month: m as u32,
        day: d as u32,
        hour,
        minute,
        second,
        weekday,
    }
}

/// 当前本地日期时间（微信输入法 v1 计算器 `sj`）：`YYYY-MM-DD HH:MM:SS`。
pub fn now_datetime_string() -> String {
    let t = now();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// 当前本地日期：`YYYY-MM-DD`。
pub fn now_date_string() -> String {
    let t = now();
    format!("{:04}-{:02}-{:02}", t.year, t.month, t.day)
}

/// 当前本地时间：`HH:MM:SS`。
pub fn now_time_string() -> String {
    let t = now();
    format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second)
}

/// 关键词对应的特殊候选（返回 (文本, 是否首位优先)）。
pub fn special_candidates(keyword: &str) -> Vec<String> {
    let now = now();
    match keyword {
        "riqi" => vec![
            format!("{}年{}月{}日", now.year, now.month, now.day),
            format!("{:04}-{:02}-{:02}", now.year, now.month, now.day),
            format!("{:04}/{:02}/{:02}", now.year, now.month, now.day),
        ],
        "shijian" => vec![
            format!("{:02}:{:02}", now.hour, now.minute),
            format!("{:02}:{:02}:{:02}", now.hour, now.minute, now.second),
        ],
        "xingqi" => {
            const NAMES: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];
            let c = NAMES[now.weekday as usize];
            vec![format!("星期{c}"), format!("周{c}")]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_current_date_range() {
        let t = now();
        assert!(t.year >= 2024);
        assert!((1..=12).contains(&t.month));
        assert!((1..=31).contains(&t.day));
        assert!(t.weekday < 7);
        let v = special_candidates("riqi");
        assert_eq!(v.len(), 3);
        assert!(v[0].ends_with("日"));
        assert!(!special_candidates("xingqi").is_empty());
        assert!(!special_candidates("shijian").is_empty());
        assert_eq!(now_datetime_string().len(), 19);
        assert_eq!(now_date_string().len(), 10);
        assert_eq!(now_time_string().len(), 8);
    }
}
