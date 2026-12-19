//! RsType 独立输入服务 `org.rstype.Input`（Phase R RF-07 骨架）。
//!
//! - 会话总线上提供 `org.rstype.Input` 的 `/org/rstype/Input`：
//!   `SetMode(s) -> b`、`Mode() -> s`、`Version() -> s`、`Status() -> s`、`Ping() -> s`；
//! - 同时监听本地 Unix socket（`~/.cache/rstype/inputd.sock`）驱动 addon 适配层；
//!   模式切换经 `SET_MODE\t<cn|en>` 下发，addon 在下一次按键前应用（不跨线程改引擎）；
//! - 不依赖 fcitx5 D-Bus 模块；libdbus 运行时 dlopen，缺库/无会话总线只返回错误。

pub mod protocol;
pub mod server;

#[cfg(target_os = "linux")]
mod dbus;

/// 启动服务：监听适配层 socket + 在会话总线注册 `org.rstype.Input` 并阻塞运行。
pub fn run_service() -> Result<(), String> {
    let state = std::sync::Arc::new(server::ServiceState::new(server::default_socket_path()));
    server::start_adapter_listener(state.clone())?;
    let st = state.clone();
    #[cfg(target_os = "linux")]
    {
        dbus::serve(server::BUS_NAME, server::OBJECT_PATH, server::INTERFACE, move |member, args| {
            st.dispatch(member, args)
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = st;
        Err("org.rstype.Input 目前仅支持 Linux 会话总线".to_string())
    }
}
