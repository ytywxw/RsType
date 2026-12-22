//! `org.rstype.Input` 与 addon 适配层之间的本地 IPC 协议（RF-07）。
//!
//! 传输：Unix domain socket（默认 `~/.cache/rstype/inputd.sock`，`RSTYPE_INPUTD_SOCK` 可覆盖）。
//! 分帧：每行一条 UTF-8 文本命令，`\n` 结尾，字段以 `\t` 分隔。
//!
//! 服务端（`rstype-inputd`）监听；addon 适配层作为客户端连接。命令：
//! - `HELLO\t<pid>\t<cn|en>`：适配层上线并上报当前模式；服务回复 `OK\t<cn|en>`；
//! - `MODE\t<cn|en>`：适配层（用户单按 Shift/点击状态栏切换后）上报新模式，无回复；
//! - `SET_MODE\t<cn|en>`：服务下发给所有已连接适配层的模式切换指令；
//! - `OK\t<cn|en>`：适配层应用模式后确认；
//! - `PING` / `PONG`：连通性探测。
//!
//! 模式内部用 `cn`/`en`；D-Bus 对外 `Mode()`/`Status()` 返回 `chinese`/`english`/`unknown`。

/// 把用户/D-Bus 传入的模式名归一为 `cn` 或 `en`（大小写不敏感，支持中英文别名）。
pub fn normalize_mode(input: &str) -> Option<&'static str> {
    let s = input.trim();
    if s.eq_ignore_ascii_case("cn")
        || s.eq_ignore_ascii_case("chinese")
        || s.eq_ignore_ascii_case("zh")
        || s == "中文"
        || s == "中"
    {
        return Some("cn");
    }
    if s.eq_ignore_ascii_case("en")
        || s.eq_ignore_ascii_case("english")
        || s.eq_ignore_ascii_case("英文")
        || s == "英"
    {
        return Some("en");
    }
    None
}

/// 解析 D-Bus `SetMode` 参数：除 `normalize_mode` 的别名外，支持 `toggle`
/// （当前为中文切到英文，其余切到中文；无适配层连接时调用方不改变状态）。
pub fn resolve_set_mode(input: &str, current_wire: &str) -> Option<&'static str> {
    let s = input.trim();
    if s.eq_ignore_ascii_case("toggle") {
        return Some(if current_wire == "cn" { "en" } else { "cn" });
    }
    normalize_mode(s)
}

/// 内部模式 -> D-Bus 对外名称。
pub fn mode_display(wire: &str) -> &'static str {
    match wire {
        "cn" => "chinese",
        "en" => "english",
        _ => "unknown",
    }
}

/// 解析适配层上报的一行，返回 `(命令, 参数列表)`。
pub fn parse_line(line: &str) -> (&str, Vec<&str>) {
    let mut parts = line.trim_end_matches(['\r', '\n']).split('\t');
    let cmd = parts.next().unwrap_or("");
    (cmd, parts.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_aliases() {
        assert_eq!(normalize_mode("chinese"), Some("cn"));
        assert_eq!(normalize_mode("CN"), Some("cn"));
        assert_eq!(normalize_mode("zh"), Some("cn"));
        assert_eq!(normalize_mode("ZH"), Some("cn"));
        assert_eq!(normalize_mode(" 中文 "), Some("cn"));
        assert_eq!(normalize_mode("English"), Some("en"));
        assert_eq!(normalize_mode("en"), Some("en"));
        assert_eq!(normalize_mode("英文"), Some("en"));
        assert_eq!(normalize_mode("fr"), None);
        // R-79：toggle 按当前模式取反（未知视为切到中文）
        assert_eq!(resolve_set_mode("toggle", "cn"), Some("en"));
        assert_eq!(resolve_set_mode(" TOGGLE ", "en"), Some("cn"));
        assert_eq!(resolve_set_mode("toggle", "unknown"), Some("cn"));
        assert_eq!(resolve_set_mode("zh", "en"), Some("cn"));
        assert_eq!(resolve_set_mode("en", "cn"), Some("en"));
        assert_eq!(resolve_set_mode("klingon", "cn"), None);
        assert_eq!(mode_display("cn"), "chinese");
        assert_eq!(mode_display("en"), "english");
        assert_eq!(mode_display(""), "unknown");
    }

    #[test]
    fn line_parsing() {
        let (cmd, args) = parse_line("HELLO\t1234\tcn\n");
        assert_eq!(cmd, "HELLO");
        assert_eq!(args, vec!["1234", "cn"]);
        let (cmd, args) = parse_line("SET_MODE\ten");
        assert_eq!(cmd, "SET_MODE");
        assert_eq!(args, vec!["en"]);
    }
}
