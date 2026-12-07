//! Relocate an idle default configuration directory as one unit. The old path
//! remains an alias so saved absolute paths and older launchers keep one writer.
use super::Boards;
use crate::ipc::{self, Client};
use serde::{Deserialize, Serialize};
use std::{fs, io::{self, Write}, path::{Path, PathBuf}};

const RECORD: &str = ".legacy-location.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Relocation {
    version: u32,
    source: PathBuf,
    target: PathBuf,
}

fn populated(directory: &Path) -> io::Result<bool> {
    match fs::read_dir(directory) {
        Ok(mut entries) => entries.next().transpose().map(|entry| entry.is_some()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn record(path: &Path, source: &Path, target: &Path) -> Result<(), String> {
    let location = Relocation { version: 1, source: source.into(), target: target.into() };
    let data = serde_json::to_vec_pretty(&location).map_err(|e| e.to_string())?;
    let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let existing: Relocation = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
                .map_err(|e| format!("迁移记录无效 {}：{e}", path.display()))?;
            return if existing.version == 1 && existing.source == source && existing.target == target {
                Ok(())
            } else {
                Err(format!("配置目录已有其他迁移记录：{}。请使用 --config 选择存档。", path.display()))
            };
        }
        Err(error) => return Err(format!("无法记录配置迁移 {}：{error}", path.display())),
    };
    if let Err(error) = file.write_all(&data).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(format!("无法记录配置迁移 {}：{error}", path.display()));
    }
    Ok(())
}

fn repair_alias(target: &Path, legacy: &[PathBuf]) -> Result<(), String> {
    let path = target.join(RECORD);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("无法读取迁移记录 {}：{error}", path.display())),
    };
    let location: Relocation = serde_json::from_slice(&bytes)
        .map_err(|e| format!("迁移记录无效 {}：{e}", path.display()))?;
    if location.version != 1 || location.target != target || !legacy.contains(&location.source) {
        return Err(format!("配置迁移记录与当前目录不符：{}。请使用 --config 选择存档。", path.display()));
    }
    match fs::symlink_metadata(&location.source) {
        Ok(_) if ipc::canonical_store(&location.source).map_err(|e| e.to_string())? ==
            ipc::canonical_store(target).map_err(|e| e.to_string())? => Ok(()),
        Ok(_) => Err(conflict(&[target.to_owned(), location.source])),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            link_directory(target, &location.source).map_err(|e| format!(
                "配置已在 {}，但无法恢复旧路径 {} 的兼容链接：{e}。请使用 --config 连接新存档。",
                target.display(), location.source.display()))
        }
        Err(error) => Err(error.to_string()),
    }
}

fn conflict(directories: &[PathBuf]) -> String {
    format!("发现多份独立配置，未覆盖或合并：{}。请使用 --config 明确选择 Boards.ron，并整理其他目录后重试迁移。",
        directories.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("；"))
}

pub(super) fn resolve(target: &Path, legacy: &[PathBuf]) -> Result<PathBuf, String> {
    let _migration = ipc::config_migration_guard().map_err(|e| format!("无法锁定默认配置迁移：{e}"))?;
    resolve_locked(target, legacy)
}

fn resolve_locked(target: &Path, legacy: &[PathBuf]) -> Result<PathBuf, String> {
    let target = std::path::absolute(target).map_err(|e| e.to_string())?;
    let legacy = legacy.iter().map(std::path::absolute).collect::<io::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    let mut seen = Vec::new();
    let mut guards = Vec::new();
    let mut busy = Vec::new();
    // Include missing stores: a just-starting engine may hold its lock before
    // writing Boards.ron or accepting the first IPC connection.
    for directory in std::iter::once(&target).chain(&legacy) {
        let client = Client::new(&directory.join("Boards.ron"), true).map_err(|e| e.to_string())?;
        if seen.contains(&client.store) { continue; }
        seen.push(client.store.clone());
        match client.try_store_guard().map_err(|e| format!("无法检查配置是否在用 {}：{e}", directory.display()))? {
            Some(guard) => guards.push(guard),
            None => busy.push(directory.join("Boards.ron")),
        }
    }
    if busy.len() > 1 {
        return Err(format!("多份默认配置正被引擎使用：{}。请使用 --config 连接指定会话。",
            busy.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("；")));
    }
    if let Some(store) = busy.first() {
        if *store == target.join("Boards.ron") {
            repair_alias(&target, &legacy)?;
        } else {
            eprintln!("旧配置仍在使用，继续连接 {}；停止该引擎后，下次默认启动再迁移到 {}。", store.display(), target.display());
        }
        return Ok(store.clone());
    }

    repair_alias(&target, &legacy)?;
    let canonical = ipc::canonical_store(&target).map_err(|e| e.to_string())?;
    let mut sources = Vec::new();
    let mut identities = vec![canonical];
    for directory in &legacy {
        let canonical = ipc::canonical_store(directory).map_err(|e| e.to_string())?;
        if identities.contains(&canonical) { continue; }
        identities.push(canonical);
        if populated(directory).map_err(|e| format!("无法读取旧配置目录 {}：{e}", directory.display()))? {
            sources.push(directory.clone());
        }
    }
    if populated(&target).map_err(|e| format!("无法读取配置目录 {}：{e}", target.display()))? {
        if !sources.is_empty() {
            sources.insert(0, target);
            return Err(conflict(&sources));
        }
        return Ok(target.join("Boards.ron"));
    }
    if sources.len() > 1 { return Err(conflict(&sources)); }
    if let Some(source) = sources.first() {
        if fs::symlink_metadata(source).map_err(|e| e.to_string())?.file_type().is_symlink() {
            return Err(format!("旧配置目录 {} 是自定义链接，请使用 --config 沿用该位置，或先整理链接后迁移。", source.display()));
        }
        Boards::load(&source.join("Boards.ron"))
            .map_err(|e| format!("无法读取旧存档 {}：{e}", source.join("Boards.ron").display()))?;
        relocate(source, &target, link_directory)?;
    }
    Ok(target.join("Boards.ron"))
}

fn relocate(source: &Path, target: &Path, link: impl FnOnce(&Path, &Path) -> io::Result<()>) -> Result<(), String> {
    fs::create_dir_all(target.parent().ok_or("配置路径缺少父目录。")?).map_err(|e| e.to_string())?;
    record(&source.join(RECORD), source, target)?;
    // A directory rename keeps plugins, backups, permissions, relative links and
    // open files together. Cross-volume moves fail intact rather than publish a
    // partial copy of a library that another process can still be editing.
    if target.try_exists().map_err(|e| e.to_string())? {
        fs::remove_dir(target).map_err(|e| format!("目标配置目录不是空目录 {}：{e}", target.display()))?;
    }
    fs::rename(source, target).map_err(|e| format!(
        "无法将配置从 {} 迁移到 {}：{e}。原目录保留，请使用 --config 指定原 Boards.ron。",
        source.display(), target.display()))?;
    if let Err(error) = link(target, source) {
        let rollback = match fs::symlink_metadata(source) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::rename(target, source),
            Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists, "旧路径已被其他进程创建")),
            Err(e) => Err(e),
        };
        return match rollback {
            Ok(()) => Err(format!("无法建立配置兼容链接：{error}。迁移已回退，数据仍在 {}。", source.display())),
            Err(rollback) => Err(format!("无法建立配置兼容链接：{error}；回退失败：{rollback}。数据保留在 {}，请使用 --config 指定该目录下的 Boards.ron。", target.display())),
        };
    }
    eprintln!("配置已迁移到 {}；{} 保留为兼容链接。", target.display(), source.display());
    Ok(())
}

#[cfg(unix)]
fn link_directory(target: &Path, alias: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, alias)
}

// Directory junctions do not need Windows Developer Mode or symlink privileges.
#[cfg(windows)]
fn link_directory(target: &Path, alias: &Path) -> io::Result<()> {
    use std::{ffi::c_void, os::windows::{ffi::OsStrExt, io::{AsRawHandle, FromRawHandle}}};
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, security: *mut c_void,
            disposition: u32, flags: u32, template: *mut c_void) -> *mut c_void;
        fn DeviceIoControl(handle: *mut c_void, code: u32, input: *const c_void, input_len: u32,
            output: *mut c_void, output_len: u32, returned: *mut u32, overlapped: *mut c_void) -> i32;
    }
    let target = target.canonicalize()?;
    let wide: Vec<u16> = target.as_os_str().encode_wide().collect();
    let prefix: Vec<u16> = "\\\\?\\".encode_utf16().collect();
    let display = wide.strip_prefix(prefix.as_slice()).unwrap_or(&wide);
    let substitute: Vec<u16> = "\\??\\".encode_utf16().chain(display.iter().copied()).collect();
    let mut data = Vec::new();
    let path_bytes = (substitute.len() + 1 + display.len() + 1) * 2;
    let data_len = u16::try_from(8 + path_bytes).map_err(|_| io::Error::other("配置目录路径过长"))?;
    data.extend_from_slice(&0xA0000003u32.to_le_bytes()); // IO_REPARSE_TAG_MOUNT_POINT
    data.extend_from_slice(&data_len.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    for field in [0, substitute.len() * 2, (substitute.len() + 1) * 2, display.len() * 2] {
        data.extend_from_slice(&u16::try_from(field).map_err(|_| io::Error::other("配置目录路径过长"))?.to_le_bytes());
    }
    for ch in substitute.iter().copied().chain([0]).chain(display.iter().copied()).chain([0]) {
        data.extend_from_slice(&ch.to_le_bytes());
    }
    fs::create_dir(alias)?;
    let alias_wide = alias.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let result = (|| {
        let handle = unsafe { CreateFileW(alias_wide.as_ptr(), 0x40000000, 0, std::ptr::null_mut(),
            3, 0x02200000, std::ptr::null_mut()) }; // GENERIC_WRITE, OPEN_EXISTING, OPEN_REPARSE_POINT | BACKUP_SEMANTICS
        if handle as isize == -1 { return Err(io::Error::last_os_error()); }
        let file = unsafe { fs::File::from_raw_handle(handle) };
        let mut returned = 0;
        let ok = unsafe { DeviceIoControl(file.as_raw_handle(), 0x000900A4, data.as_ptr().cast(),
            data.len() as u32, std::ptr::null_mut(), 0, &mut returned, std::ptr::null_mut()) }; // FSCTL_SET_REPARSE_POINT
        if ok == 0 { return Err(io::Error::last_os_error()); }
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_dir(alias); }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    const EMPTY: &str = "(version:2,profiles:[(id:1,name:\"Studio\",enabled:false,volume:1.0,muted:false,sources:[],monitors:[],out_channels:2,out_names:[\"L\",\"R\"],wires:[])],virtual_devices:[],active_id:1,next_id:2)";

    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("cuttlefish-migration-{}-{}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn source(&self) -> PathBuf { self.0.join("Application Support/SoundRouter") }
        fn target(&self) -> PathBuf { self.0.join(".config/cuttlefish") }
        fn populate(&self) -> PathBuf {
            let source = self.source();
            fs::create_dir_all(source.join("Extensions/nested")).unwrap();
            fs::create_dir(source.join("Backups")).unwrap();
            for (path, contents) in [("Boards.ron", EMPTY), ("Extensions/nested/voice.srnode.ron", "plugin"),
                ("Backups/manual.json", "backup"), ("backup-settings.json", "{\"keep\":20}"),
                ("recording-shortcuts.json", "{\"start\":\"Control+R\"}"), ("ui-preferences.json", "{\"language\":\"en\"}")] {
                fs::write(source.join(path), contents).unwrap();
            }
            source
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn moves_complete_directory_and_old_and_new_paths_share_one_store() {
        let sandbox = Sandbox::new();
        let source = sandbox.populate();
        let target = sandbox.target();
        let stale = Client::new(&source.join("Boards.ron"), false).unwrap();
        let resolved = resolve_locked(&target, std::slice::from_ref(&source)).unwrap();
        assert_eq!(resolved, target.join("Boards.ron"));
        for path in ["Boards.ron", "Extensions/nested/voice.srnode.ron", "Backups/manual.json", "backup-settings.json", "recording-shortcuts.json", "ui-preferences.json"] {
            assert_eq!(fs::read(source.join(path)).unwrap(), fs::read(target.join(path)).unwrap());
        }
        let old = Client::new(&source.join("Boards.ron"), false).unwrap();
        let new = Client::new(&target.join("Boards.ron"), false).unwrap();
        assert_eq!(old.store, new.store);
        assert!(stale.serve(false, || panic!("must not open audio")).unwrap_err().contains("配置目录已迁移"));
        let _owner = old.try_store_guard().unwrap().unwrap();
        assert!(new.try_store_guard().unwrap().is_none());
        assert_eq!(resolve_locked(&target, std::slice::from_ref(&source)).unwrap(), resolved);
    }

    #[test]
    fn active_legacy_owner_is_kept_even_before_it_writes_or_listens() {
        let sandbox = Sandbox::new();
        let source = sandbox.source();
        let client = Client::new(&source.join("Boards.ron"), false).unwrap();
        let owner = client.try_store_guard().unwrap().unwrap();
        assert_eq!(resolve_locked(&sandbox.target(), std::slice::from_ref(&source)).unwrap(), source.join("Boards.ron"));
        assert!(!sandbox.target().exists());
        assert!(!source.exists());
        drop(owner);
        sandbox.populate();
        assert_eq!(resolve_locked(&sandbox.target(), &[source]).unwrap(), sandbox.target().join("Boards.ron"));
    }

    #[test]
    fn independent_target_or_two_old_libraries_are_reported_without_overwrite() {
        let sandbox = Sandbox::new();
        let source = sandbox.populate();
        let target = sandbox.target();
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("Boards.ron"), "target data").unwrap();
        assert!(resolve_locked(&target, std::slice::from_ref(&source)).unwrap_err().contains("--config"));
        assert_eq!(fs::read_to_string(target.join("Boards.ron")).unwrap(), "target data");
        assert_eq!(fs::read_to_string(source.join("Boards.ron")).unwrap(), EMPTY);
        fs::remove_file(target.join("Boards.ron")).unwrap();
        let other = sandbox.0.join("Application Support/cuttlefish");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("Boards.ron"), EMPTY).unwrap();
        assert!(resolve_locked(&target, &[source, other]).unwrap_err().contains("多份独立配置"));
    }

    #[test]
    fn failure_rolls_back_and_invalid_store_never_moves() {
        let sandbox = Sandbox::new();
        let source = sandbox.populate();
        let target = sandbox.target();
        let error = relocate(&source, &target, |_, _| Err(io::Error::new(io::ErrorKind::PermissionDenied, "fixture denial"))).unwrap_err();
        assert!(error.contains("迁移已回退"));
        assert!(!target.exists());
        assert_eq!(fs::read_to_string(source.join("Boards.ron")).unwrap(), EMPTY);
        assert_eq!(fs::read_to_string(source.join("Extensions/nested/voice.srnode.ron")).unwrap(), "plugin");
        fs::write(source.join("Boards.ron"), "invalid config").unwrap();
        assert!(resolve_locked(&target, std::slice::from_ref(&source)).unwrap_err().contains("无法读取旧存档"));
        assert_eq!(fs::read_to_string(source.join("Boards.ron")).unwrap(), "invalid config");
    }

    #[test]
    fn interruption_after_rename_repairs_the_compatibility_alias() {
        let sandbox = Sandbox::new();
        let source = sandbox.populate();
        let target = sandbox.target();
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        record(&source.join(RECORD), &source, &target).unwrap();
        fs::rename(&source, &target).unwrap();
        assert_eq!(resolve_locked(&target, std::slice::from_ref(&source)).unwrap(), target.join("Boards.ron"));
        assert_eq!(ipc::canonical_store(&source).unwrap(), ipc::canonical_store(&target).unwrap());
    }

    #[test]
    fn a_failed_move_and_existing_empty_target_keep_original_data() {
        let sandbox = Sandbox::new();
        let source = sandbox.populate();
        let target = sandbox.target();
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("do-not-overwrite"), "target").unwrap();
        assert!(relocate(&source, &target, link_directory).is_err());
        assert_eq!(fs::read_to_string(target.join("do-not-overwrite")).unwrap(), "target");
        assert_eq!(fs::read_to_string(source.join("Boards.ron")).unwrap(), EMPTY);
        fs::remove_file(target.join("do-not-overwrite")).unwrap();
        assert_eq!(resolve_locked(&target, &[source]).unwrap(), target.join("Boards.ron"));
    }

    #[test]
    fn two_active_default_stores_require_an_explicit_session() {
        let sandbox = Sandbox::new();
        let source = sandbox.populate();
        let target = sandbox.target();
        let old = Client::new(&source.join("Boards.ron"), false).unwrap();
        let new = Client::new(&target.join("Boards.ron"), false).unwrap();
        let _old_owner = old.try_store_guard().unwrap().unwrap();
        let _new_owner = new.try_store_guard().unwrap().unwrap();
        let error = resolve_locked(&target, std::slice::from_ref(&source)).unwrap_err();
        assert!(error.contains("多份默认配置正被引擎使用"));
        assert!(!target.exists());
        assert_eq!(fs::read_to_string(source.join("Boards.ron")).unwrap(), EMPTY);
    }
}
