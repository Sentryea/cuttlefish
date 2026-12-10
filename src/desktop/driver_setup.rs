use super::{Connection, Shell};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::State;

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Action {
    Install,
    Uninstall,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Installation {
    Installed,
    Absent,
    #[cfg(target_os = "macos")]
    Legacy,
    #[cfg(windows)]
    Staged,
    #[cfg(windows)]
    Unknown,
    #[cfg(windows)]
    UsbAbsent,
    #[cfg(windows)]
    UsbEnabled,
    #[cfg(windows)]
    UsbPaused,
    #[cfg(windows)]
    UsbConflict,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DriverInfo {
    state: Installation,
    can_install: bool,
    can_uninstall: bool,
    reason: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Outcome {
    #[cfg(not(target_os = "macos"))]
    Completed,
    #[cfg(windows)]
    Cancelled,
    #[cfg(windows)]
    RestartRequired,
    #[cfg(target_os = "macos")]
    InstallerOpened,
}

#[cfg_attr(windows, path = "../../native/windows/driver_setup.rs")]
#[cfg_attr(target_os = "macos", path = "../../native/macos/driver_setup.rs")]
#[cfg_attr(target_os = "linux", path = "../../native/linux/driver_setup.rs")]
mod platform;

fn check_access(shell: &Shell) -> Result<(), String> {
    match shell.engine.as_ref() {
        Connection::Remote { publish: true, .. } if shell.shot.is_none() => Ok(()),
        _ => Err("此窗口不管理系统虚拟设备。".into()),
    }
}

fn installation(_engine: &Connection) -> Result<DriverInfo, String> {
    #[cfg(windows)]
    {
        let state = _engine.request(serde_json::json!({"op":"status"}))?;
        if let Some(info) = platform::backend_info(&state)? { return Ok(info); }
    }
    platform::status()
}

#[tauri::command]
pub(super) async fn driver_setup_status(state: State<'_, Shell>) -> Result<DriverInfo, String> {
    check_access(&state)?;
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || installation(&engine))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub(super) async fn manage_driver(state: State<'_, Shell>, action: Action, expected: Installation) -> Result<Outcome, String> {
    static OPERATION: Mutex<()> = Mutex::new(());
    check_access(&state)?;
    let engine = state.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = OPERATION.try_lock().map_err(|_| "驱动操作正在进行。")?;
        let info = installation(&engine)?;
        if info.state != expected { return Err("驱动状态已改变，请重新检测。".into()); }
        if !(match action { Action::Install => info.can_install, Action::Uninstall => info.can_uninstall }) {
            return Err(info.reason.unwrap_or("驱动状态已改变，请重新检测。").into());
        }
        #[cfg(windows)]
        if let Some(result) = platform::manage_usb(info.state, action) { return result; }
        platform::manage(action)
    }).await.map_err(|error| error.to_string())?
}
