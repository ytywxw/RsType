//! RsType 独立剪贴板服务（Phase R RF-05）。
//!
//! 把原先内嵌在 `addon/rstype.cpp` 里的 X11 剪贴板读取、PNG 落盘、图片写回与
//! Ctrl+V 注入、剪贴板历史持久化拆成独立进程 `rstype-clipboardd`：
//! - X11 文本/PNG/INCR 读写（运行时 dlopen libX11/libXtst，无编译期依赖）
//! - 历史 50 条 / 保留天数 / 置顶 / 删除 / 清空，持久化格式与旧版 `clipboard.tsv` 兼容
//! - Unix socket IPC：`~/.cache/rstype/clipboardd.sock`（`RSTYPE_CLIPBOARDD_SOCK` 可覆盖）
//! - addon 通过 `SYNC` 取回完整历史，服务不可达时由引擎显示降级提示，不影响打字

pub mod client;
pub mod protocol;
pub mod server;
pub mod x11;

use std::path::PathBuf;

/// 默认 IPC socket 路径：`$RSTYPE_CLIPBOARDD_SOCK` 优先，否则 `$XDG_CACHE_HOME/rstype/clipboardd.sock`。
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RSTYPE_CLIPBOARDD_SOCK") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    rstype_core::paths::cache_dir().join("clipboardd.sock")
}
