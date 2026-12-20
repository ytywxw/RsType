//! `rstype-inputd serve`：启动 `org.rstype.Input` 服务（阻塞）。
//! `rstype-inputd version`：打印版本。

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("serve") => match rstype_inputd::run_service() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("rstype-inputd: {e}");
                ExitCode::from(1)
            }
        },
        Some("version") | Some("--version") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("用法: rstype-inputd serve | version");
            ExitCode::from(2)
        }
    }
}
