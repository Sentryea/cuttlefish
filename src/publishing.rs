use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

struct Switch {
    marker: &'static str,
    backend: &'static str,
}

#[cfg(any(target_os = "linux", test))]
const PIPEWIRE: Switch = Switch { marker: "pipewire-publishing.disabled", backend: "PipeWire" };
#[cfg(any(windows, test))]
const USB: Switch = Switch { marker: "uac2-publishing.disabled", backend: "UAC2" };

#[cfg(any(target_os = "linux", test))]
pub(crate) fn enabled(directory: &Path) -> io::Result<bool> {
    PIPEWIRE.enabled(directory)
}

#[cfg(any(all(target_os = "linux", feature = "desktop"), test))]
pub(crate) fn set_enabled(directory: &Path, enable: bool) -> io::Result<()> {
    PIPEWIRE.set_enabled(directory, enable)
}

#[cfg(any(windows, test))]
pub(crate) fn usb_enabled(directory: &Path) -> io::Result<bool> {
    USB.enabled(directory)
}

#[cfg(any(windows, test))]
pub(crate) fn set_usb_enabled(directory: &Path, enable: bool) -> io::Result<()> {
    USB.set_enabled(directory, enable)
}

#[cfg(windows)]
fn check_missing_marker_parent(directory: &Path) -> io::Result<()> {
    for parent in directory.ancestors() {
        let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
        match fs::symlink_metadata(parent) {
            Ok(meta) if meta.is_dir() || (meta.is_symlink() && fs::metadata(parent)?.is_dir()) => return Ok(()),
            Ok(_) => return Err(ErrorKind::NotADirectory.into()),
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Err(ErrorKind::NotFound.into())
}

impl Switch {
    fn enabled(&self, directory: &Path) -> io::Result<bool> {
        match fs::symlink_metadata(directory.join(self.marker)) {
            Ok(meta) if meta.is_file() => Ok(false),
            Ok(_) => Err(io::Error::new(ErrorKind::InvalidData, format!("{} 发布开关不是普通文件。", self.backend))),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                #[cfg(windows)]
                check_missing_marker_parent(directory)?;
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(any(windows, feature = "desktop", test))]
    fn set_enabled(&self, directory: &Path, enable: bool) -> io::Result<()> {
        if self.enabled(directory)? == enable { return Ok(()); }
        let marker = directory.join(self.marker);
        if enable {
            match fs::remove_file(marker) {
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                result => result,
            }
        } else {
            fs::create_dir_all(directory)?;
            match fs::File::create_new(marker) {
                Ok(_) => Ok(()),
                Err(error) if error.kind() == ErrorKind::AlreadyExists && !self.enabled(directory)? => Ok(()),
                Err(error) => Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_switch_defaults_on_and_preserves_other_files() {
        let root = std::env::temp_dir().join(format!("cuttlefish-pipewire-toggle-{}", std::process::id()));
        assert!(enabled(&root).unwrap());
        set_enabled(&root, false).unwrap();
        set_enabled(&root, false).unwrap();
        assert!(!enabled(&root).unwrap());
        let board = root.join("Boards.ron");
        fs::write(&board, "fixture").unwrap();
        set_enabled(&root, true).unwrap();
        set_enabled(&root, true).unwrap();
        assert!(enabled(&root).unwrap());
        fs::create_dir(root.join(PIPEWIRE.marker)).unwrap();
        assert!(set_enabled(&root, true).is_err());
        assert_eq!(fs::read(&board).unwrap(), b"fixture");
        fs::remove_dir(root.join(PIPEWIRE.marker)).unwrap();
        fs::remove_file(board).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn usb_switch_is_idempotent_and_independent_of_pipewire() {
        let root = std::env::temp_dir().join(format!("cuttlefish-usb-toggle-{}", std::process::id()));
        let marker = root.join("uac2-publishing.disabled");
        let board = root.join("Boards.ron");
        assert!(usb_enabled(&root).unwrap());
        set_usb_enabled(&root, true).unwrap();
        assert!(!root.exists());

        set_enabled(&root, false).unwrap();
        fs::write(&board, "fixture").unwrap();
        assert!(usb_enabled(&root).unwrap());
        set_usb_enabled(&root, false).unwrap();
        set_usb_enabled(&root, false).unwrap();
        assert!(marker.is_file());
        assert!(!usb_enabled(&root).unwrap());
        set_usb_enabled(&root, true).unwrap();
        set_usb_enabled(&root, true).unwrap();
        assert!(!enabled(&root).unwrap());
        assert!(usb_enabled(&root).unwrap());

        assert!(usb_enabled(&board).is_err());
        assert!(usb_enabled(&board.join("cuttlefish")).is_err());
        fs::create_dir(&marker).unwrap();
        assert_eq!(usb_enabled(&root).unwrap_err().kind(), ErrorKind::InvalidData);
        for enable in [false, true] {
            assert_eq!(set_usb_enabled(&root, enable).unwrap_err().kind(), ErrorKind::InvalidData);
        }
        assert_eq!(fs::read(&board).unwrap(), b"fixture");
        set_enabled(&root, true).unwrap();
        fs::remove_dir(marker).unwrap();
        fs::remove_file(board).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
