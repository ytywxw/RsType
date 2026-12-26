//! 剪贴板服务主体：Unix socket 监听、请求分发、历史管理与持久化。

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rstype_core::clipboard::{now_unix, ClipboardHistory, CLIPBOARD_TEXT_MAX_CHARS};

use crate::protocol::{
    encode_err, encode_list, encode_read_image, encode_read_text, encode_status, read_frame, write_frame,
    Request,
};
use crate::x11::{self, ClipboardData};

/// 服务运行配置（全部可注入，便于测试使用临时目录与独立 socket）。
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    pub socket_path: PathBuf,
    pub history_path: PathBuf,
    pub image_dir: PathBuf,
    pub retention_days: u64,
    pub clipboard_enabled: bool,
    pub use_x11: bool,
}

impl ServiceConfig {
    /// 按 XDG 路径与当前配置构建（`rstype-clipboardd serve` 使用）。
    pub fn from_system() -> Self {
        let cfg = rstype_config::load_effective_config();
        let socket_path = crate::socket_path();
        Self {
            socket_path,
            history_path: rstype_core::paths::clipboard_history_path(),
            image_dir: rstype_core::paths::clipboard_image_dir(),
            retention_days: cfg.clipboard_retention_days as u64,
            clipboard_enabled: cfg.clipboard_history,
            use_x11: true,
        }
    }
}

pub struct ServiceState {
    pub cfg: ServiceConfig,
    pub history: Mutex<ClipboardHistory>,
}

impl ServiceState {
    pub fn new(cfg: ServiceConfig) -> Self {
        let mut history = ClipboardHistory::from_file(&cfg.history_path, cfg.retention_days);
        // 启动时顺手清理过期条目
        if history.prune(now_unix()) {
            let _ = rstype_core::clipboard::save_history(&cfg.history_path, history.entries());
        }
        Self { cfg, history: Mutex::new(history) }
    }
}

fn persist(state: &ServiceState) -> Result<(), io::Error> {
    let history = state.history.lock().unwrap_or_else(|e| e.into_inner());
    let res = rstype_core::clipboard::save_history(&state.cfg.history_path, history.entries());
    if let Err(e) = &res {
        eprintln!("rstype-clipboardd: 保存剪贴板历史失败: {e}");
    }
    res
}

fn do_read(state: &ServiceState) -> String {
    if !state.cfg.clipboard_enabled {
        return "NONE".to_string();
    }
    if !state.cfg.use_x11 {
        return encode_err("X11 不可用");
    }
    match x11::read_clipboard(&state.cfg.image_dir) {
        Ok(ClipboardData::Text(text)) => {
            let changed = {
                let mut h = state.history.lock().unwrap_or_else(|e| e.into_inner());
                h.insert_text(&text, now_unix())
            };
            if !changed {
                // 超长文本不记录（保持与引擎一致）
                let _ = CLIPBOARD_TEXT_MAX_CHARS;
                return "NONE".to_string();
            }
            let _ = persist(state);
            encode_read_text(&text)
        }
        Ok(ClipboardData::Image(path)) => {
            let changed = {
                let mut h = state.history.lock().unwrap_or_else(|e| e.into_inner());
                h.insert_image(&path, now_unix())
            };
            if !changed {
                return "NONE".to_string();
            }
            let _ = persist(state);
            encode_read_image(&path)
        }
        Ok(ClipboardData::Empty) => "NONE".to_string(),
        Err(e) => encode_err(&e),
    }
}

fn list_payload(state: &ServiceState) -> String {
    let h = state.history.lock().unwrap_or_else(|e| e.into_inner());
    encode_list(h.entries())
}

fn handle_request(state: &ServiceState, payload: &str) -> (String, bool) {
    let Some(req) = Request::decode(payload) else {
        return (encode_err("未知请求"), false);
    };
    match req {
        Request::Ping => ("PONG".to_string(), false),
        Request::Status => {
            let h = state.history.lock().unwrap_or_else(|e| e.into_inner());
            (
                encode_status(state.cfg.clipboard_enabled, h.entries().len(), h.retention_days()),
                false,
            )
        }
        Request::Read => (do_read(state), false),
        Request::Sync => {
            // 先读当前系统剪贴板（可能耗时，读完成后再取列表），一次往返返回完整历史
            let _ = do_read(state);
            (list_payload(state), false)
        }
        Request::List => (list_payload(state), false),
        Request::AddText(text) => {
            let changed = {
                let mut h = state.history.lock().unwrap_or_else(|e| e.into_inner());
                h.insert_text(&text, now_unix())
            };
            if changed {
                if let Err(e) = persist(state) {
                    return (encode_err(&format!("保存失败: {e}")), false);
                }
            }
            ("OK".to_string(), false)
        }
        Request::AddImage(path) => {
            let changed = {
                let mut h = state.history.lock().unwrap_or_else(|e| e.into_inner());
                h.insert_image(&path, now_unix())
            };
            if !changed {
                return (encode_err("图片不存在或路径为空"), false);
            }
            if let Err(e) = persist(state) {
                return (encode_err(&format!("保存失败: {e}")), false);
            }
            ("OK".to_string(), false)
        }
        Request::Delete(key) => {
            let changed = {
                let mut h = state.history.lock().unwrap_or_else(|e| e.into_inner());
                h.delete(&key)
            };
            if changed {
                let _ = persist(state);
            }
            ("OK".to_string(), false)
        }
        Request::TogglePin(key) => {
            let changed = {
                let mut h = state.history.lock().unwrap_or_else(|e| e.into_inner());
                h.toggle_pin(&key)
            };
            if changed {
                let _ = persist(state);
            }
            ("OK".to_string(), false)
        }
        Request::Clear => {
            {
                let mut h = state.history.lock().unwrap_or_else(|e| e.into_inner());
                h.clear();
            }
            let _ = persist(state);
            ("OK".to_string(), false)
        }
        Request::CopyImage(path) => match x11::publish_image(std::path::Path::new(&path), false) {
            Ok(()) => ("OK".to_string(), false),
            Err(e) => (encode_err(&e), false),
        },
        Request::PasteImage(path) => match x11::publish_image(std::path::Path::new(&path), true) {
            Ok(()) => ("OK".to_string(), false),
            Err(e) => (encode_err(&e), false),
        },
        // 只把文本设为 CLIPBOARD 所有者，不写入剪贴板历史、不落盘。
        Request::CopyText(text) => match x11::publish_text(&text) {
            Ok(()) => ("OK".to_string(), false),
            Err(e) => (encode_err(&e), false),
        },
        Request::Shutdown => ("OK".to_string(), true),
    }
}

fn handle_connection(mut stream: UnixStream, state: Arc<ServiceState>, shutdown: Arc<AtomicBool>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let Ok(Some(payload)) = read_frame(&mut stream) else {
        return;
    };
    let text = String::from_utf8_lossy(&payload).into_owned();
    let (resp, stop) = handle_request(&state, &text);
    let _ = write_frame(&mut stream, resp.as_bytes());
    if stop {
        shutdown.store(true, Ordering::SeqCst);
    }
}

/// 启动服务（阻塞直到收到 SHUTDOWN 或监听失败）。调用前应确认没有同路径实例在运行。
pub fn serve(cfg: ServiceConfig) -> io::Result<()> {
    x11::ensure_init();
    if let Some(parent) = cfg.socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(parent) = cfg.history_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir_all(&cfg.image_dir)?;
    // 清理残留 socket 文件（连接失败才会走到这里）
    if cfg.socket_path.exists() {
        let _ = std::fs::remove_file(&cfg.socket_path);
    }
    let listener = UnixListener::bind(&cfg.socket_path)?;
    let _ = std::fs::set_permissions(&cfg.socket_path, std::fs::Permissions::from_mode(0o600));
    listener.set_nonblocking(true)?;

    let state = Arc::new(ServiceState::new(cfg.clone()));
    let shutdown = Arc::new(AtomicBool::new(false));
    eprintln!(
        "rstype-clipboardd: 已启动 socket={} history={} x11={}",
        cfg.socket_path.display(),
        cfg.history_path.display(),
        x11::x11_available()
    );

    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let st = state.clone();
                let sd = shutdown.clone();
                std::thread::spawn(move || handle_connection(stream, st, sd));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                // 瞬时错误（EMFILE 等）不让服务退出
                eprintln!("rstype-clipboardd: accept 失败: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    let _ = std::fs::remove_file(&cfg.socket_path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::request;
    use crate::protocol::decode_list;

    fn temp_config(tag: &str) -> (ServiceConfig, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "rstype-clipd-test-{}-{}-{}",
            tag,
            std::process::id(),
            now_unix()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = ServiceConfig {
            socket_path: dir.join("clipboardd.sock"),
            history_path: dir.join("clipboard.tsv"),
            image_dir: dir.join("images"),
            retention_days: 7,
            clipboard_enabled: true,
            use_x11: false,
        };
        (cfg, dir)
    }

    fn start(cfg: ServiceConfig) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let sock = cfg.socket_path.clone();
        let shutdown = Arc::new(AtomicBool::new(false));
        let sd = shutdown.clone();
        let handle = std::thread::spawn(move || {
            let _ = serve(cfg);
        });
        for _ in 0..100 {
            if UnixStream::connect(&sock).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // shutdown 由 SHUTDOWN 请求置位，这里单独返回只用于观察
        let _ = sd;
        (shutdown, handle)
    }

    #[test]
    fn ipc_history_lifecycle_and_persistence() {
        let (cfg, dir) = temp_config("life");
        let sock = cfg.socket_path.clone();
        let history_path = cfg.history_path.clone();
        let (_sd, handle) = start(cfg);

        assert_eq!(request(&sock, "PING").unwrap(), "PONG");
        assert_eq!(request(&sock, &Request::AddText("第一条".into()).encode()).unwrap(), "OK");
        assert_eq!(request(&sock, &Request::AddText("第二条\n带换行".into()).encode()).unwrap(), "OK");
        let list = request(&sock, &Request::List.encode()).unwrap();
        let entries = decode_list(&list).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "第二条\n带换行");

        // 置顶 -> 排到最前并持久化
        assert_eq!(request(&sock, &Request::TogglePin("第一条".into()).encode()).unwrap(), "OK");
        let entries = decode_list(&request(&sock, &Request::List.encode()).unwrap()).unwrap();
        assert!(entries[0].pinned && entries[0].text == "第一条");
        // 状态
        let st = request(&sock, &Request::Status.encode()).unwrap();
        assert!(st.starts_with("STATUS\t1\t2\t7"), "{st}");
        // 删除
        assert_eq!(request(&sock, &Request::Delete("第二条\n带换行".into()).encode()).unwrap(), "OK");
        assert_eq!(decode_list(&request(&sock, &Request::List.encode()).unwrap()).unwrap().len(), 1);
        // 落盘内容与内存一致
        let loaded = ClipboardHistory::from_file(&history_path, 7);
        assert_eq!(loaded.entries().len(), 1);
        assert_eq!(loaded.entries()[0].text, "第一条");
        // 清空
        assert_eq!(request(&sock, &Request::Clear.encode()).unwrap(), "OK");
        assert!(decode_list(&request(&sock, &Request::List.encode()).unwrap()).unwrap().is_empty());
        assert!(ClipboardHistory::from_file(&history_path, 7).entries().is_empty());

        // 同步接口（无 X11 时仍返回当前列表）
        assert_eq!(request(&sock, &Request::AddText("同步前".into()).encode()).unwrap(), "OK");
        let synced = decode_list(&request(&sock, &Request::Sync.encode()).unwrap()).unwrap();
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].text, "同步前");

        // 未知请求返回 ERR
        let bad = request(&sock, "NOPE").unwrap();
        assert!(bad.starts_with("ERR\t"));

        assert_eq!(request(&sock, &Request::Shutdown.encode()).unwrap(), "OK");
        handle.join().unwrap();
        assert!(!sock.exists(), "退出后应清理 socket");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_reloads_history_from_disk() {
        let (cfg, dir) = temp_config("restart");
        let sock = cfg.socket_path.clone();
        let history_path = cfg.history_path.clone();
        let (_sd1, h1) = start(cfg.clone());
        assert_eq!(request(&sock, &Request::AddText("重启后还在".into()).encode()).unwrap(), "OK");
        assert_eq!(request(&sock, &Request::Shutdown.encode()).unwrap(), "OK");
        h1.join().unwrap();

        let (_sd2, h2) = start(cfg);
        let entries = decode_list(&request(&sock, &Request::List.encode()).unwrap()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "重启后还在");
        assert!(history_path.exists());
        assert_eq!(request(&sock, &Request::Shutdown.encode()).unwrap(), "OK");
        h2.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
