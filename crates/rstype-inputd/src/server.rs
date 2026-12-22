//! `org.rstype.Input` 服务状态、addon 适配层 Unix socket 监听与 D-Bus 方法分派（RF-07）。
//!
//! 两个入口：`rstype-inputd serve` 同时启动 Unix socket 适配层监听（addon 连接）与
//! 会话总线 `org.rstype.Input` 对象（`SetMode`/`Mode`/`Version`/`Status`/`Ping`）。
//! 模式下发路径：D-Bus `SetMode` → 广播 `SET_MODE\t<cn|en>` → addon 在下一次按键前应用。

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::dbus::Reply;
use crate::protocol::{mode_display, normalize_mode, parse_line, resolve_set_mode};

pub const BUS_NAME: &str = "org.rstype.Input";
pub const OBJECT_PATH: &str = "/org/rstype/Input";
pub const INTERFACE: &str = "org.rstype.Input";

/// 默认适配层 socket：`$XDG_CACHE_HOME/rstype/inputd.sock`（`RSTYPE_INPUTD_SOCK` 可覆盖）。
pub fn default_socket_path() -> PathBuf {
    match std::env::var_os("RSTYPE_INPUTD_SOCK").filter(|v| !v.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => rstype_core::paths::cache_dir().join("inputd.sock"),
    }
}

struct Client {
    id: u64,
    writer: Mutex<UnixStream>,
}

pub struct ServiceState {
    sock_path: PathBuf,
    version: String,
    mode: Mutex<String>,
    clients: Mutex<Vec<Arc<Client>>>,
    next_id: AtomicU64,
}

impl ServiceState {
    pub fn new(sock_path: PathBuf) -> Self {
        Self {
            sock_path,
            version: env!("CARGO_PKG_VERSION").to_string(),
            mode: Mutex::new("unknown".to_string()),
            clients: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn socket_path(&self) -> &Path {
        &self.sock_path
    }

    fn mode_wire(&self) -> String {
        self.mode
            .lock()
            .map(|m| m.clone())
            .unwrap_or_else(|_| "unknown".to_string())
    }

    fn set_mode_wire(&self, wire: &str) {
        if let Ok(mut m) = self.mode.lock() {
            *m = wire.to_string();
        }
    }

    fn client_count(&self) -> usize {
        self.clients.lock().map(|c| c.len()).unwrap_or(0)
    }

    fn add_client(&self, writer: UnixStream) -> (u64, Arc<Client>) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let client = Arc::new(Client {
            id,
            writer: Mutex::new(writer),
        });
        if let Ok(mut list) = self.clients.lock() {
            list.push(client.clone());
        }
        (id, client)
    }

    fn remove_client(&self, id: u64) {
        if let Ok(mut list) = self.clients.lock() {
            list.retain(|c| c.id != id);
        }
    }

    /// 向所有已连接适配层广播 SET_MODE；返回成功写入的连接数。
    pub fn broadcast_set_mode(&self, wire: &str) -> usize {
        let clients: Vec<Arc<Client>> = self
            .clients
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default();
        let line = format!("SET_MODE\t{}\n", wire);
        let mut sent = 0usize;
        for c in clients {
            if let Ok(mut w) = c.writer.lock() {
                if w.write_all(line.as_bytes()).is_ok() && w.flush().is_ok() {
                    sent += 1;
                }
            }
        }
        sent
    }

    fn reply_to(&self, client: &Client, line: &str) {
        if let Ok(mut w) = client.writer.lock() {
            let _ = w.write_all(line.as_bytes());
            let _ = w.flush();
        }
    }

    fn handle_adapter_line(&self, client: &Arc<Client>, line: &str) {
        let (cmd, args) = parse_line(line);
        match cmd {
            "HELLO" => {
                if let Some(raw) = args.get(1).or_else(|| args.first()) {
                    if let Some(wire) = normalize_mode(raw) {
                        self.set_mode_wire(wire);
                    }
                }
                self.reply_to(client, &format!("OK\t{}\n", self.mode_wire()));
            }
            "MODE" => {
                if let Some(raw) = args.first() {
                    if let Some(wire) = normalize_mode(raw) {
                        self.set_mode_wire(wire);
                    }
                }
            }
            "OK" => {
                if let Some(raw) = args.first() {
                    if let Some(wire) = normalize_mode(raw) {
                        self.set_mode_wire(wire);
                    }
                }
            }
            "PING" => self.reply_to(client, "PONG\n"),
            _ => {}
        }
    }

    /// D-Bus 方法分派。
    pub fn dispatch(&self, member: &str, args: &[String]) -> Reply {
        match member {
            "Version" => Reply::Str(self.version.clone()),
            "Mode" => Reply::Str(mode_display(&self.mode_wire()).to_string()),
            "Status" => Reply::Str(format!(
                "mode={};clients={}",
                mode_display(&self.mode_wire()),
                self.client_count()
            )),
            "Ping" => Reply::Str("pong".to_string()),
            "SetMode" => {
                let Some(raw) = args.first() else {
                    return Reply::Error(
                        "org.rstype.Input.Error.InvalidArgs",
                        "SetMode expects one string argument: chinese | english | zh | en | toggle"
                            .to_string(),
                    );
                };
                let current = self.mode_wire();
                let Some(wire) = resolve_set_mode(raw, &current) else {
                    return Reply::Error(
                        "org.rstype.Input.Error.InvalidArgs",
                        format!("unsupported mode: {raw}"),
                    );
                };
                let sent = self.broadcast_set_mode(wire);
                if sent == 0 {
                    // 没有适配层连接：不改变状态，返回 false 让调用方知道未下发
                    return Reply::Bool(false);
                }
                self.set_mode_wire(wire);
                Reply::Bool(true)
            }
            other => Reply::Error(
                "org.freedesktop.DBus.Error.UnknownMethod",
                format!("unknown method: {other}"),
            ),
        }
    }
}

/// 绑定适配层 Unix socket 并启动 accept 线程。
pub fn start_adapter_listener(state: Arc<ServiceState>) -> Result<(), String> {
    let path = state.socket_path().to_path_buf();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| format!("绑定 {} 失败: {e}", path.display()))?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    std::thread::Builder::new()
        .name("rstype-inputd-adapter".to_string())
        .spawn(move || {
            for conn in listener.incoming() {
                let Ok(stream) = conn else {
                    continue;
                };
                let Ok(read_half) = stream.try_clone() else {
                    continue;
                };
                let (id, client) = state.add_client(stream);
                let state2 = state.clone();
                let _ = std::thread::Builder::new()
                    .name(format!("rstype-inputd-client-{id}"))
                    .spawn(move || {
                        let reader = BufReader::new(read_half);
                        for line in reader.lines() {
                            let Ok(line) = line else {
                                break;
                            };
                            if line.is_empty() {
                                continue;
                            }
                            state2.handle_adapter_line(&client, &line);
                        }
                        state2.remove_client(id);
                    });
            }
        })
        .map_err(|e| format!("启动适配层监听线程失败: {e}"))?;
    Ok(())
}

/// 供测试使用：连接适配层 socket 并等待服务就绪（最多约 1 秒）。
pub fn wait_for_socket(path: &Path) -> bool {
    for _ in 0..50 {
        if path.exists() && UnixStream::connect(path).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn temp_sock(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rstype-inputd-{}-{}-{}.sock",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn dispatch_without_adapter() {
        let state = ServiceState::new(temp_sock("dispatch"));
        assert!(matches!(state.dispatch("Version", &[]), Reply::Str(v) if !v.is_empty()));
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "unknown"));
        assert!(matches!(
            state.dispatch("SetMode", &["english".to_string()]),
            Reply::Bool(false)
        ));
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "unknown"));
        assert!(matches!(
            state.dispatch("SetMode", &["klingon".to_string()]),
            Reply::Error(name, _) if name == "org.rstype.Input.Error.InvalidArgs"
        ));
        assert!(matches!(
            state.dispatch("SetMode", &[]),
            Reply::Error(name, _) if name == "org.rstype.Input.Error.InvalidArgs"
        ));
        // 无适配层连接时 toggle/zh 同样不改变状态、返回 false
        assert!(matches!(
            state.dispatch("SetMode", &["toggle".to_string()]),
            Reply::Bool(false)
        ));
        assert!(matches!(
            state.dispatch("SetMode", &["zh".to_string()]),
            Reply::Bool(false)
        ));
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "unknown"));
        assert!(matches!(state.dispatch("Bogus", &[]), Reply::Error(..)));
    }

    #[test]
    fn adapter_handshake_and_set_mode_roundtrip() {
        let sock = temp_sock("roundtrip");
        let state = Arc::new(ServiceState::new(sock.clone()));
        start_adapter_listener(state.clone()).unwrap();
        // 等监听就绪
        let mut stream = None;
        for _ in 0..50 {
            if let Ok(s) = UnixStream::connect(&sock) {
                stream = Some(s);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut stream = stream.expect("connect adapter socket");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.write_all(b"HELLO\t4321\tcn\n").unwrap();
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"OK\tcn\n");
        // 等状态线程收录 client
        for _ in 0..50 {
            if state.client_count() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "chinese"));
        assert!(matches!(
            state.dispatch("SetMode", &["english".to_string()]),
            Reply::Bool(true)
        ));
        let mut buf2 = [0u8; 64];
        let n = stream.read(&mut buf2).unwrap();
        assert_eq!(&buf2[..n], b"SET_MODE\ten\n");
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "english"));
        // 适配层确认
        stream.write_all(b"OK\ten\n").unwrap();
        // 适配层上报切换
        stream.write_all(b"MODE\tcn\n").unwrap();
        for _ in 0..50 {
            if matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "chinese") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "chinese"));
        assert!(
            matches!(state.dispatch("Status", &[]), Reply::Str(v) if v.contains("clients=1") && v.contains("mode=chinese"))
        );
        // 断开后 client 被清理
        drop(stream);
        for _ in 0..50 {
            if state.client_count() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state.client_count(), 0);
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn set_mode_aliases_and_toggle_roundtrip() {
        let sock = temp_sock("aliases");
        let state = Arc::new(ServiceState::new(sock.clone()));
        start_adapter_listener(state.clone()).unwrap();
        let mut stream = None;
        for _ in 0..50 {
            if let Ok(s) = UnixStream::connect(&sock) {
                stream = Some(s);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut stream = stream.expect("connect adapter socket");
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        stream.write_all(b"HELLO\t7001\tcn\n").unwrap();
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"OK\tcn\n");
        for _ in 0..50 {
            if state.client_count() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // zh 别名：中文（已中文仍下发并返回 true）
        assert!(matches!(state.dispatch("SetMode", &["zh".to_string()]), Reply::Bool(true)));
        let n = stream.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"SET_MODE\tcn\n");
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "chinese"));
        // toggle：中文 → 英文
        assert!(matches!(state.dispatch("SetMode", &["toggle".to_string()]), Reply::Bool(true)));
        let n = stream.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"SET_MODE\ten\n");
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "english"));
        // toggle：英文 → 中文
        assert!(matches!(state.dispatch("SetMode", &["TOGGLE".to_string()]), Reply::Bool(true)));
        let n = stream.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"SET_MODE\tcn\n");
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "chinese"));
        // en 别名
        assert!(matches!(state.dispatch("SetMode", &[" en ".to_string()]), Reply::Bool(true)));
        let n = stream.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"SET_MODE\ten\n");
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "english"));
        // 非法参数：报错且模式不变
        assert!(matches!(
            state.dispatch("SetMode", &["klingon".to_string()]),
            Reply::Error(name, _) if name == "org.rstype.Input.Error.InvalidArgs"
        ));
        assert!(matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "english"));
        // 适配层上报后 toggle 依据最新模式
        stream.write_all(b"MODE\tcn\n").unwrap();
        for _ in 0..50 {
            if matches!(state.dispatch("Mode", &[]), Reply::Str(v) if v == "chinese") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(state.dispatch("SetMode", &["toggle".to_string()]), Reply::Bool(true)));
        let n = stream.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"SET_MODE\ten\n");
        let status = match state.dispatch("Status", &[]) {
            Reply::Str(v) => v,
            _ => String::new(),
        };
        assert!(status.contains("clients=1") && status.contains("mode=english"), "{status}");
        drop(stream);
        for _ in 0..50 {
            if state.client_count() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&sock);
    }
}
