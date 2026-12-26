//! 剪贴板服务 IPC 协议：长度前缀（u32 大端）+ UTF-8 文本负载。
//!
//! 客户端每次连接发送一条请求帧、读取一条响应帧后关闭（无状态短连接）。
//! 字符串参数（文本内容/图片路径/错误信息）一律小写十六进制编码，避免换行、制表符或
//! 任意二进制内容破坏按行分帧。

use std::io::{self, Read, Write};

use rstype_core::engine::ClipEntry;

/// 单帧最大字节数（50 条 × 2000 字 × 2 倍 hex + 元数据，留余量）。
pub const MAX_FRAME: usize = 8 * 1024 * 1024;

pub fn write_frame<W: Write>(w: &mut W, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame too large"));
    }
    w.write_all(&(payload.len() as u32).to_be_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

pub fn read_frame<R: Read>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

pub fn hex_encode(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &b in data {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

pub fn hex_str_encode(s: &str) -> String {
    hex_encode(s.as_bytes())
}

pub fn hex_str_decode(s: &str) -> Option<String> {
    let bytes = hex_decode(s)?;
    String::from_utf8(bytes).ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Ping,
    Status,
    /// 读取当前 X11 CLIPBOARD 并记入历史，回复 `ENTRY ...` / `NONE`。
    Read,
    /// 读取当前 X11 CLIPBOARD 后回复完整历史列表（v 面板打开时一次往返）。
    Sync,
    /// 仅返回历史列表，不读 X11。
    List,
    AddText(String),
    AddImage(String),
    Delete(String),
    TogglePin(String),
    Clear,
    /// 把图片设为 CLIPBOARD 所有者（不粘贴）。
    CopyImage(String),
    /// 把图片设为 CLIPBOARD 所有者并异步触发 Ctrl+V 粘贴。
    PasteImage(String),
    /// 把文本设为 CLIPBOARD 所有者（不写入剪贴板历史；供语音结果可选复制/预设文本写入）。
    CopyText(String),
    Shutdown,
}

impl Request {
    pub fn encode(&self) -> String {
        match self {
            Request::Ping => "PING".to_string(),
            Request::Status => "STATUS".to_string(),
            Request::Read => "READ".to_string(),
            Request::Sync => "SYNC".to_string(),
            Request::List => "LIST".to_string(),
            Request::AddText(s) => format!("ADD_TEXT\t{}", hex_str_encode(s)),
            Request::AddImage(s) => format!("ADD_IMAGE\t{}", hex_str_encode(s)),
            Request::Delete(s) => format!("DELETE\t{}", hex_str_encode(s)),
            Request::TogglePin(s) => format!("TOGGLE_PIN\t{}", hex_str_encode(s)),
            Request::Clear => "CLEAR".to_string(),
            Request::CopyImage(s) => format!("COPY_IMAGE\t{}", hex_str_encode(s)),
            Request::PasteImage(s) => format!("PASTE_IMAGE\t{}", hex_str_encode(s)),
            Request::CopyText(s) => format!("COPY_TEXT\t{}", hex_str_encode(s)),
            Request::Shutdown => "SHUTDOWN".to_string(),
        }
    }

    pub fn decode(payload: &str) -> Option<Request> {
        let mut parts = payload.splitn(2, '\t');
        let cmd = parts.next()?;
        let arg = parts.next();
        let need_arg = |arg: Option<&str>| -> Option<String> {
            hex_str_decode(arg?)
        };
        Some(match cmd {
            "PING" => Request::Ping,
            "STATUS" => Request::Status,
            "READ" => Request::Read,
            "SYNC" => Request::Sync,
            "LIST" => Request::List,
            "ADD_TEXT" => Request::AddText(need_arg(arg)?),
            "ADD_IMAGE" => Request::AddImage(need_arg(arg)?),
            "DELETE" => Request::Delete(need_arg(arg)?),
            "TOGGLE_PIN" => Request::TogglePin(need_arg(arg)?),
            "CLEAR" => Request::Clear,
            "COPY_IMAGE" => Request::CopyImage(need_arg(arg)?),
            "PASTE_IMAGE" => Request::PasteImage(need_arg(arg)?),
            "COPY_TEXT" => Request::CopyText(need_arg(arg)?),
            "SHUTDOWN" => Request::Shutdown,
            _ => return None,
        })
    }
}

/// 读取回复：`ENTRY\tTEXT\t<hex>` / `ENTRY\tIMAGE\t<hex path>` / `NONE` / `ERR\t<hex>` / ...
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadReply {
    Text(String),
    Image(String),
    None,
}

pub fn encode_read_text(s: &str) -> String {
    format!("ENTRY\tTEXT\t{}", hex_str_encode(s))
}

pub fn encode_read_image(path: &str) -> String {
    format!("ENTRY\tIMAGE\t{}", hex_str_encode(path))
}

pub fn decode_read_reply(payload: &str) -> Option<ReadReply> {
    if payload == "NONE" {
        return Some(ReadReply::None);
    }
    let mut parts = payload.splitn(3, '\t');
    match (parts.next()?, parts.next()?, parts.next()) {
        ("ENTRY", "TEXT", Some(h)) => Some(ReadReply::Text(hex_str_decode(h)?)),
        ("ENTRY", "IMAGE", Some(h)) => Some(ReadReply::Image(hex_str_decode(h)?)),
        _ => None,
    }
}

/// 列表线协议：`LIST` 或 `LIST\n` 后每行一条 `<KIND>\t<hex key>\t<pinned 0/1>\t<ts>`。
pub fn encode_list(entries: &[ClipEntry]) -> String {
    let mut out = String::from("LIST");
    for e in entries {
        out.push('\n');
        out.push_str(if e.image.is_some() { "IMAGE" } else { "TEXT" });
        out.push('\t');
        out.push_str(&hex_str_encode(&e.text));
        out.push('\t');
        out.push_str(if e.pinned { "1" } else { "0" });
        out.push('\t');
        out.push_str(&e.ts.to_string());
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireEntry {
    pub text: String,
    pub pinned: bool,
    pub ts: u64,
    pub is_image: bool,
}

pub fn decode_list(payload: &str) -> Option<Vec<WireEntry>> {
    let mut lines = payload.lines();
    if lines.next()? != "LIST" {
        return None;
    }
    let mut out = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let kind = parts.next()?;
        let text = hex_str_decode(parts.next()?)?;
        let pinned = parts.next()? == "1";
        let ts = parts.next()?.parse::<u64>().ok()?;
        let is_image = match kind {
            "TEXT" => false,
            "IMAGE" => true,
            _ => return None,
        };
        out.push(WireEntry { text, pinned, ts, is_image });
    }
    Some(out)
}

pub fn encode_err(msg: &str) -> String {
    format!("ERR\t{}", hex_str_encode(msg))
}

/// 解析 `ERR\t<hex>` 返回错误信息。
pub fn decode_err(payload: &str) -> Option<String> {
    let rest = payload.strip_prefix("ERR\t")?;
    Some(hex_str_decode(rest).unwrap_or_else(|| "error".to_string()))
}

pub fn encode_status(enabled: bool, entries: usize, retention_days: u64) -> String {
    format!(
        "STATUS\t{}\t{}\t{}",
        if enabled { 1 } else { 0 },
        entries,
        retention_days
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn hex_roundtrip_and_invalid() {
        assert_eq!(hex_str_encode("你好\n\t"), "e4bda0e5a5bd0a09");
        assert_eq!(hex_str_decode("E4BDA0E5A5BD0A09").unwrap(), "你好\n\t");
        assert!(hex_decode("0").is_none());
        assert!(hex_decode("zz").is_none());
        assert!(hex_str_decode("ff").is_none());
    }

    #[test]
    fn request_roundtrip_all() {
        let reqs = vec![
            Request::Ping,
            Request::Status,
            Request::Read,
            Request::Sync,
            Request::List,
            Request::AddText("第一行\n第二行".to_string()),
            Request::AddImage("/tmp/a.png".to_string()),
            Request::Delete("key\twith\ttab".to_string()),
            Request::TogglePin("置顶".to_string()),
            Request::Clear,
            Request::CopyImage("/tmp/b.png".to_string()),
            Request::PasteImage("/tmp/c.png".to_string()),
            Request::CopyText("语音结果\n第二行".to_string()),
            Request::Shutdown,
        ];
        for r in reqs {
            let line = r.encode();
            assert!(!line.contains('\n'));
            assert_eq!(Request::decode(&line).unwrap(), r);
        }
        assert!(Request::decode("NOPE").is_none());
        assert!(Request::decode("DELETE").is_none());
        assert!(Request::decode("COPY_TEXT").is_none());
    }

    #[test]
    fn frames_roundtrip_and_reject_oversize() {
        let payload = "LIST\n你好".as_bytes();
        let mut buf = Vec::new();
        write_frame(&mut buf, payload).unwrap();
        let mut cur = Cursor::new(buf);
        let got = read_frame(&mut cur).unwrap().unwrap();
        assert_eq!(got, payload);
        assert!(read_frame(&mut cur).unwrap().is_none());

        let mut bad = Vec::new();
        bad.extend_from_slice(&((MAX_FRAME + 1) as u32).to_be_bytes());
        let mut cur = Cursor::new(bad);
        assert!(read_frame(&mut cur).is_err());
    }

    #[test]
    fn list_roundtrip() {
        let entries = vec![
            ClipEntry { text: "文本\t带制表\n换行".to_string(), pinned: true, ts: 123, image: None },
            ClipEntry { text: "/tmp/img-1x1-x.png".to_string(), pinned: false, ts: 456, image: Some("/tmp/img-1x1-x.png".to_string()) },
        ];
        let encoded = encode_list(&entries);
        let decoded = decode_list(&encoded).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].text, entries[0].text);
        assert!(decoded[0].pinned);
        assert!(!decoded[0].is_image);
        assert!(decoded[1].is_image);
        assert_eq!(decoded[1].ts, 456);
        assert_eq!(decode_list("LIST").unwrap().len(), 0);
        assert!(decode_list("NOPE").is_none());
    }
}
