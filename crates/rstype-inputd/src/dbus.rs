//! 最小 libdbus-1 服务端绑定（零第三方依赖，运行时 `dlopen("libdbus-1.so.3")`）。
//!
//! 只实现 `org.rstype.Input` 骨架需要的子集：连接会话总线、请求名称、注册
//! 对象路径消息回调、解析字符串参数、回复字符串/布尔值/错误。库缺失或无
//! `DBUS_SESSION_BUS_ADDRESS` 时返回 `false`，不影响输入法本体。

use std::ffi::{c_char, c_int, c_uint, c_void, CString};
use std::sync::OnceLock;

type DBusConnection = c_void;
type DBusMessage = c_void;

#[repr(C)]
struct DBusObjectPathVTable {
    unregister_function: Option<unsafe extern "C" fn(*mut DBusConnection, *mut c_void)>,
    message_function:
        Option<unsafe extern "C" fn(*mut DBusConnection, *mut DBusMessage, *mut c_void) -> c_int>,
    pad1: Option<unsafe extern "C" fn(*mut c_void)>,
    pad2: Option<unsafe extern "C" fn(*mut c_void)>,
    pad3: Option<unsafe extern "C" fn(*mut c_void)>,
    pad4: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// `DBusMessageIter` 是不透明结构；多分配一些内存保证足够（实际约 68 字节）。
#[repr(C, align(8))]
struct DbusIter([u64; 12]);

const DBUS_BUS_SESSION: c_int = 0;
const DBUS_NAME_FLAG_DO_NOT_QUEUE: c_uint = 0x4;
const DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER: c_int = 1;
const DBUS_TYPE_STRING: c_int = b's' as c_int;
const DBUS_TYPE_BOOLEAN: c_int = b'b' as c_int;
const HANDLED: c_int = 1;

/// D-Bus 方法返回值。
pub enum Reply {
    Bool(bool),
    Str(String),
    /// (错误名, 说明)
    Error(&'static str, String),
}

type Dispatch = dyn Fn(&str, &[String]) -> Reply + Send + Sync + 'static;
static DISPATCH: OnceLock<Box<Dispatch>> = OnceLock::new();
static INTERFACE: OnceLock<String> = OnceLock::new();

struct Lib {
    dbus_error_init: unsafe extern "C" fn(*mut c_void),
    dbus_error_is_set: unsafe extern "C" fn(*mut c_void) -> c_uint,
    dbus_error_free: unsafe extern "C" fn(*mut c_void),
    dbus_bus_get: unsafe extern "C" fn(c_int, *mut c_void) -> *mut DBusConnection,
    dbus_bus_get_unique_name: unsafe extern "C" fn(*mut DBusConnection) -> *const c_char,
    dbus_bus_request_name:
        unsafe extern "C" fn(*mut DBusConnection, *const c_char, c_uint, *mut c_void) -> c_int,
    dbus_connection_set_exit_on_disconnect: unsafe extern "C" fn(*mut DBusConnection, c_uint),
    dbus_connection_register_object_path: unsafe extern "C" fn(
        *mut DBusConnection,
        *const c_char,
        *const DBusObjectPathVTable,
        *mut c_void,
    ) -> c_uint,
    dbus_connection_read_write_dispatch:
        unsafe extern "C" fn(*mut DBusConnection, c_int) -> c_uint,
    dbus_connection_send:
        unsafe extern "C" fn(*mut DBusConnection, *mut DBusMessage, *mut c_uint) -> c_uint,
    dbus_connection_flush: unsafe extern "C" fn(*mut DBusConnection),
    dbus_message_is_method_call:
        unsafe extern "C" fn(*mut DBusMessage, *const c_char, *const c_char) -> c_uint,
    dbus_message_new_method_return: unsafe extern "C" fn(*mut DBusMessage) -> *mut DBusMessage,
    dbus_message_new_error:
        unsafe extern "C" fn(*mut DBusMessage, *const c_char, *const c_char) -> *mut DBusMessage,
    dbus_message_unref: unsafe extern "C" fn(*mut DBusMessage),
    dbus_message_iter_init: unsafe extern "C" fn(*mut DBusMessage, *mut DbusIter) -> c_uint,
    dbus_message_iter_init_append: unsafe extern "C" fn(*mut DBusMessage, *mut DbusIter),
    dbus_message_iter_append_basic:
        unsafe extern "C" fn(*mut DbusIter, c_int, *const c_void) -> c_uint,
    dbus_message_iter_get_arg_type: unsafe extern "C" fn(*mut DbusIter) -> c_int,
    dbus_message_iter_get_basic: unsafe extern "C" fn(*mut DbusIter, *mut c_void),
    dbus_message_iter_next: unsafe extern "C" fn(*mut DbusIter) -> c_uint,
    dbus_threads_init_default: unsafe extern "C" fn() -> c_uint,
}

#[link(name = "dl")]
extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;

unsafe fn load_sym(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
    let c = CString::new(name).ok()?;
    let p = unsafe { dlsym(handle, c.as_ptr()) };
    if p.is_null() {
        None
    } else {
        Some(p)
    }
}

fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| {
        let name = CString::new("libdbus-1.so.3").ok()?;
        let handle = unsafe { dlopen(name.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
        if handle.is_null() {
            return None;
        }
        unsafe {
            macro_rules! sym {
                ($n:literal) => {
                    std::mem::transmute(load_sym(handle, $n)?)
                };
            }
            let lib = Lib {
                dbus_error_init: sym!("dbus_error_init"),
                dbus_error_is_set: sym!("dbus_error_is_set"),
                dbus_error_free: sym!("dbus_error_free"),
                dbus_bus_get: sym!("dbus_bus_get"),
                dbus_bus_get_unique_name: sym!("dbus_bus_get_unique_name"),
                dbus_bus_request_name: sym!("dbus_bus_request_name"),
                dbus_connection_set_exit_on_disconnect: sym!(
                    "dbus_connection_set_exit_on_disconnect"
                ),
                dbus_connection_register_object_path: sym!("dbus_connection_register_object_path"),
                dbus_connection_read_write_dispatch: sym!("dbus_connection_read_write_dispatch"),
                dbus_connection_send: sym!("dbus_connection_send"),
                dbus_connection_flush: sym!("dbus_connection_flush"),
                dbus_message_is_method_call: sym!("dbus_message_is_method_call"),
                dbus_message_new_method_return: sym!("dbus_message_new_method_return"),
                dbus_message_new_error: sym!("dbus_message_new_error"),
                dbus_message_unref: sym!("dbus_message_unref"),
                dbus_message_iter_init: sym!("dbus_message_iter_init"),
                dbus_message_iter_init_append: sym!("dbus_message_iter_init_append"),
                dbus_message_iter_append_basic: sym!("dbus_message_iter_append_basic"),
                dbus_message_iter_get_arg_type: sym!("dbus_message_iter_get_arg_type"),
                dbus_message_iter_get_basic: sym!("dbus_message_iter_get_basic"),
                dbus_message_iter_next: sym!("dbus_message_iter_next"),
                dbus_threads_init_default: sym!("dbus_threads_init_default"),
            };
            Some(lib)
        }
    })
    .as_ref()
}

unsafe extern "C" fn message_handler(
    conn: *mut DBusConnection,
    msg: *mut DBusMessage,
    _user_data: *mut c_void,
) -> c_int {
    let Some(lib) = lib() else {
        return HANDLED;
    };
    let dispatch = DISPATCH.get();
    let iface = INTERFACE.get();
    if iface.is_none() || msg.is_null() {
        return HANDLED;
    }
    let c_iface = CString::new(iface.unwrap().as_str()).unwrap();

    // 读取方法名（member）
    let mut member = String::new();
    for name in [
        "SetMode", "Mode", "Version", "Status", "Ping",
    ] {
        let c_name = CString::new(name).unwrap();
        if unsafe { (lib.dbus_message_is_method_call)(msg, c_iface.as_ptr(), c_name.as_ptr()) }
            != 0
        {
            member.push_str(name);
            break;
        }
    }
    let mut args = Vec::new();
    if !member.is_empty() {
        let mut iter = DbusIter([0; 12]);
        let mut ok = unsafe { (lib.dbus_message_iter_init)(msg, &mut iter) } != 0;
        while ok {
            let ty = unsafe { (lib.dbus_message_iter_get_arg_type)(&mut iter) };
            if ty != DBUS_TYPE_STRING {
                break;
            }
            let mut ptr: *const c_char = std::ptr::null();
            unsafe {
                (lib.dbus_message_iter_get_basic)(&mut iter, &mut ptr as *mut _ as *mut c_void);
            }
            if ptr.is_null() {
                break;
            }
            let s = unsafe { std::ffi::CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned();
            args.push(s);
            ok = unsafe { (lib.dbus_message_iter_next)(&mut iter) } != 0;
        }
    }

    let reply = if member.is_empty() {
        Reply::Error(
            "org.freedesktop.DBus.Error.UnknownMethod",
            "unknown method".to_string(),
        )
    } else {
        match dispatch {
            Some(f) => f(&member, &args),
            None => Reply::Error("org.rstype.Input.Error.NotReady", "no handler".to_string()),
        }
    };

    unsafe {
        let out = match &reply {
            Reply::Bool(v) => {
                let m = (lib.dbus_message_new_method_return)(msg);
                if !m.is_null() {
                    let mut it = DbusIter([0; 12]);
                    (lib.dbus_message_iter_init_append)(m, &mut it);
                    let b: u32 = if *v { 1 } else { 0 };
                    (lib.dbus_message_iter_append_basic)(
                        &mut it,
                        DBUS_TYPE_BOOLEAN,
                        &b as *const u32 as *const c_void,
                    );
                }
                m
            }
            Reply::Str(s) => {
                let m = (lib.dbus_message_new_method_return)(msg);
                if !m.is_null() {
                    let mut it = DbusIter([0; 12]);
                    (lib.dbus_message_iter_init_append)(m, &mut it);
                    let c = CString::new(s.as_str()).unwrap_or_default();
                    let p = c.as_ptr();
                    (lib.dbus_message_iter_append_basic)(
                        &mut it,
                        DBUS_TYPE_STRING,
                        &p as *const *const c_char as *const c_void,
                    );
                }
                m
            }
            Reply::Error(name, text) => {
                let c_name = CString::new(*name).unwrap_or_default();
                let c_text = CString::new(text.as_str()).unwrap_or_default();
                (lib.dbus_message_new_error)(msg, c_name.as_ptr(), c_text.as_ptr())
            }
        };
        if !out.is_null() {
            let mut serial: c_uint = 0;
            (lib.dbus_connection_send)(conn, out, &mut serial);
            (lib.dbus_message_unref)(out);
            (lib.dbus_connection_flush)(conn);
        }
    }
    HANDLED
}

/// 启动 `org.rstype.Input` 服务并阻塞运行事件循环。
///
/// 返回 `Ok(())` 表示正常退出（连接断开）；`Err(msg)` 表示无法启动
/// （缺少 libdbus、无会话总线或总线名称已被其它进程占用）。
pub fn serve<F>(bus_name: &str, object_path: &str, interface: &str, dispatch: F) -> Result<(), String>
where
    F: Fn(&str, &[String]) -> Reply + Send + Sync + 'static,
{
    let lib = lib().ok_or_else(|| "无法加载 libdbus-1.so.3".to_string())?;
    let _ = DISPATCH.set(Box::new(dispatch));
    let _ = INTERFACE.set(interface.to_string());

    let mut err = [0u64; 4];
    unsafe {
        (lib.dbus_threads_init_default)();
        (lib.dbus_error_init)(err.as_mut_ptr() as *mut c_void);
        let conn = (lib.dbus_bus_get)(DBUS_BUS_SESSION, err.as_mut_ptr() as *mut c_void);
        if conn.is_null() || (lib.dbus_error_is_set)(err.as_mut_ptr() as *mut c_void) != 0 {
            (lib.dbus_error_free)(err.as_mut_ptr() as *mut c_void);
            return Err("无法连接会话总线（DBUS_SESSION_BUS_ADDRESS 未设置或不可达）".to_string());
        }
        (lib.dbus_connection_set_exit_on_disconnect)(conn, 0);
        let name = CString::new(bus_name).map_err(|_| "非法总线名".to_string())?;
        let r = (lib.dbus_bus_request_name)(
            conn,
            name.as_ptr(),
            DBUS_NAME_FLAG_DO_NOT_QUEUE,
            err.as_mut_ptr() as *mut c_void,
        );
        if r != DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER {
            (lib.dbus_error_free)(err.as_mut_ptr() as *mut c_void);
            return Err(format!("总线名称 {bus_name} 已被占用（服务可能已在运行）"));
        }
        let path = CString::new(object_path).map_err(|_| "非法对象路径".to_string())?;
        let vtable = DBusObjectPathVTable {
            unregister_function: None,
            message_function: Some(message_handler),
            pad1: None,
            pad2: None,
            pad3: None,
            pad4: None,
        };
        if (lib.dbus_connection_register_object_path)(
            conn,
            path.as_ptr(),
            &vtable as *const DBusObjectPathVTable,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err("注册对象路径失败".to_string());
        }
        let unique = (lib.dbus_bus_get_unique_name)(conn);
        let unique_str = if unique.is_null() {
            "?".to_string()
        } else {
            std::ffi::CStr::from_ptr(unique)
                .to_string_lossy()
                .into_owned()
        };
        eprintln!("rstype-inputd: 已连接会话总线 {unique_str}，名称 {bus_name} 路径 {object_path}");
        loop {
            if (lib.dbus_connection_read_write_dispatch)(conn, 200) == 0 {
                break;
            }
        }
    }
    Ok(())
}
