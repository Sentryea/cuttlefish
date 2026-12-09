use std::{ffi::{OsStr, OsString}, io, os::windows::ffi::OsStringExt, path::PathBuf};
use windows::{core::{HSTRING, PCWSTR}, Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{RegCloseKey, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_QUERY_VALUE, KEY_WOW64_64KEY, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY},
}};

pub(crate) const VERSION: &str = "0.9.8.1";
const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{199505b0-b93d-4521-a8c7-897818e0205a}_is1";
pub(crate) const CONFLICT: &str = "检测到其他版本或不完整的 USB/IP 组件。为保护其他应用，cuttlefish 不会覆盖它。请检查已有安装。";
pub(crate) const MISSING: &str = "没有找到 USB/IP 共享总线。请在虚拟设备页安装预览版所需的共享组件。";

pub(crate) enum Transport {
    Missing,
    Installed(PathBuf),
    Conflict,
}

fn read_string(key: &str, field: &str) -> io::Result<Option<OsString>> {
    let (key, field) = (HSTRING::from(key), HSTRING::from(field));
    let mut value = [0u16; 4096];
    let mut size = std::mem::size_of_val(&value) as u32;
    let status = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(key.as_ptr()), PCWSTR(field.as_ptr()),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, None, Some(value.as_mut_ptr().cast()), Some(&mut size))
    };
    match status {
        ERROR_SUCCESS => {
            let end = value.iter().position(|&unit| unit == 0).unwrap_or(value.len());
            Ok(Some(OsString::from_wide(&value[..end])))
        }
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        error => Err(io::Error::from_raw_os_error(error.0 as i32)),
    }
}

fn exists(key: &str) -> io::Result<bool> {
    let mut handle = HKEY::default();
    let key = HSTRING::from(key);
    match unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, &key, None, KEY_WOW64_64KEY | KEY_QUERY_VALUE, &mut handle) } {
        ERROR_SUCCESS => { unsafe { let _ = RegCloseKey(handle); } Ok(true) }
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
        error => Err(io::Error::from_raw_os_error(error.0 as i32)),
    }
}

pub(crate) fn installed() -> io::Result<Transport> {
    let version = read_string(UNINSTALL, "DisplayVersion")?;
    let location = read_string(UNINSTALL, "InstallLocation")?;
    if version.as_deref() == Some(OsStr::new(VERSION)) {
        if let Some(directory) = location.map(PathBuf::from).filter(|dir| dir.is_absolute()) {
            let client = directory.join("usbip.exe");
            if client.try_exists()? && client.is_file() { return Ok(Transport::Installed(client)); }
        }
        return Ok(Transport::Conflict);
    }
    if version.is_some() || location.is_some() || exists(UNINSTALL)? { return Ok(Transport::Conflict); }
    for service in [r"SYSTEM\CurrentControlSet\Services\usbip2_ude", r"SYSTEM\CurrentControlSet\Services\usbip2_filter"] {
        if exists(service)? { return Ok(Transport::Conflict); }
    }
    Ok(Transport::Missing)
}
