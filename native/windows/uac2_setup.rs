use super::{Action, DriverInfo, Helper, Installation, Outcome};
use crate::{config, publishing, virtual_audio::usbip::{self, Transport}};
use sha2::{Digest, Sha256};
use std::{io, mem::size_of, os::windows::{ffi::OsStrExt, io::{FromRawHandle, OwnedHandle}}, path::Path};
use windows::{
    core::{w, HRESULT, PCWSTR},
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND, WAIT_OBJECT_0},
        Security::WinTrust::{WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA,
            WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_WHOLECHAIN, WTD_UI_NONE},
        System::{Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED}, SystemInformation::GetSystemDirectoryW, Threading::{
            GetExitCodeProcess, WaitForSingleObject, INFINITE}},
        UI::{Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
            WindowsAndMessaging::SW_SHOWNORMAL},
    },
};

const INSTALLER: &str = "USBip-0.9.8.1-x64.exe";
const SIZE: u64 = 26_083_632;
const DIGEST: &str = "38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a";
const NO_PACKAGE: &str = "找不到校验匹配的原版 USB/IP 安装器。请重新解压完整的 Windows USB 音频预览包。";
const INSTALL: &str = "将打开 usbip-win2 的官方安装器。共享总线需要管理员授权，安装后可能需要重启 Windows。";
const SHARED: &str = "停用只撤下本用户的 cuttlefish USB 音频端点。接线、其他应用的设备和共享总线都保留。";

fn pin(directory: &Path) -> io::Result<Option<Helper>> {
    match Helper::pin(directory, INSTALLER, SIZE, |file| {
        let mut hash = Sha256::new();
        io::copy(file, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()) == DIGEST)
    }) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result,
    }
}

fn packaged() -> Result<Option<Helper>, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    pin(exe.parent().ok_or(NO_PACKAGE)?).map_err(|error| error.to_string())
}

fn trust(path: PCWSTR) -> Result<(), String> {
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32, pcwszFilePath: path, ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32, dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN, dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file }, ..Default::default()
    };
    let mut policy = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let code = unsafe { WinVerifyTrust(HWND::default(), &mut policy, (&raw mut data).cast()) };
    if code != 0 { return Err(format!("Windows 未信任 USB/IP 安装器的签名（0x{:08X}）。请检查网络、系统时间和 Windows 证书更新。", code as u32)); }
    Ok(())
}

fn launch(installer: &Helper) -> Result<Outcome, String> {
    let wide: Vec<u16> = installer.path.as_os_str().encode_wide().chain([0]).collect();
    let path = PCWSTR(wide.as_ptr());
    trust(path)?;
    if !matches!(usbip::installed().map_err(|error| error.to_string())?, Transport::Missing) {
        return Err("驱动状态已改变，请重新检测。".into());
    }
    let mut system = [0u16; 1024];
    let count = unsafe { GetSystemDirectoryW(Some(&mut system)) };
    if count == 0 || count as usize >= system.len() { return Err(io::Error::last_os_error().to_string()); }
    let mut execute = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"), lpFile: path, lpDirectory: PCWSTR(system.as_ptr()),
        lpParameters: w!("/NORESTART /RESTARTEXITCODE=3010"), nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|error| error.to_string())?;
        let started = ShellExecuteExW(&mut execute);
        CoUninitialize();
        if let Err(error) = started {
            if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) { return Ok(Outcome::Cancelled); }
            return Err(error.to_string());
        }
        if execute.hProcess.is_invalid() { return Err("没有收到 USB/IP 安装器的进程句柄。".into()); }
        let _process = OwnedHandle::from_raw_handle(execute.hProcess.0);
        if WaitForSingleObject(execute.hProcess, INFINITE) != WAIT_OBJECT_0 {
            return Err(io::Error::last_os_error().to_string());
        }
        let mut code = 0;
        GetExitCodeProcess(execute.hProcess, &mut code).map_err(|error| error.to_string())?;
        match code {
            0 if matches!(usbip::installed().map_err(|error| error.to_string())?, Transport::Installed(_)) => Ok(Outcome::Completed),
            0 => Err("安装器退出后没有检测到匹配的 USB/IP 组件。".into()),
            2 | 5 | 1223 => Ok(Outcome::Cancelled),
            3010 => Ok(Outcome::RestartRequired),
            _ => Err(format!("USB/IP 安装器退出码：{code}")),
        }
    }
}

pub(super) fn status() -> Result<DriverInfo, String> {
    let (state, can_install, can_uninstall, reason) = match usbip::installed().map_err(|error| error.to_string())? {
        Transport::Missing => {
            let available = packaged()?.is_some();
            (Installation::UsbAbsent, available, false, if available { INSTALL } else { NO_PACKAGE })
        }
        Transport::Conflict => (Installation::UsbConflict, false, false, usbip::CONFLICT),
        Transport::Installed(_) => {
            let enabled = publishing::usb_enabled(&config::directory()?).map_err(|error| error.to_string())?;
            (if enabled { Installation::UsbEnabled } else { Installation::UsbPaused }, !enabled, enabled, SHARED)
        }
    };
    Ok(DriverInfo { state, can_install, can_uninstall, reason: Some(reason) })
}

pub(super) fn manage(state: Installation, action: Action) -> Option<Result<Outcome, String>> {
    match (state, action) {
        (Installation::UsbAbsent, Action::Install) => Some(packaged().and_then(|package| launch(&package.ok_or(NO_PACKAGE)?))),
        (Installation::UsbPaused, Action::Install) | (Installation::UsbEnabled, Action::Uninstall) => {
            Some(config::directory().and_then(|dir| publishing::set_usb_enabled(&dir, action == Action::Install)
                .map(|_| Outcome::Completed).map_err(|error| error.to_string())))
        }
        (Installation::UsbAbsent | Installation::UsbEnabled | Installation::UsbPaused | Installation::UsbConflict, _) =>
            Some(Err("驱动状态已改变，请重新检测。".into())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "read-only: requires the complete USB audio preview and Windows Authenticode validation"]
    fn windows_usbip_preview_installer_preflight() {
        let dir = std::env::var_os("CUTTLEFISH_UAC2_TEST_PACKAGE_DIR").unwrap();
        let installer = pin(Path::new(&dir)).unwrap().expect("pinned original installer");
        let path: Vec<u16> = installer.path.as_os_str().encode_wide().chain([0]).collect();
        trust(PCWSTR(path.as_ptr())).unwrap();
    }

    #[test]
    fn shared_transport_cannot_fall_through_to_system_driver_uninstall() {
        for state in [Installation::UsbAbsent, Installation::UsbPaused, Installation::UsbConflict] {
            assert!(manage(state, Action::Uninstall).unwrap().is_err());
        }
        assert!(manage(Installation::Installed, Action::Uninstall).is_none());
    }

    #[test]
    fn substituted_usbip_installer_is_not_actionable() {
        let dir = std::env::temp_dir().join(format!("cuttlefish-usb-pin-{}", std::process::id()));
        let folder = dir.join("Driver");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(INSTALLER);
        std::fs::File::create_new(&file).unwrap().set_len(SIZE).unwrap();
        assert!(pin(&dir).unwrap().is_none());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(folder).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}

#[cfg(test)]
#[path = "uac2_setup_guest.rs"]
mod guest;
