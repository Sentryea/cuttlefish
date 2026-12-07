//! Keep recording the new take separately. Only the sealing worker touches the previous take.
use super::{media_error, pcm::Layout, MediaOutput};
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(PartialEq, Eq)]
struct Version {
    identity: (u64, u128),
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    change: (i64, i64),
}
impl Version {
    fn read(file: &File) -> io::Result<Self> {
        let meta = file.metadata()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            #[cfg(unix)]
            identity: (meta.dev(), u128::from(meta.ino())),
            #[cfg(windows)]
            identity: win::identity(file)?,
            len: meta.len(),
            modified: meta.modified()?,
            #[cfg(unix)]
            change: (meta.ctime(), meta.ctime_nsec()),
        })
    }
    fn matches(&self, path: &Path, moved: bool) -> io::Result<()> {
        let v = Self::read(&regular(path)?)?;
        // Moving our own entry changes ctime. The old handle and the versioned backup
        // continue to refer to that inode, including any late writes through other handles.
        if v.identity == self.identity
            && v.len == self.len
            && v.modified == self.modified
            && (moved || v == *self)
        {
            Ok(())
        } else {
            Err(io::Error::other("追加目标已被其他程序修改或替换"))
        }
    }
}
fn regular(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("追加目标必须是已有的普通音频文件"));
    }
    Ok(file)
}

pub(super) struct Original {
    file: File,
    version: Version,
    layout: Layout,
}
impl Original {
    pub fn open(settings: &MediaOutput, rate: Option<u32>) -> Result<Self, String> {
        let read = || -> io::Result<Self> {
            let mut file = regular(&settings.path)?;
            let version = Version::read(&file)?;
            let layout = Layout::read(&mut file, settings, rate)?;
            Ok(Self {
                file,
                version,
                layout,
            })
        };
        read().map_err(|e| media_error("无法追加到", &settings.path, e))
    }

    pub fn publish(
        mut self,
        settings: &MediaOutput,
        rate: u32,
        staged: &Path,
    ) -> Result<(), String> {
        let path = &settings.path;
        let joined = staged.with_file_name("joined.pcm-container");
        let mut assemble = || -> io::Result<()> {
            self.version.matches(path, false)?;
            let mut take = File::open(staged)?;
            let next = Layout::read(&mut take, settings, Some(rate))?;
            let mut out = File::create_new(&joined)?;
            self.layout
                .join(&mut self.file, &next, &mut take, &mut out)?;
            out.set_permissions(self.file.metadata()?.permissions())?;
            out.sync_all()?;
            self.version.matches(path, false)
        };
        assemble().map_err(|e| media_error("未发布追加录音", path, e))?;
        let backup =
            move_to_backup(path).map_err(|e| media_error("无法保留追加前的文件", path, e))?;
        // Claim the actual directory entry before publishing. A check followed by an
        // overwriting rename would discard a replacement made in between those calls.
        let publish = self
            .version
            .matches(&backup, true)
            .and_then(|()| move_new(&joined, path));
        if let Err(error) = publish {
            return match move_new(&backup, path) {
                Ok(()) => Err(media_error("追加未发布，已还原目标", path, error)),
                Err(e) => Err(format!(
                    "追加未发布（{error}）。追加前移出的文件位于 {}（还原目标失败：{e}）",
                    backup.display()
                )),
            };
        }
        Ok(())
    }
}
fn move_to_backup(path: &Path) -> io::Result<PathBuf> {
    for i in 1u64.. {
        let mut name = OsString::from(path.file_stem().unwrap());
        name.push(".before-append");
        if i > 1 {
            name.push(format!("-{i}"));
        }
        name.push(".");
        name.push(path.extension().unwrap());
        let backup = path.with_file_name(name);
        match move_new(path, &backup) {
            Ok(()) => return Ok(backup),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

// Move on the same volume only if the destination name is still vacant. Use this
// for all three transitions (save previous, publish, recover) including symlinks.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let name = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(io::Error::from);
    let (from, to) = (name(from)?, name(to)?);
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(windows)]
use win::move_new;
#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
    #[repr(C)]
    struct FileId {
        volume: u64,
        id: [u8; 16],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut c_void,
            class: i32,
            info: *mut FileId,
            size: u32,
        ) -> i32;
        fn MoveFileW(from: *const u16, to: *const u16) -> i32;
    }
    pub(super) fn identity(file: &File) -> io::Result<(u64, u128)> {
        let mut info = FileId {
            volume: 0,
            id: [0; 16],
        };
        // FileIdInfo (18) returns a volume serial and 128-bit file ID.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                18,
                &mut info,
                std::mem::size_of::<FileId>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((info.volume, u128::from_le_bytes(info.id)))
    }
    pub(super) fn move_new(from: &Path, to: &Path) -> io::Result<()> {
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        let (from, to) = (wide(from), wide(to));
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn move_new(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "此平台不支持安全追加",
    ))
}
