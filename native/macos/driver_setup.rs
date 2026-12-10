use super::{Action, DriverInfo, Installation, Outcome};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

const HAL: &str = "/Library/Audio/Plug-Ins/HAL";
const OCCUPIED: &str = "HAL 安装位置已被其他文件占用，不会覆盖或移除。";
const MISSING: &str = "驱动安装包不完整，请使用完整的 macOS 应用。";

fn package(action: Action) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent().filter(|dir| dir.ends_with("Contents/MacOS"))?;
    let resources = macos.parent()?.join("Resources");
    if !resources.symlink_metadata().ok()?.is_dir() { return None; }
    let path = resources.join(match action {
        Action::Install => "cuttlefish Virtual Audio.pkg",
        Action::Uninstall => "Uninstall cuttlefish Virtual Audio.pkg",
    });
    path.symlink_metadata().ok()?.is_file().then_some(path)
}

fn plist_matches(plist: &Path, key: &str, expected: &str) -> Result<bool, String> {
    let result = Command::new("/usr/libexec/PlistBuddy").args(["-c", &format!("Print :{key}")])
        .arg(plist).output().map_err(|error| error.to_string())?;
    Ok(result.status.success() && String::from_utf8_lossy(&result.stdout).trim() == expected)
}

fn installed(path: &Path) -> Result<bool, String> {
    let meta = match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        result => result.map_err(|error| error.to_string())?,
    };
    let contents = path.join("Contents");
    let plist = contents.join("Info.plist");
    if meta.is_dir() && contents.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        && plist.symlink_metadata().is_ok_and(|meta| meta.is_file())
        && plist_matches(&plist, "CFBundleIdentifier", "io.soundrouter.driver")? {
        return Ok(true);
    }
    Err(OCCUPIED.into())
}

fn installation(hal: &Path) -> Result<Installation, String> {
    if hal.ancestors().any(Path::is_symlink) { return Err(OCCUPIED.into()); }
    let current = hal.join("cuttlefish.driver");
    let found = installed(&current)?;
    let legacy = installed(&hal.join("SoundRouter.driver"))?;
    if legacy { return Ok(Installation::Legacy); }
    if !found { return Ok(Installation::Absent); }
    let renamed = plist_matches(&current.join("Contents/Info.plist"), "CFBundleDisplayName", "cuttlefish Virtual Audio")?;
    Ok(if renamed { Installation::Installed } else { Installation::Legacy })
}

pub(super) fn status() -> Result<DriverInfo, String> {
    let state = installation(Path::new(HAL))?;
    let install = state != Installation::Installed;
    let uninstall = state != Installation::Absent;
    let can_install = install && package(Action::Install).is_some();
    let can_uninstall = uninstall && package(Action::Uninstall).is_some();
    Ok(DriverInfo {
        state, can_install, can_uninstall,
        reason: (install != can_install || uninstall != can_uninstall).then_some(MISSING),
    })
}

pub(super) fn manage(action: Action) -> Result<Outcome, String> {
    let pkg = package(action).ok_or(MISSING)?;
    let bundle = pkg.ancestors().nth(3).ok_or(MISSING)?;
    let signature = Command::new("/usr/bin/codesign").args(["--verify", "--strict"])
        .arg(bundle).output().map_err(|error| error.to_string())?;
    if !signature.status.success() { return Err("应用签名校验失败，请重新复制完整的 macOS 应用。".into()); }
    let opened = Command::new("/usr/bin/open").args(["-a", "/System/Library/CoreServices/Installer.app"])
        .arg(pkg).output().map_err(|error| error.to_string())?;
    if !opened.status.success() { return Err(String::from_utf8_lossy(&opened.stderr).trim().to_string()); }
    Ok(Outcome::InstallerOpened)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn old_and_new_locations_are_checked_before_offering_actions() {
        let temp = std::env::temp_dir().canonicalize().unwrap().join(format!("cuttlefish-hal-paths-{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let hal = temp.join("HAL");
        fs::create_dir(&hal).unwrap();
        assert!(matches!(installation(&hal), Ok(Installation::Absent)));
        let legacy = hal.join("SoundRouter.driver");
        let current = hal.join("cuttlefish.driver");
        fs::create_dir_all(legacy.join("Contents")).unwrap();
        let plist = include_str!("../../driver/macos/Info.plist");
        fs::write(legacy.join("Contents/Info.plist"), plist.replace("CFBundleDisplayName", "OldTestKey")).unwrap();
        assert!(matches!(installation(&hal), Ok(Installation::Legacy)));
        fs::rename(&legacy, &current).unwrap();
        assert!(matches!(installation(&hal), Ok(Installation::Legacy)));
        fs::write(current.join("Contents/Info.plist"), plist).unwrap();
        assert!(matches!(installation(&hal), Ok(Installation::Installed)));
        symlink(&current, &legacy).unwrap();
        assert!(installation(&hal).is_err());
        fs::remove_file(&legacy).unwrap();
        fs::create_dir_all(legacy.join("Contents")).unwrap();
        fs::write(legacy.join("Contents/Info.plist"), plist).unwrap();
        assert!(matches!(installation(&hal), Ok(Installation::Legacy)));
        fs::write(legacy.join("Contents/Info.plist"), plist.replace("io.soundrouter.driver", "example.foreign")).unwrap();
        assert!(installation(&hal).is_err());
        fs::remove_dir_all(temp).unwrap();
    }
}
