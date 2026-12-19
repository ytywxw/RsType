//! 剪贴板服务客户端（一次请求一个短连接）。

use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use crate::protocol::{read_frame, write_frame};

pub fn request(socket: &Path, payload: &str) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    write_frame(&mut stream, payload.as_bytes())?;
    let frame = read_frame(&mut stream)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "服务端未返回数据"))?;
    Ok(String::from_utf8_lossy(&frame).into_owned())
}

pub fn is_running(socket: &Path) -> bool {
    matches!(request(socket, "PING"), Ok(r) if r == "PONG")
}
