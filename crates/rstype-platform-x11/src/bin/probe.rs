//! 调试/测试用探针：`rstype-platform-x11-probe <ready|click-ukui|send-key <keysym> [delay_ms]|ukui-present>`。

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("ready");
    match cmd {
        "ready" => {
            println!("{}", rstype_platform_x11::x11_key_ready() as u8);
            ExitCode::SUCCESS
        }
        "click-ukui" => {
            println!("{}", rstype_platform_x11::click_ukui_menu_search_box() as u8);
            ExitCode::SUCCESS
        }
        "ukui-present" => {
            println!("{}", rstype_platform_x11::ukui_menu_window_present() as u8);
            ExitCode::SUCCESS
        }
        "send-key" => {
            let parse_sym = |s: &str| -> Option<u64> {
                if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    u64::from_str_radix(hex, 16).ok()
                } else {
                    s.parse::<u64>().ok()
                }
            };
            let Some(sym) = args.get(1).and_then(|s| parse_sym(s)) else {
                eprintln!("用法: rstype-platform-x11-probe send-key <keysym> [delay_ms]");
                return ExitCode::from(2);
            };
            let delay = args.get(2).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let ok = rstype_platform_x11::schedule_synthetic_key(sym, delay);
            println!("{}", ok as u8);
            // 给后台注入线程留出完成时间（测试脚本需要确定性）
            std::thread::sleep(std::time::Duration::from_millis(delay + 120));
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知子命令: {other}");
            ExitCode::from(2)
        }
    }
}
