//! `rstype-clipboardd` 命令行入口。
//!
//! 子命令：
//! - `serve`（默认）：前台运行服务（由 autostart / 安装脚本 / addon 拉起）
//! - `status`：查询服务状态
//! - `read` / `list` / `clear`：调试与脚本用
//! - `copy-image <png>` / `paste-image <png>`：把图片设为剪贴板内容（后者异步触发粘贴）
//! - `stop`：请求服务退出

use std::path::Path;
use std::process::ExitCode;

use rstype_clipboardd::client;
use rstype_clipboardd::protocol::{
    decode_err, decode_list, decode_read_reply, ReadReply, Request,
};
use rstype_clipboardd::server::{serve, ServiceConfig};

fn send(sock: &Path, req: &Request) -> Result<String, String> {
    let payload = req.encode();
    client::request(sock, &payload).map_err(|e| format!("无法连接剪贴板服务 {}: {e}", sock.display()))
}

fn check_err(resp: &str) -> Result<(), String> {
    if let Some(e) = decode_err(resp) {
        Err(e)
    } else {
        Ok(())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("serve");
    let sock = rstype_clipboardd::socket_path();
    match cmd {
        "serve" | "--serve" | "-d" => {
            if client::is_running(&sock) {
                println!("rstype-clipboardd 已在运行: {}", sock.display());
                return ExitCode::SUCCESS;
            }
            let cfg = ServiceConfig::from_system();
            match serve(cfg) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("rstype-clipboardd: 启动失败: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "status" => match send(&sock, &Request::Status) {
            Ok(resp) => {
                println!("running=true");
                println!("{resp}");
                ExitCode::SUCCESS
            }
            Err(_) => {
                println!("running=false");
                ExitCode::from(1)
            }
        },
        "read" => match send(&sock, &Request::Read) {
            Ok(resp) => {
                if let Some(e) = decode_err(&resp) {
                    eprintln!("读取失败: {e}");
                    return ExitCode::FAILURE;
                }
                match decode_read_reply(&resp) {
                    Some(ReadReply::Text(t)) => println!("{t}"),
                    Some(ReadReply::Image(p)) => println!("{p}"),
                    Some(ReadReply::None) => println!("(空)"),
                    None => println!("{resp}"),
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        "list" => match send(&sock, &Request::List) {
            Ok(resp) => match decode_list(&resp) {
                Some(entries) => {
                    for e in entries {
                        let kind = if e.is_image { "IMG" } else { "TXT" };
                        let pin = if e.pinned { "*" } else { " " };
                        println!("{kind} {pin} {} {}", e.ts, e.text.replace('\n', "\\n"));
                    }
                    ExitCode::SUCCESS
                }
                None => {
                    eprintln!("响应异常: {resp}");
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        "clear" => finish(send(&sock, &Request::Clear)),
        "stop" => finish(send(&sock, &Request::Shutdown)),
        "copy-image" | "paste-image" => {
            let Some(path) = args.get(1) else {
                eprintln!("用法: rstype-clipboardd {cmd} <png 路径>");
                return ExitCode::from(2);
            };
            let req = if cmd == "copy-image" {
                Request::CopyImage(path.clone())
            } else {
                Request::PasteImage(path.clone())
            };
            finish(send(&sock, &req))
        }
        "-h" | "--help" | "help" => {
            println!(
                "用法: rstype-clipboardd [serve|status|read|list|clear|stop|copy-image <png>|paste-image <png>]"
            );
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知子命令: {other}（--help 查看用法）");
            ExitCode::from(2)
        }
    }
}

fn finish(res: Result<String, String>) -> ExitCode {
    match res {
        Ok(resp) => match check_err(&resp) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("失败: {e}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
