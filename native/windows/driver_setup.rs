use super::{Action, DriverInfo, Installation, Outcome};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::{fs::{MetadataExt, OpenOptionsExt}, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::Command;

const EXPECTED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/driver-setup.bin"));
const MISSING: &str = "未找到与此应用匹配的驱动安装器。请使用完整的 Windows 发行包。";
const UNSIGNED: &str = "此驱动包没有受系统信任的签名。请使用含微软签名驱动的发行包。";
#[path = "uac2_setup.rs"]
mod usb_setup;
const STATUS_BASE: u32 = 0xCF00;
const REPARSE_POINT: u32 = 0x400;
const OPEN_REPARSE_POINT: u32 = 0x00200000;
const BACKUP_SEMANTICS: u32 = 0x02000000;

struct Helper {
    path: PathBuf,
    _locks: Vec<File>,
}

impl Helper {
    fn open(directory: &Path, expected: &[u8]) -> io::Result<Option<Self>> {
        if expected.is_empty() { return Ok(None); }
        Self::pin(directory, "CuttlefishDriverSetup.exe", expected.len() as u64, |file| {
            let mut bytes = Vec::with_capacity(expected.len());
            file.read_to_end(&mut bytes)?;
            Ok(bytes == expected)
        })
    }

    fn pin(directory: &Path, name: &str, length: u64, verify: impl FnOnce(&mut File) -> io::Result<bool>) -> io::Result<Option<Self>> {
        let base = directory.canonicalize()?;
        let driver = base.join("Driver");
        let path = driver.join(name);
        let mut locks = Vec::new();
        let ancestors: Vec<_> = driver.ancestors().collect();
        for dir in ancestors.into_iter().rev() {
            let lock = OpenOptions::new().access_mode(0x80).share_mode(3)
                .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT).open(dir)?;
            let meta = lock.metadata()?;
            if !meta.is_dir() || meta.file_attributes() & REPARSE_POINT != 0 { return Ok(None); }
            locks.push(lock);
        }
        let mut file = OpenOptions::new().read(true).share_mode(1)
            .custom_flags(OPEN_REPARSE_POINT).open(&path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.file_attributes() & REPARSE_POINT != 0 || meta.len() != length {
            return Ok(None);
        }
        if !verify(&mut file)? { return Ok(None); }
        locks.push(file);
        Ok(Some(Self { path, _locks: locks }))
    }

    fn packaged() -> Result<Option<Self>, String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        match Self::open(exe.parent().ok_or(MISSING)?, EXPECTED) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            result => result.map_err(|error| error.to_string()),
        }
    }

    fn run(&self, verb: &str) -> Result<u32, String> {
        Command::new(&self.path).arg(verb).creation_flags(0x08000000).status()
            .map_err(|error| error.to_string())?.code()
            .map(|code| code as u32).ok_or_else(|| "驱动安装器意外退出。".into())
    }
}

fn failure(code: u32) -> String {
    format!("Windows (0x{code:08X}): {}", io::Error::from_raw_os_error(code as i32))
}

fn decode(code: u32) -> Result<DriverInfo, String> {
    let bits = code.checked_sub(STATUS_BASE).filter(|bits| *bits <= 6).ok_or_else(|| failure(code))?;
    let state = match bits & 3 {
        0 => Installation::Absent,
        1 => Installation::Installed,
        2 => Installation::Staged,
        _ => return Err(failure(code)),
    };
    let trusted = bits & 4 != 0;
    Ok(DriverInfo {
        state,
        can_install: state != Installation::Installed && trusted,
        can_uninstall: state != Installation::Absent,
        reason: (state != Installation::Installed && !trusted).then_some(UNSIGNED),
    })
}

fn usb_engine(state: &serde_json::Value) -> Result<bool, String> {
    if state["publish"] != true { return Err("此窗口不管理系统虚拟设备。".into()); }
    match state["windows_virtual_backend"].as_str() {
        Some("uac2") => Ok(true),
        Some("portcls") => Ok(false),
        _ => Err("无法确认引擎使用的驱动。请从当前版本重启引擎后再试。".into()),
    }
}

pub(super) fn backend_info(state: &serde_json::Value) -> Result<Option<DriverInfo>, String> {
    usb_engine(state)?.then(usb_setup::status).transpose()
}

pub(super) fn manage_usb(state: Installation, action: Action) -> Option<Result<Outcome, String>> {
    usb_setup::manage(state, action)
}

pub(super) fn status() -> Result<DriverInfo, String> {
    match Helper::packaged()? {
        Some(helper) => decode(helper.run("status")?),
        None => Ok(DriverInfo { state: Installation::Unknown, can_install: false, can_uninstall: false, reason: Some(MISSING) }),
    }
}

pub(super) fn manage(action: Action) -> Result<Outcome, String> {
    let helper = Helper::packaged()?.ok_or(MISSING)?;
    match helper.run(match action { Action::Install => "install", Action::Uninstall => "uninstall" })? {
        0 => Ok(Outcome::Completed),
        1223 => Ok(Outcome::Cancelled),
        3010 => Ok(Outcome::RestartRequired),
        code => Err(failure(code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_connected_portcls_engine_allows_native_driver_management() {
        use serde_json::json;
        assert!(usb_engine(&json!({"publish":false,"windows_virtual_backend":"portcls"})).is_err());
        assert!(usb_engine(&json!({"publish":true})).is_err());
        assert!(!usb_engine(&json!({"publish":true,"windows_virtual_backend":"portcls"})).unwrap());
        assert!(usb_engine(&json!({"publish":true,"windows_virtual_backend":"uac2"})).unwrap());
    }

    #[test]
    fn only_recognized_states_enable_actions() {
        assert!(decode(STATUS_BASE).unwrap().reason.is_some());
        assert!(!decode(STATUS_BASE).unwrap().can_install);
        assert!(decode(STATUS_BASE + 1).unwrap().can_uninstall);
        let staged = decode(STATUS_BASE + 6).unwrap();
        assert!(staged.can_install && staged.can_uninstall);
        assert!(decode(STATUS_BASE + 3).is_err());
        assert!(decode(5).is_err());
    }

    #[test]
    fn helper_must_match_and_stay_locked() {
        let temp = std::env::temp_dir().join(format!("cuttlefish-setup-pin-{}", std::process::id()));
        let dir = temp.join("Driver");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("CuttlefishDriverSetup.exe");
        std::fs::write(&file, b"fixture").unwrap();
        assert!(Helper::open(&temp, b"changed").unwrap().is_none());
        let pinned = Helper::open(&temp, b"fixture").unwrap().unwrap();
        assert!(std::fs::write(&file, b"changed").is_err());
        drop(pinned);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
        std::fs::remove_dir(temp).unwrap();
    }
}
