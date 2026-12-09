use super::{Action, DriverInfo, Installation, Outcome};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

const DRIVER: &str = "/Library/Audio/Plug-Ins/HAL/SoundRouter.driver";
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

fn installed(path: &Path) -> Result<bool, String> {
    let meta = match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        result => result.map_err(|error| error.to_string())?,
    };
    let contents = path.join("Contents");
    let plist = contents.join("Info.plist");
    if meta.is_dir() && contents.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        && plist.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        let id = Command::new("/usr/libexec/PlistBuddy").args(["-c", "Print :CFBundleIdentifier"])
            .arg(plist).output().map_err(|error| error.to_string())?;
        if id.status.success() && String::from_utf8_lossy(&id.stdout).trim() == "io.soundrouter.driver" {
            return Ok(true);
        }
    }
    Err("HAL 安装位置已被其他文件占用，不会覆盖或移除。".into())
}

pub(super) fn status() -> Result<DriverInfo, String> {
    let found = installed(Path::new(DRIVER))?;
    let available = package(if found { Action::Uninstall } else { Action::Install }).is_some();
    Ok(DriverInfo {
        state: if found { Installation::Installed } else { Installation::Absent },
        can_install: !found && available,
        can_uninstall: found && available,
        reason: (!available).then_some(MISSING),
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
