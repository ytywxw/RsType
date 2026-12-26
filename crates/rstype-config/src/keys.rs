//! 快捷键键名规范化与匹配（互译快捷键；语音键另有其专用规则）。
//!
//! 互译快捷键只允许：单按 Shift（默认，由适配层处理）、`off`（关闭单按 Shift 进入互译），
//! 或 F1–F24 / Control / Alt / Super / Meta / CapsLock / NumLock / ScrollLock / Pause / Print / Menu
//! 这类不参与文字输入、不会劫持普通键入的按键，避免在「译」模式可用时误触发。

/// 规范化互译快捷键取值：默认 `Shift`、`off`，或受支持的键名/`0x` keysym。
pub fn normalize_translate_key(raw: &str) -> Result<String, String> {
    let k = raw.trim();
    if k.is_empty() {
        return Err(
            "互译快捷键不能为空（可用 Shift、off，或 F1–F24 / Control_R 等按键）".to_string(),
        );
    }
    let lower = k.to_ascii_lowercase();
    match lower.as_str() {
        "shift" | "single" | "single_shift" => return Ok("Shift".to_string()),
        "off" | "none" | "disabled" | "disable" => return Ok("off".to_string()),
        _ => {}
    }
    let alias = match lower.as_str() {
        "ctrl_l" => "Control_L",
        "ctrl_r" => "Control_R",
        "alt_l" => "Alt_L",
        "alt_r" => "Alt_R",
        "super_l" => "Super_L",
        "super_r" => "Super_R",
        "capslock" => "Caps_Lock",
        "numlock" => "Num_Lock",
        "scrolllock" => "Scroll_Lock",
        _ => k,
    };
    let sym = parse_translate_sym(alias).ok_or_else(|| {
        "互译快捷键格式无效：可用 Shift/off，或 F1–F24、Control_R、Alt_L、Super_L、Caps_Lock 等按键，或 0x 开头的 keysym"
            .to_string()
    })?;
    if !is_allowed_translate_sym(sym) {
        return Err(
            "互译快捷键仅支持单按 Shift、off，或 F1–F24 / Control / Alt / Super / Meta / CapsLock / NumLock / ScrollLock / Pause / Print / Menu（避免劫持文字输入与候选确认）"
                .to_string(),
        );
    }
    Ok(key_name_by_sym(sym).unwrap_or("").to_string())
}

/// 互译快捷键对应 keysym；`Shift`（适配层处理）与 `off` 返回 `None`。
pub fn translate_key_sym(key: &str) -> Option<u32> {
    let k = key.trim();
    if k.eq_ignore_ascii_case("shift") || k.eq_ignore_ascii_case("off") {
        return None;
    }
    let sym = parse_translate_sym(k)?;
    if is_allowed_translate_sym(sym) {
        Some(sym)
    } else {
        None
    }
}

/// 互译快捷键的人可读名称。
pub fn translate_key_label(key: &str) -> String {
    match key {
        "Shift" => "单按 Shift".to_string(),
        "off" => "关闭".to_string(),
        other => format!("自定义键 {other}"),
    }
}

fn parse_translate_sym(raw: &str) -> Option<u32> {
    let k = raw.trim();
    if k.is_empty() {
        return None;
    }
    if let Some((_, sym)) = NAMED_KEYS.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)) {
        return Some(*sym);
    }
    let hex = k.strip_prefix("0x").or_else(|| k.strip_prefix("0X"))?;
    if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let sym = u32::from_str_radix(hex, 16).ok()?;
    if (0x20..=0x1fffffff).contains(&sym) {
        Some(sym)
    } else {
        None
    }
}

fn key_name_by_sym(sym: u32) -> Option<&'static str> {
    NAMED_KEYS
        .iter()
        .find(|(_, s)| *s == sym)
        .map(|(n, _)| *n)
}

fn is_allowed_translate_sym(sym: u32) -> bool {
    (0xffbe..=0xffd5).contains(&sym)
        || matches!(
            sym,
            0xffe3 | 0xffe4 | 0xffe7 | 0xffe8 | 0xffe9 | 0xffea | 0xffeb | 0xffec
                | 0xffe5 | 0xff7f | 0xff14 | 0xff13 | 0xff61 | 0xff67
        )
}

/// 互译快捷键支持的命名按键（X11 keysym）。
const NAMED_KEYS: &[(&str, u32)] = &[
    ("F1", 0xffbe),
    ("F2", 0xffbf),
    ("F3", 0xffc0),
    ("F4", 0xffc1),
    ("F5", 0xffc2),
    ("F6", 0xffc3),
    ("F7", 0xffc4),
    ("F8", 0xffc5),
    ("F9", 0xffc6),
    ("F10", 0xffc7),
    ("F11", 0xffc8),
    ("F12", 0xffc9),
    ("F13", 0xffca),
    ("F14", 0xffcb),
    ("F15", 0xffcc),
    ("F16", 0xffcd),
    ("F17", 0xffce),
    ("F18", 0xffcf),
    ("F19", 0xffd0),
    ("F20", 0xffd1),
    ("F21", 0xffd2),
    ("F22", 0xffd3),
    ("F23", 0xffd4),
    ("F24", 0xffd5),
    ("Control_L", 0xffe3),
    ("Control_R", 0xffe4),
    ("Meta_L", 0xffe7),
    ("Meta_R", 0xffe8),
    ("Alt_L", 0xffe9),
    ("Alt_R", 0xffea),
    ("Super_L", 0xffeb),
    ("Super_R", 0xffec),
    ("Caps_Lock", 0xffe5),
    ("Num_Lock", 0xff7f),
    ("Scroll_Lock", 0xff14),
    ("Pause", 0xff13),
    ("Print", 0xff61),
    ("Menu", 0xff67),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translate_key_normalize_and_parse() {
        assert_eq!(normalize_translate_key("shift").unwrap(), "Shift");
        assert_eq!(normalize_translate_key("Single_Shift").unwrap(), "Shift");
        assert_eq!(normalize_translate_key("off").unwrap(), "off");
        assert_eq!(normalize_translate_key("none").unwrap(), "off");
        assert_eq!(normalize_translate_key("f9").unwrap(), "F9");
        assert_eq!(normalize_translate_key("0xffc6").unwrap(), "F9");
        assert_eq!(normalize_translate_key("ctrl_r").unwrap(), "Control_R");
        assert_eq!(normalize_translate_key("Alt_L").unwrap(), "Alt_L");
        assert_eq!(translate_key_label("Shift"), "单按 Shift");
        assert_eq!(translate_key_label("F9"), "自定义键 F9");
        assert_eq!(translate_key_sym("Shift"), None);
        assert_eq!(translate_key_sym("off"), None);
        assert_eq!(translate_key_sym("F9"), Some(0xffc6));
        assert_eq!(translate_key_sym("Control_R"), Some(0xffe4));
        // 会参与文字输入/候选确认的按键一律拒绝
        for bad in ["F25", "1", "a", "Shift_L", "Shift_R", "Escape", "Return", "space", "Tab", "", "0x0"] {
            assert!(normalize_translate_key(bad).is_err(), "应拒绝: {bad}");
        }
    }
}
