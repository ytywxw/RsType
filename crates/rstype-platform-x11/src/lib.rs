//! RsType X11/UKUI 平台辅助层（Phase R RF-06）。
//!
//! 从 `addon/rstype.cpp` 迁出的纯平台能力（不依赖 fcitx5、不依赖 rstype-core）：
//! - **XTest 合成按键**：向 X 服务器注入真实方向键（等物理修饰键松开后按下/抬起并 XSync），
//!   用于自动配对括号/引号后把光标移入中间，兼容 GTK / Qt / Chromium / 终端；
//! - **UKUI 开始菜单辅助**：按窗口标题/`_NET_WM_NAME` 查找可见的 `ukui-menu` 窗口
//!   （优先 `_NET_CLIENT_LIST_STACKING` / `_NET_CLIENT_LIST`，再遍历窗口树兜底），
//!   并向搜索框发送一次合成鼠标点击，规避 ukui-menu 3.26.0 搜索框未聚焦时
//!   收到输入法事件导致 `setLineEditFocus` 递归崩溃的问题。
//!
//! 所有 X11 调用都运行时 `dlopen("libX11.so.6")` / `dlopen("libXtst.so.6")`，
//! 没有 DISPLAY、缺少库或调用失败一律降级返回 `false`，不会崩溃或阻塞调用方
//! （合成按键在后台线程延迟执行）。

use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

type Display = c_void;
type Window = c_ulong;
type Atom = c_ulong;

const NONE: c_ulong = 0;
const IS_VIEWABLE: c_int = 2;
const BUTTON_PRESS_MASK: c_long = 1 << 2;
const BUTTON_RELEASE_MASK: c_long = 1 << 3;
const XA_WINDOW: Atom = 33;

const KEY_LEFT: c_ulong = 0xff51;
const KEY_RIGHT: c_ulong = 0xff52;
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

#[repr(C)]
struct XWindowAttributes {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border_width: c_int,
    depth: c_int,
    visual: *mut c_void,
    root: Window,
    class: c_int,
    bit_gravity: c_int,
    win_gravity: c_int,
    backing_store: c_int,
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: c_int,
    colormap: c_ulong,
    map_installed: c_int,
    map_state: c_int,
    all_event_masks: c_long,
    your_event_mask: c_long,
    do_not_propagate_mask: c_long,
    override_redirect: c_int,
    screen: *mut c_void,
}

impl Default for XWindowAttributes {
    fn default() -> Self {
        // SAFETY: 全零是合法的占位布局（全部为整数/指针字段）。
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
struct XButtonEvent {
    r#type: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: Window,
    root: Window,
    subwindow: Window,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    button: c_uint,
    same_screen: c_int,
}

const BUTTON_PRESS: c_int = 4;
const BUTTON_RELEASE: c_int = 5;
const BUTTON1: c_uint = 1;

#[repr(C)]
struct XEvent {
    data: [u64; 24],
}

impl XEvent {
    fn zeroed() -> Self {
        Self { data: [0; 24] }
    }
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
    intern_atom: unsafe extern "C" fn(*mut Display, *const c_char, c_int) -> Atom,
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
    fetch_name: unsafe extern "C" fn(*mut Display, Window, *mut *mut c_char) -> c_int,
    get_window_attributes:
        unsafe extern "C" fn(*mut Display, Window, *mut XWindowAttributes) -> c_int,
    translate_coordinates: unsafe extern "C" fn(
        *mut Display,
        Window,
        Window,
        c_int,
        c_int,
        *mut c_int,
        *mut c_int,
        *mut Window,
    ) -> c_int,
    send_event: unsafe extern "C" fn(*mut Display, Window, c_int, c_long, *mut XEvent) -> c_int,
    flush: unsafe extern "C" fn(*mut Display) -> c_int,
    sync: unsafe extern "C" fn(*mut Display, c_int) -> c_int,
    query_tree: unsafe extern "C" fn(
        *mut Display,
        Window,
        *mut Window,
        *mut Window,
        *mut *mut Window,
        *mut c_uint,
    ) -> c_int,
    keysym_to_keycode: unsafe extern "C" fn(*mut Display, c_ulong) -> u8,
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
    if p.is_null() || std::mem::size_of::<T>() != std::mem::size_of::<*mut c_void>() {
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
            intern_atom: load_sym(h, "XInternAtom")?,
            get_window_property: load_sym(h, "XGetWindowProperty")?,
            free: load_sym(h, "XFree")?,
            fetch_name: load_sym(h, "XFetchName")?,
            get_window_attributes: load_sym(h, "XGetWindowAttributes")?,
            translate_coordinates: load_sym(h, "XTranslateCoordinates")?,
            send_event: load_sym(h, "XSendEvent")?,
            flush: load_sym(h, "XFlush")?,
            sync: load_sym(h, "XSync")?,
            query_tree: load_sym(h, "XQueryTree")?,
            keysym_to_keycode: load_sym(h, "XKeysymToKeycode")?,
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
    unsafe { Some(Xtst { fake_key_event: load_sym(h, "XTestFakeKeyEvent")? }) }
}

fn xlib() -> Option<&'static Xlib> {
    XLIB.get_or_init(load_xlib).as_ref()
}

fn xtst() -> Option<&'static Xtst> {
    XTST.get_or_init(load_xtst).as_ref()
}

unsafe extern "C" fn ignore_x_error(_d: *mut Display, _ev: *mut c_void) -> c_int {
    0
}

fn ensure_init() {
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

struct DisplayHandle {
    x: &'static Xlib,
    d: *mut Display,
}

impl DisplayHandle {
    fn open() -> Option<Self> {
        ensure_init();
        let x = xlib()?;
        unsafe {
            let mut d = (x.open_display)(std::ptr::null());
            if d.is_null() {
                let fallback = CString::new(":0").ok()?;
                d = (x.open_display)(fallback.as_ptr());
            }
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

/// X11 与 XTest 是否可用（首次调用探测一次并缓存，与旧 `x11KeyReady()` 行为一致）。
pub fn x11_key_ready() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| {
        if xtst().is_none() {
            return false;
        }
        DisplayHandle::open().is_some()
    })
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// 等物理修饰键全部松开（中文括号/引号多由 Shift+数字/符号 输入，若 Shift 还按着时注入
/// Left 会变成 Shift+Left 选中文本）。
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
        sleep_ms(5);
    }
}

/// 同进程内对同一个键的合成请求使用单调递增序号，便于将来取消/合并（预留）。
static INJECT_GEN: AtomicU64 = AtomicU64::new(0);

/// 同步注入一次按键（按下 → 4ms → 抬起 → XSync）；返回是否成功。
pub fn send_synthetic_key(keysym: u64) -> bool {
    let _gen = INJECT_GEN.fetch_add(1, Ordering::SeqCst);
    let Some(t) = xtst() else {
        return false;
    };
    let Some(handle) = DisplayHandle::open() else {
        return false;
    };
    let x = handle.x;
    let d = handle.d;
    unsafe {
        let keycode = (x.keysym_to_keycode)(d, keysym as c_ulong);
        if keycode == 0 {
            return false;
        }
        wait_modifiers_released(x, d, 1000);
        (t.fake_key_event)(d, keycode as c_uint, 1, 0);
        sleep_ms(4);
        (t.fake_key_event)(d, keycode as c_uint, 0, 0);
        (x.sync)(d, 0);
        true
    }
}

struct InjectJob {
    at: Instant,
    keysym: u64,
}

/// 单一后台注入线程：按调度顺序依次注入，避免连续大量配对时线程爆炸与方向键乱序。
fn inject_sender() -> Option<&'static std::sync::mpsc::Sender<InjectJob>> {
    static TX: OnceLock<Option<std::sync::mpsc::Sender<InjectJob>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<InjectJob>();
        let spawned = std::thread::Builder::new()
            .name("rstype-x11-inject".to_string())
            .spawn(move || {
                let Some(t) = xtst() else {
                    return;
                };
                let Some(handle) = DisplayHandle::open() else {
                    return;
                };
                let x = handle.x;
                let d = handle.d;
                while let Ok(job) = rx.recv() {
                    let now = Instant::now();
                    if job.at > now {
                        std::thread::sleep(job.at - now);
                    }
                    unsafe {
                        let keycode = (x.keysym_to_keycode)(d, job.keysym as c_ulong);
                        if keycode == 0 {
                            continue;
                        }
                        wait_modifiers_released(x, d, 1000);
                        (t.fake_key_event)(d, keycode as c_uint, 1, 0);
                        sleep_ms(4);
                        (t.fake_key_event)(d, keycode as c_uint, 0, 0);
                        (x.sync)(d, 0);
                    }
                }
            })
            .is_ok();
        if spawned {
            Some(tx)
        } else {
            None
        }
    })
    .as_ref()
}

/// 异步延迟注入一次按键（旧 `scheduleSyntheticKey`）；XTest 不可用时返回 false。
/// 多个请求由单一后台线程按 FIFO 顺序执行，延迟从调用时刻起算。
pub fn schedule_synthetic_key(keysym: u64, delay_ms: u64) -> bool {
    if !x11_key_ready() {
        return false;
    }
    let Some(tx) = inject_sender() else {
        return false;
    };
    tx.send(InjectJob {
        at: Instant::now() + Duration::from_millis(delay_ms),
        keysym,
    })
    .is_ok()
}

/// 方向键 KeySym 常量（平台无关的公开封装，避免调用方硬编码 X11 数值）。
pub fn key_left() -> u64 {
    KEY_LEFT as u64
}

pub fn key_right() -> u64 {
    KEY_RIGHT as u64
}

/// 窗口标题是否为 UKUI 开始菜单主窗口（精确匹配 `ukui-menu`）。
pub fn is_ukui_menu_title(name: &str) -> bool {
    name == "ukui-menu"
}

unsafe fn is_ukui_menu_window(x: &Xlib, d: *mut Display, w: Window) -> bool {
    if w == 0 {
        return false;
    }
    let mut matched = false;
    let mut name: *mut c_char = std::ptr::null_mut();
    if unsafe { (x.fetch_name)(d, w, &mut name) } != 0 && !name.is_null() {
        if let Ok(s) = unsafe { std::ffi::CStr::from_ptr(name) }.to_str() {
            matched = is_ukui_menu_title(s);
        }
        unsafe {
            (x.free)(name as *mut c_void);
        }
    }
    if !matched {
        let net_name = intern(x, d, "_NET_WM_NAME");
        let utf8 = intern(x, d, "UTF8_STRING");
        let mut actual_type: Atom = 0;
        let mut fmt: c_int = 0;
        let mut n: c_ulong = 0;
        let mut after: c_ulong = 0;
        let mut data: *mut u8 = std::ptr::null_mut();
        if unsafe {
            (x.get_window_property)(
                d,
                w,
                net_name,
                0,
                64,
                0,
                utf8,
                &mut actual_type,
                &mut fmt,
                &mut n,
                &mut after,
                &mut data,
            )
        } == 0
            && !data.is_null()
        {
            let bytes = unsafe { std::slice::from_raw_parts(data, n as usize) };
            if let Ok(s) = std::str::from_utf8(bytes) {
                matched = is_ukui_menu_title(s);
            }
            unsafe {
                (x.free)(data as *mut c_void);
            }
        }
    }
    if !matched {
        return false;
    }
    let mut attr = XWindowAttributes::default();
    let got_attrs = unsafe { (x.get_window_attributes)(d, w, &mut attr) != 0 };
    got_attrs && attr.map_state == IS_VIEWABLE && attr.width > 200
}

unsafe fn find_ukui_menu_window(
    x: &Xlib,
    d: *mut Display,
    root: Window,
    w: Window,
    depth: u32,
    budget: &mut i32,
) -> Window {
    if depth == 0 {
        *budget = 3000;
        // 优先查窗口管理器维护的顶层客户端窗口列表，避免遍历整棵窗口树
        for prop in ["_NET_CLIENT_LIST_STACKING", "_NET_CLIENT_LIST"] {
            let atom = intern(x, d, prop);
            if atom == 0 {
                continue;
            }
            let mut actual_type: Atom = 0;
            let mut fmt: c_int = 0;
            let mut n: c_ulong = 0;
            let mut after: c_ulong = 0;
            let mut data: *mut u8 = std::ptr::null_mut();
            if unsafe {
                (x.get_window_property)(
                    d,
                    root,
                    atom,
                    0,
                    2048,
                    0,
                    XA_WINDOW,
                    &mut actual_type,
                    &mut fmt,
                    &mut n,
                    &mut after,
                    &mut data,
                )
            } == 0
                && !data.is_null()
            {
                let ids = unsafe { std::slice::from_raw_parts(data as *const Window, n as usize) };
                let mut found = 0;
                for &id in ids {
                    if unsafe { is_ukui_menu_window(x, d, id) } {
                        found = id;
                        break;
                    }
                }
                unsafe {
                    (x.free)(data as *mut c_void);
                }
                if found != 0 {
                    return found;
                }
            }
        }
    }
    if depth > 16 || *budget <= 0 {
        return 0;
    }
    *budget -= 1;
    if unsafe { is_ukui_menu_window(x, d, w) } {
        return w;
    }
    let mut r = 0 as Window;
    let mut parent = 0 as Window;
    let mut children: *mut Window = std::ptr::null_mut();
    let mut count: c_uint = 0;
    if unsafe { (x.query_tree)(d, w, &mut r, &mut parent, &mut children, &mut count) } != 0 {
        let mut result = 0;
        if !children.is_null() {
            for i in 0..count as usize {
                if result != 0 || *budget <= 0 {
                    break;
                }
                let child = unsafe { *children.add(i) };
                result = unsafe { find_ukui_menu_window(x, d, root, child, depth + 1, budget) };
            }
            unsafe {
                (x.free)(children as *mut c_void);
            }
        }
        if result != 0 {
            return result;
        }
    }
    0
}

/// 向 UKUI 开始菜单搜索框发送一次合成鼠标点击（XSendEvent，不移动真实鼠标）。
///
/// ukui-menu 3.26.0 的 `MainWindow::inputMethodEvent` 在搜索框 QLineEdit 尚未聚焦时会
/// 同步再触发一次 `QInputMethodEvent` 导致无限递归崩溃；第一次键入字符前先让搜索框
/// 获得焦点即可规避。找不到窗口或 X11 不可用时返回 `false`。
pub fn click_ukui_menu_search_box() -> bool {
    let Some(handle) = DisplayHandle::open() else {
        return false;
    };
    let x = handle.x;
    let d = handle.d;
    unsafe {
        let root = (x.default_root_window)(d);
        let mut budget = 3000;
        let target = find_ukui_menu_window(x, d, root, root, 0, &mut budget);
        if target == 0 {
            return false;
        }
        let mut attr = XWindowAttributes::default();
        if (x.get_window_attributes)(d, target, &mut attr) == 0
            || attr.map_state != IS_VIEWABLE
            || attr.width <= 200
        {
            return false;
        }
        let mut rx: c_int = 0;
        let mut ry: c_int = 0;
        let mut child: Window = NONE;
        let _ = (x.translate_coordinates)(d, target, root, 0, 0, &mut rx, &mut ry, &mut child);
        // 搜索框在菜单顶部，水平居中，高度约占窗口 4%
        let px = attr.width / 2;
        let mut py = (attr.height as f64 * 0.038) as c_int;
        if py < 8 {
            py = 8;
        }
        let mut ev = XEvent::zeroed();
        let be = &mut *(ev.data.as_ptr() as *mut XButtonEvent);
        be.r#type = BUTTON_PRESS;
        be.display = d;
        be.window = target;
        be.root = root;
        be.subwindow = NONE;
        be.time = 0;
        be.x = px;
        be.y = py;
        be.x_root = rx + px;
        be.y_root = ry + py;
        be.state = 0;
        be.button = BUTTON1;
        be.same_screen = 1;
        (x.send_event)(d, target, 1, BUTTON_PRESS_MASK, &mut ev);
        be.r#type = BUTTON_RELEASE;
        (x.send_event)(d, target, 1, BUTTON_RELEASE_MASK, &mut ev);
        (x.flush)(d);
        (x.sync)(d, 0);
        // 给 Qt 事件循环一点时间处理聚焦
        sleep_ms(60);
    }
    true
}

/// 调试用：是否存在可见的 `ukui-menu` 窗口。
pub fn ukui_menu_window_present() -> bool {
    let Some(handle) = DisplayHandle::open() else {
        return false;
    };
    let x = handle.x;
    let d = handle.d;
    unsafe {
        let root = (x.default_root_window)(d);
        let mut budget = 3000;
        find_ukui_menu_window(x, d, root, root, 0, &mut budget) != 0
    }
}

/// 拼接 X11 按键注入的延迟参数（兼容旧调用签名）。
pub fn schedule_cursor_move(left: bool, delay_ms: u64) -> bool {
    schedule_synthetic_key(if left { key_left() } else { key_right() }, delay_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ukui_title_matching() {
        assert!(is_ukui_menu_title("ukui-menu"));
        assert!(!is_ukui_menu_title("ukui-menu2"));
        assert!(!is_ukui_menu_title(""));
    }

    #[test]
    fn key_constants_and_helpers() {
        assert_eq!(key_left(), 0xff51);
        assert_eq!(key_right(), 0xff52);
    }

}
