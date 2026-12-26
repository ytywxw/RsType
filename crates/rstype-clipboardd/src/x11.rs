//! X11 剪贴板读写（零第三方依赖，运行时 `dlopen` libX11.so.6 / libXtst.so.6）。
//!
//! 实现从原 `addon/rstype.cpp` 迁移而来，同样支持：
//! - 读取 CLIPBOARD 的 UTF8_STRING / XA_STRING / image/png，含 INCR 大数据块；
//! - PNG 落盘到 `~/.local/share/rstype/clipboard-images/img-<w>x<h>-<hash>.png`；
//! - 成为 CLIPBOARD 选择所有者写回 PNG（含 INCR 分块）；
//! - 通过 XTest 异步注入 Ctrl+V 完成图片粘贴。
//!
//! libX11/libXtst 在运行时加载，找不到或没有 DISPLAY 时调用方会按「服务可用但无 X11」降级，
//! 不会影响服务进程启动与其他命令。

use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub type Display = c_void;
pub type Window = c_ulong;
pub type Atom = c_ulong;

const NONE: c_ulong = 0;
const CURRENT_TIME: c_ulong = 0;
const PROPERTY_CHANGE_MASK: c_long = 1 << 22;
const PROPERTY_NEW_VALUE: c_int = 0;
const PROPERTY_DELETE: c_int = 1;
const PROP_MODE_REPLACE: c_int = 0;
const XA_STRING: Atom = 31;
const XA_ATOM: Atom = 4;
const ANY_PROPERTY_TYPE: Atom = 0;
const SELECTION_NOTIFY: c_int = 31;
const SELECTION_REQUEST: c_int = 30;
const SELECTION_CLEAR: c_int = 29;
const PROPERTY_NOTIFY: c_int = 28;

const XK_V: c_ulong = 0x0076;
const MODIFIER_KEYSYMS: [c_ulong; 8] = [
    0xffe1, // Shift_L
    0xffe2, // Shift_R
    0xffe3, // Control_L
    0xffe4, // Control_R
    0xffe9, // Alt_L
    0xffea, // Alt_R
    0xffeb, // Super_L
    0xffec, // Super_R
];
const XK_CONTROL_L: c_ulong = 0xffe3;

#[repr(C)]
struct XSelectionRequestEvent {
    r#type: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    owner: Window,
    requestor: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
    time: c_ulong,
}

#[repr(C)]
struct XSelectionEvent {
    r#type: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    requestor: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
    time: c_ulong,
}

#[repr(C)]
struct XPropertyEvent {
    r#type: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: Window,
    atom: Atom,
    time: c_ulong,
    state: c_int,
}

/// XEvent 联合体在 LP64 上为 24 个 long = 192 字节（x86_64 / aarch64 一致）。
#[repr(C)]
struct XEvent {
    data: [u64; 24],
}

impl XEvent {
    fn zeroed() -> Self {
        Self { data: [0; 24] }
    }
    fn kind(&self) -> c_int {
        // SAFETY: 事件联合体首字段为 int type。
        unsafe { *(self.data.as_ptr() as *const c_int) }
    }
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 0x001;

extern "C" {
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
}

#[link(name = "dl")]
extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;

type XErrorHandler = unsafe extern "C" fn(*mut Display, *mut c_void) -> c_int;

#[derive(Clone, Copy)]
struct Xlib {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut Display,
    close_display: unsafe extern "C" fn(*mut Display) -> c_int,
    default_root_window: unsafe extern "C" fn(*mut Display) -> Window,
    create_simple_window:
        unsafe extern "C" fn(*mut Display, Window, c_int, c_int, c_uint, c_uint, c_uint, c_ulong, c_ulong) -> Window,
    destroy_window: unsafe extern "C" fn(*mut Display, Window) -> c_int,
    select_input: unsafe extern "C" fn(*mut Display, Window, c_long) -> c_int,
    intern_atom: unsafe extern "C" fn(*mut Display, *const c_char, c_int) -> Atom,
    delete_property: unsafe extern "C" fn(*mut Display, Window, Atom) -> c_int,
    convert_selection: unsafe extern "C" fn(*mut Display, Atom, Atom, Atom, Window, c_ulong) -> c_int,
    flush: unsafe extern "C" fn(*mut Display) -> c_int,
    pending: unsafe extern "C" fn(*mut Display) -> c_int,
    next_event: unsafe extern "C" fn(*mut Display, *mut XEvent) -> c_int,
    get_window_property: unsafe extern "C" fn(
        *mut Display,
        Window,
        Atom,
        c_long,
        c_long,
        c_int,
        Atom,
        *mut Atom,
        *mut c_int,
        *mut c_ulong,
        *mut c_ulong,
        *mut *mut u8,
    ) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    change_property:
        unsafe extern "C" fn(*mut Display, Window, Atom, Atom, c_int, c_int, *const u8, c_int) -> c_int,
    set_selection_owner: unsafe extern "C" fn(*mut Display, Atom, Window, c_ulong) -> c_int,
    get_selection_owner: unsafe extern "C" fn(*mut Display, Atom) -> Window,
    send_event: unsafe extern "C" fn(*mut Display, Window, c_int, c_long, *mut XEvent) -> c_int,
    sync: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
    keysym_to_keycode: unsafe extern "C" fn(*mut Display, c_ulong) -> u8,
    connection_number: unsafe extern "C" fn(*mut Display) -> c_int,
    query_keymap: unsafe extern "C" fn(*mut Display, *mut c_char) -> c_int,
    init_threads: unsafe extern "C" fn() -> c_int,
    set_error_handler: unsafe extern "C" fn(XErrorHandler) -> *mut c_void,
}

#[derive(Clone, Copy)]
struct Xtst {
    fake_key_event: unsafe extern "C" fn(*mut Display, c_uint, c_int, c_ulong) -> c_int,
}

static XLIB: OnceLock<Option<Xlib>> = OnceLock::new();
static XTST: OnceLock<Option<Xtst>> = OnceLock::new();

unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &str) -> Option<T> {
    let c = CString::new(name).ok()?;
    let p = unsafe { dlsym(handle, c.as_ptr()) };
    if p.is_null() {
        return None;
    }
    if std::mem::size_of::<T>() != std::mem::size_of::<*mut c_void>() {
        return None;
    }
    Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
}

fn load_xlib() -> Option<Xlib> {
    let name = CString::new("libX11.so.6").ok()?;
    let h = unsafe { dlopen(name.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
    if h.is_null() {
        return None;
    }
    unsafe {
        Some(Xlib {
            open_display: load_sym(h, "XOpenDisplay")?,
            close_display: load_sym(h, "XCloseDisplay")?,
            default_root_window: load_sym(h, "XDefaultRootWindow")?,
            create_simple_window: load_sym(h, "XCreateSimpleWindow")?,
            destroy_window: load_sym(h, "XDestroyWindow")?,
            select_input: load_sym(h, "XSelectInput")?,
            intern_atom: load_sym(h, "XInternAtom")?,
            delete_property: load_sym(h, "XDeleteProperty")?,
            convert_selection: load_sym(h, "XConvertSelection")?,
            flush: load_sym(h, "XFlush")?,
            pending: load_sym(h, "XPending")?,
            next_event: load_sym(h, "XNextEvent")?,
            get_window_property: load_sym(h, "XGetWindowProperty")?,
            free: load_sym(h, "XFree")?,
            change_property: load_sym(h, "XChangeProperty")?,
            set_selection_owner: load_sym(h, "XSetSelectionOwner")?,
            get_selection_owner: load_sym(h, "XGetSelectionOwner")?,
            send_event: load_sym(h, "XSendEvent")?,
            sync: load_sym(h, "XSync")?,
            keysym_to_keycode: load_sym(h, "XKeysymToKeycode")?,
            connection_number: load_sym(h, "XConnectionNumber")?,
            query_keymap: load_sym(h, "XQueryKeymap")?,
            init_threads: load_sym(h, "XInitThreads")?,
            set_error_handler: load_sym(h, "XSetErrorHandler")?,
        })
    }
}

fn load_xtst() -> Option<Xtst> {
    let name = CString::new("libXtst.so.6").ok()?;
    let h = unsafe { dlopen(name.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
    if h.is_null() {
        return None;
    }
    unsafe {
        Some(Xtst { fake_key_event: load_sym(h, "XTestFakeKeyEvent")? })
    }
}

fn xlib() -> Option<&'static Xlib> {
    XLIB.get_or_init(load_xlib).as_ref()
}

fn xtst() -> Option<&'static Xtst> {
    XTST.get_or_init(load_xtst).as_ref()
}

/// 异步 X 错误直接忽略（例如对端窗口已销毁时的 BadWindow），避免默认处理器终止服务进程。
unsafe extern "C" fn ignore_x_error(_d: *mut Display, _ev: *mut c_void) -> c_int {
    0
}

/// 进程内初始化（XInitThreads + 静默 X 错误处理），可重复调用。
pub fn ensure_init() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        if let Some(x) = xlib() {
            unsafe {
                let _ = (x.init_threads)();
                let _ = (x.set_error_handler)(ignore_x_error);
            }
        }
    });
}

/// 是否有可用的 Xlib 与 DISPLAY。
pub fn x11_available() -> bool {
    ensure_init();
    let Some(x) = xlib() else {
        return false;
    };
    unsafe {
        let d = (x.open_display)(std::ptr::null());
        if d.is_null() {
            return false;
        }
        let _ = (x.close_display)(d);
    }
    true
}

struct DisplayHandle {
    x: &'static Xlib,
    d: *mut Display,
}

impl DisplayHandle {
    fn open() -> Option<Self> {
        ensure_init();
        let x = xlib()?;
        unsafe {
            // 只使用 DISPLAY/环境指定的显示；不硬编码回退 :0——Wayland 会话无 XWayland
            // 时不应连接到本机可能存在的其它 :0 X 服务。
            let d = (x.open_display)(std::ptr::null());
            if d.is_null() {
                None
            } else {
                Some(Self { x, d })
            }
        }
    }
}

impl Drop for DisplayHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.x.close_display)(self.d);
        }
    }
}

fn intern(x: &Xlib, d: *mut Display, name: &str) -> Atom {
    match CString::new(name) {
        Ok(c) => unsafe { (x.intern_atom)(d, c.as_ptr(), 0) },
        Err(_) => NONE,
    }
}

/// 读取系统剪贴板的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardData {
    Text(String),
    Image(String),
    Empty,
}

/// 解析 PNG IHDR 尺寸；不是 PNG 返回 None。
fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if data.len() < 24 || data[..8] != SIG {
        return None;
    }
    let be32 = |off: usize| -> u32 {
        ((data[off] as u32) << 24)
            | ((data[off + 1] as u32) << 16)
            | ((data[off + 2] as u32) << 8)
            | (data[off + 3] as u32)
    };
    let (w, h) = (be32(16), be32(20));
    if w == 0 || h == 0 || w >= 100_000 || h >= 100_000 {
        None
    } else {
        Some((w, h))
    }
}

fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// 把 PNG 字节保存到图片目录（同内容去重）；返回文件路径。
pub fn save_png(image_dir: &Path, data: &[u8]) -> Option<String> {
    let (w, h) = png_size(data)?;
    if data.len() > 16 * 1024 * 1024 {
        return None;
    }
    std::fs::create_dir_all(image_dir).ok()?;
    let name = format!("img-{w}x{h}-{:016x}.png", fnv1a(data));
    let path: PathBuf = image_dir.join(name);
    if !path.exists() {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, data).ok()?;
        std::fs::rename(&tmp, &path).ok()?;
    }
    Some(path.to_string_lossy().into_owned())
}

/// 向 CLIPBOARD 所有者请求指定 target，返回数据；支持 INCR。
unsafe fn fetch_selection(
    x: &Xlib,
    d: *mut Display,
    win: Window,
    clipboard: Atom,
    target: Atom,
    property: Atom,
    max_bytes: usize,
    timeout_ms: u64,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    unsafe {
        let _ = (x.delete_property)(d, win, property);
        let _ = (x.convert_selection)(d, clipboard, target, property, win, CURRENT_TIME);
        let _ = (x.flush)(d);
        let fd = (x.connection_number)(d);
        let mut out: Vec<u8> = Vec::new();
        let mut incr = false;
        loop {
            while (x.pending)(d) > 0 {
                let mut ev = XEvent::zeroed();
                let _ = (x.next_event)(d, &mut ev);
                let kind = ev.kind();
                if kind == SELECTION_NOTIFY {
                    let se = &*(ev.data.as_ptr() as *const XSelectionEvent);
                    if se.requestor != win || se.selection != clipboard || se.target != target {
                        continue;
                    }
                    if se.property == NONE {
                        return None;
                    }
                    let mut actual_type: Atom = 0;
                    let mut fmt: c_int = 0;
                    let mut n: c_ulong = 0;
                    let mut after: c_ulong = 0;
                    let mut data: *mut u8 = std::ptr::null_mut();
                    if (x.get_window_property)(
                        d,
                        win,
                        property,
                        0,
                        262144,
                        0,
                        ANY_PROPERTY_TYPE,
                        &mut actual_type,
                        &mut fmt,
                        &mut n,
                        &mut after,
                        &mut data,
                    ) != 0
                    {
                        return None;
                    }
                    let incr_atom = intern(x, d, "INCR");
                    if actual_type == incr_atom {
                        if !data.is_null() {
                            (x.free)(data as *mut c_void);
                        }
                        let _ = (x.delete_property)(d, win, property);
                        let _ = (x.flush)(d);
                        incr = true;
                        continue;
                    }
                    if actual_type == NONE {
                        if !data.is_null() {
                            (x.free)(data as *mut c_void);
                        }
                        return None;
                    }
                    let unit: usize = match fmt {
                        32 => 4,
                        16 => 2,
                        _ => 1,
                    };
                    if !data.is_null() {
                        let bytes = std::slice::from_raw_parts(data, n as usize * unit);
                        out.assign_from_slice(bytes);
                        (x.free)(data as *mut c_void);
                    }
                    return Some(out);
                }
                if kind == PROPERTY_NOTIFY && incr {
                    let pe = &*(ev.data.as_ptr() as *const XPropertyEvent);
                    if pe.window == win && pe.atom == property && pe.state == PROPERTY_NEW_VALUE {
                        let mut actual_type: Atom = 0;
                        let mut fmt: c_int = 0;
                        let mut n: c_ulong = 0;
                        let mut after: c_ulong = 0;
                        let mut data: *mut u8 = std::ptr::null_mut();
                        if (x.get_window_property)(
                            d,
                            win,
                            property,
                            0,
                            262144,
                            1,
                            ANY_PROPERTY_TYPE,
                            &mut actual_type,
                            &mut fmt,
                            &mut n,
                            &mut after,
                            &mut data,
                        ) == 0
                        {
                            let unit: usize = match fmt {
                                32 => 4,
                                16 => 2,
                                _ => 1,
                            };
                            if !data.is_null() {
                                let bytes = std::slice::from_raw_parts(data, n as usize * unit);
                                if out.len() + bytes.len() <= max_bytes {
                                    out.extend_from_slice(bytes);
                                }
                                (x.free)(data as *mut c_void);
                            }
                            if n == 0 {
                                return if out.is_empty() { None } else { Some(out) };
                            }
                        }
                    }
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let remain = deadline.duration_since(now).as_millis().max(1) as c_int;
            let mut pfd = PollFd { fd, events: POLLIN, revents: 0 };
            let r = poll(&mut pfd, 1, remain);
            if r < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return None;
            }
        }
    }
}

trait VecExt {
    fn assign_from_slice(&mut self, b: &[u8]);
}
impl VecExt for Vec<u8> {
    fn assign_from_slice(&mut self, b: &[u8]) {
        self.clear();
        self.extend_from_slice(b);
    }
}

/// 读取当前 X11 CLIPBOARD：优先文本（UTF8_STRING / STRING），无文本时尝试 image/png 并落盘。
pub fn read_clipboard(image_dir: &Path) -> Result<ClipboardData, String> {
    let Some(handle) = DisplayHandle::open() else {
        return Err("无法连接 X11 显示".to_string());
    };
    let x = handle.x;
    let d = handle.d;
    unsafe {
        let root = (x.default_root_window)(d);
        let win = (x.create_simple_window)(d, root, 0, 0, 1, 1, 0, 0, 0);
        if win == 0 {
            return Err("无法创建剪贴板读取窗口".to_string());
        }
        let _ = (x.select_input)(d, win, PROPERTY_CHANGE_MASK);
        let clipboard = intern(x, d, "CLIPBOARD");
        let utf8 = intern(x, d, "UTF8_STRING");
        let property = intern(x, d, "RSTYPE_CLIP_READ");
        let mut text_data = fetch_selection(x, d, win, clipboard, utf8, property, 65536, 120)
            .or_else(|| fetch_selection(x, d, win, clipboard, XA_STRING, property, 65536, 120))
            .unwrap_or_default();
        let mut text = String::new();
        if !text_data.is_empty() {
            // 过滤明显的二进制（某些程序把图片挂在 STRING 下）
            if text_data.contains(&0) {
                text_data.clear();
            } else {
                match String::from_utf8(text_data) {
                    Ok(s) if !s.is_empty() => text = s,
                    _ => {}
                }
            }
        }
        if !text.is_empty() {
            let _ = (x.destroy_window)(d, win);
            return Ok(ClipboardData::Text(text));
        }
        let png = intern(x, d, "image/png");
        if let Some(img) = fetch_selection(x, d, win, clipboard, png, property, 16 * 1024 * 1024, 300) {
            if !img.is_empty() {
                if let Some(path) = save_png(image_dir, &img) {
                    let _ = (x.destroy_window)(d, win);
                    return Ok(ClipboardData::Image(path));
                }
            }
        }
        let _ = (x.destroy_window)(d, win);
        Ok(ClipboardData::Empty)
    }
}

static OWNER_GEN: AtomicU64 = AtomicU64::new(0);

struct PendingIncr {
    req: Window,
    prop: Atom,
    off: usize,
    active: bool,
}

/// 把本地图片发布为 CLIPBOARD 所有者（支持 INCR）；`paste=true` 时异步注入 Ctrl+V。
pub fn publish_image(path: &Path, paste: bool) -> Result<(), String> {
    ensure_init();
    if xlib().is_none() {
        return Err("libX11 不可用".to_string());
    }
    let data = std::fs::read(path).map_err(|e| format!("读取图片失败: {e}"))?;
    if data.is_empty() {
        return Err("图片为空".to_string());
    }
    if png_size(&data).is_none() {
        return Err("不是有效的 PNG 图片".to_string());
    }
    let gen = OWNER_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        owner_thread(gen, data, paste);
    });
    Ok(())
}

fn owner_thread(gen: u64, data: Vec<u8>, paste: bool) {
    let Some(handle) = DisplayHandle::open() else {
        return;
    };
    let x = handle.x;
    let d = handle.d;
    unsafe {
        let root = (x.default_root_window)(d);
        let win = (x.create_simple_window)(d, root, 0, 0, 1, 1, 0, 0, 0);
        if win == 0 {
            return;
        }
        let clipboard = intern(x, d, "CLIPBOARD");
        let targets = intern(x, d, "TARGETS");
        let png = intern(x, d, "image/png");
        let incr_atom = intern(x, d, "INCR");
        let _ = (x.set_selection_owner)(d, clipboard, win, CURRENT_TIME);
        let _ = (x.flush)(d);
        if (x.get_selection_owner)(d, clipboard) != win {
            let _ = (x.destroy_window)(d, win);
            return;
        }
        if paste {
            spawn_paste_shortcut();
        }
        let mut pending = PendingIncr { req: 0, prop: 0, off: 0, active: false };
        let fd = (x.connection_number)(d);
        'outer: while OWNER_GEN.load(Ordering::SeqCst) == gen {
            while (x.pending)(d) > 0 {
                let mut ev = XEvent::zeroed();
                let _ = (x.next_event)(d, &mut ev);
                match ev.kind() {
                    SELECTION_CLEAR => {
                        break 'outer;
                    }
                    SELECTION_REQUEST => {
                        let req = &*(ev.data.as_ptr() as *const XSelectionRequestEvent);
                        let mut reply = XEvent::zeroed();
                        let reply_ev = &mut *(reply.data.as_ptr() as *mut XSelectionEvent);
                        reply_ev.r#type = SELECTION_NOTIFY;
                        reply_ev.display = req.display;
                        reply_ev.requestor = req.requestor;
                        reply_ev.selection = req.selection;
                        reply_ev.target = req.target;
                        reply_ev.time = req.time;
                        reply_ev.property = NONE;
                        if req.property != NONE {
                            if req.target == targets {
                                let list: [c_ulong; 2] = [png, targets];
                                (x.change_property)(
                                    d,
                                    req.requestor,
                                    req.property,
                                    XA_ATOM,
                                    32,
                                    PROP_MODE_REPLACE,
                                    list.as_ptr() as *const u8,
                                    2,
                                );
                                reply_ev.property = req.property;
                            } else if req.target == png {
                                if data.len() <= 100_000 {
                                    (x.change_property)(
                                        d,
                                        req.requestor,
                                        req.property,
                                        png,
                                        8,
                                        PROP_MODE_REPLACE,
                                        data.as_ptr(),
                                        data.len() as c_int,
                                    );
                                    reply_ev.property = req.property;
                                } else {
                                    let total = data.len() as c_ulong;
                                    (x.change_property)(
                                        d,
                                        req.requestor,
                                        req.property,
                                        incr_atom,
                                        32,
                                        PROP_MODE_REPLACE,
                                        &total as *const c_ulong as *const u8,
                                        1,
                                    );
                                    reply_ev.property = req.property;
                                    pending = PendingIncr {
                                        req: req.requestor,
                                        prop: req.property,
                                        off: 0,
                                        active: true,
                                    };
                                    let _ = (x.select_input)(d, req.requestor, PROPERTY_CHANGE_MASK);
                                }
                            }
                        }
                        (x.send_event)(d, req.requestor, 0, 0, &mut reply);
                        (x.flush)(d);
                    }
                    PROPERTY_NOTIFY => {
                        let pe = &*(ev.data.as_ptr() as *const XPropertyEvent);
                        if pending.active
                            && pe.window == pending.req
                            && pe.atom == pending.prop
                            && pe.state == PROPERTY_DELETE
                        {
                            if pending.off < data.len() {
                                let n = 100_000.min(data.len() - pending.off);
                                (x.change_property)(
                                    d,
                                    pending.req,
                                    pending.prop,
                                    png,
                                    8,
                                    PROP_MODE_REPLACE,
                                    data.as_ptr().add(pending.off),
                                    n as c_int,
                                );
                                pending.off += n;
                            } else {
                                (x.change_property)(
                                    d,
                                    pending.req,
                                    pending.prop,
                                    png,
                                    8,
                                    PROP_MODE_REPLACE,
                                    std::ptr::null(),
                                    0,
                                );
                                pending.active = false;
                            }
                            (x.flush)(d);
                        }
                    }
                    _ => {}
                }
            }
            let mut pfd = PollFd { fd, events: POLLIN, revents: 0 };
            let _ = poll(&mut pfd, 1, 100);
            if (x.get_selection_owner)(d, clipboard) != win {
                break 'outer;
            }
        }
        let _ = (x.destroy_window)(d, win);
    }
}

/// 把文本设为 CLIPBOARD 所有者（不写入剪贴板历史；仅内存持有，供语音结果可选复制）。
/// 文本仅保存在本进程内存与 X 选择所有权中，直到其它程序取得选择、被新的发布覆盖或服务退出；不落盘、不记日志。
pub fn publish_text(text: &str) -> Result<(), String> {
    ensure_init();
    if xlib().is_none() {
        return Err("libX11 不可用".to_string());
    }
    if text.is_empty() {
        return Err("剪贴板文本为空".to_string());
    }
    if text.len() > 65_536 {
        return Err("文本过长，无法放入剪贴板".to_string());
    }
    let gen = OWNER_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let data = text.as_bytes().to_vec();
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::spawn(move || {
        text_owner_thread(gen, data, tx);
    });
    match rx.recv_timeout(Duration::from_millis(800)) {
        Ok(r) => r,
        Err(_) => Err("设置剪贴板文本超时".to_string()),
    }
}

fn text_owner_thread(gen: u64, data: Vec<u8>, ready: std::sync::mpsc::Sender<Result<(), String>>) {
    let Some(handle) = DisplayHandle::open() else {
        let _ = ready.send(Err("无法连接 X11 显示".to_string()));
        return;
    };
    let x = handle.x;
    let d = handle.d;
    unsafe {
        let root = (x.default_root_window)(d);
        let win = (x.create_simple_window)(d, root, 0, 0, 1, 1, 0, 0, 0);
        if win == 0 {
            let _ = ready.send(Err("无法创建剪贴板窗口".to_string()));
            return;
        }
        let clipboard = intern(x, d, "CLIPBOARD");
        let targets = intern(x, d, "TARGETS");
        let utf8 = intern(x, d, "UTF8_STRING");
        let text_plain = intern(x, d, "text/plain;charset=utf-8");
        let text_atom = intern(x, d, "TEXT");
        let _ = (x.set_selection_owner)(d, clipboard, win, CURRENT_TIME);
        (x.sync)(d, 0);
        if (x.get_selection_owner)(d, clipboard) != win {
            let _ = (x.destroy_window)(d, win);
            let _ = ready.send(Err("无法取得剪贴板所有权".to_string()));
            return;
        }
        let _ = ready.send(Ok(()));
        'outer: while OWNER_GEN.load(Ordering::SeqCst) == gen {
            while (x.pending)(d) > 0 {
                let mut ev = XEvent::zeroed();
                let _ = (x.next_event)(d, &mut ev);
                match ev.kind() {
                    SELECTION_CLEAR => break 'outer,
                    SELECTION_REQUEST => {
                        let req = &*(ev.data.as_ptr() as *const XSelectionRequestEvent);
                        let mut reply = XEvent::zeroed();
                        let reply_ev = &mut *(reply.data.as_ptr() as *mut XSelectionEvent);
                        reply_ev.r#type = SELECTION_NOTIFY;
                        reply_ev.display = req.display;
                        reply_ev.requestor = req.requestor;
                        reply_ev.selection = req.selection;
                        reply_ev.target = req.target;
                        reply_ev.time = req.time;
                        reply_ev.property = NONE;
                        if req.property != NONE {
                            if req.target == targets {
                                let list: [c_ulong; 5] = [targets, utf8, text_plain, text_atom, XA_STRING];
                                (x.change_property)(
                                    d,
                                    req.requestor,
                                    req.property,
                                    XA_ATOM,
                                    32,
                                    PROP_MODE_REPLACE,
                                    list.as_ptr() as *const u8,
                                    5,
                                );
                                reply_ev.property = req.property;
                            } else if req.target == utf8
                                || req.target == text_plain
                                || req.target == text_atom
                            {
                                (x.change_property)(
                                    d,
                                    req.requestor,
                                    req.property,
                                    if req.target == text_atom { text_atom } else { utf8 },
                                    8,
                                    PROP_MODE_REPLACE,
                                    data.as_ptr(),
                                    data.len() as c_int,
                                );
                                reply_ev.property = req.property;
                            } else if req.target == XA_STRING {
                                (x.change_property)(
                                    d,
                                    req.requestor,
                                    req.property,
                                    XA_STRING,
                                    8,
                                    PROP_MODE_REPLACE,
                                    data.as_ptr(),
                                    data.len() as c_int,
                                );
                                reply_ev.property = req.property;
                            }
                        }
                        (x.send_event)(d, req.requestor, 0, 0, &mut reply);
                        (x.flush)(d);
                    }
                    _ => {}
                }
            }
            let fd = (x.connection_number)(d);
            let mut pfd = PollFd { fd, events: POLLIN, revents: 0 };
            let _ = poll(&mut pfd, 1, 100);
            if (x.get_selection_owner)(d, clipboard) != win {
                break 'outer;
            }
        }
        let _ = (x.destroy_window)(d, win);
    }
}

unsafe fn wait_modifiers_released(x: &Xlib, d: *mut Display, timeout_ms: u64) {
    let mut codes = [0u8; 8];
    for (i, sym) in MODIFIER_KEYSYMS.iter().enumerate() {
        codes[i] = unsafe { (x.keysym_to_keycode)(d, *sym) };
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let mut keys = [0 as c_char; 32];
        unsafe {
            (x.query_keymap)(d, keys.as_mut_ptr());
        }
        let mut held = false;
        for &kc in &codes {
            if kc != 0 {
                let byte = keys[(kc / 8) as usize] as u8;
                if byte & (1 << (kc % 8)) != 0 {
                    held = true;
                    break;
                }
            }
        }
        if !held || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 异步注入 Ctrl+V（先等物理修饰键松开，避免组合错乱）。
pub fn spawn_paste_shortcut() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(120));
        let Some(t) = xtst() else {
            return;
        };
        let Some(handle) = DisplayHandle::open() else {
            return;
        };
        let x = handle.x;
        let d = handle.d;
        unsafe {
            wait_modifiers_released(x, d, 300);
            let ctrl = (x.keysym_to_keycode)(d, XK_CONTROL_L);
            let v = (x.keysym_to_keycode)(d, XK_V);
            if ctrl != 0 && v != 0 {
                (t.fake_key_event)(d, ctrl as c_uint, 1, 0);
                std::thread::sleep(Duration::from_millis(15));
                (t.fake_key_event)(d, v as c_uint, 1, 0);
                std::thread::sleep(Duration::from_millis(15));
                (t.fake_key_event)(d, v as c_uint, 0, 0);
                (t.fake_key_event)(d, ctrl as c_uint, 0, 0);
                (x.sync)(d, 0);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_size_and_save() {
        let dir = std::env::temp_dir().join(format!("rstype-clippng-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        png[16..20].copy_from_slice(&1920u32.to_be_bytes());
        png[20..24].copy_from_slice(&1080u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((1920, 1080)));
        assert!(png_size(b"not png").is_none());
        let p1 = save_png(&dir, &png).unwrap();
        let p2 = save_png(&dir, &png).unwrap();
        assert_eq!(p1, p2);
        let name = Path::new(&p1).file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("img-1920x1080-"), "{name}");
        assert!(name.ends_with(".png"));
        assert!(Path::new(&p1).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
