//! One local endpoint and one kernel-held writer lock per canonical store.

use interprocess::local_socket::{
    prelude::*, ListenerNonblockingMode, ListenerOptions, Name, Stream,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

const VERSION: u8 = 1;

// Keep the original socket, pipe and lock namespaces: a renamed client and an
// older engine must still agree on the sole writer for a store and HAL manifest.

fn store_key(store: &Path) -> String {
    let id = store.as_os_str().as_encoded_bytes().iter().fold(0xcbf29ce484222325u64, |h, &c| {
        (h ^ u64::from(c)).wrapping_mul(0x100000001b3)
    });
    format!("{id:016x}")
}

pub fn canonical_store(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    fn resolve(path: &Path) -> io::Result<PathBuf> {
        match path.canonicalize() {
            Ok(path) => Ok(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let parent = path.parent().ok_or(error)?;
                let dir = resolve(parent)?;
                if path.ends_with("..") {
                    Ok(dir.parent().unwrap_or(&dir).to_path_buf())
                } else {
                    Ok(dir.join(
                        path.file_name()
                            .ok_or_else(|| io::Error::other("存档路径无效"))?,
                    ))
                }
            }
            Err(error) => Err(error),
        }
    }
    resolve(&path)
}

#[cfg(unix)]
fn runtime_dir() -> io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let uid = unsafe { libc::geteuid() };
    let path = PathBuf::from(format!("/tmp/soundrouter-{uid}"));
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&path) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    let m = path.symlink_metadata()?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} 必须是本用户的私有目录", path.display()),
        ));
    }
    Ok(path)
}

/// Default-directory migration is user-wide. Existing engines keep their
/// original store locks, so neither a rename nor a new default can displace one.
pub(crate) fn config_migration_guard() -> io::Result<fs::File> {
    let file = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true)
        .open(runtime_dir()?.join("config-migration.lock"))?;
    file.lock()?;
    Ok(file)
}

#[cfg(windows)]
fn runtime_dir() -> io::Result<PathBuf> {
    let path = PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("缺少 LOCALAPPDATA"))?,
    )
    .join("SoundRouter/Runtime");
    fs::create_dir_all(&path)?;
    Ok(path)
}

#[derive(Clone)]
pub struct Client {
    pub store: PathBuf,
    root: PathBuf,
    key: String,
    isolated: bool,
}

#[derive(Serialize, Deserialize)]
struct Request {
    version: u8,
    store: Vec<u8>,
    isolated: bool,
    request: Value,
}
#[derive(Serialize, Deserialize)]
struct Reply {
    result: Result<Value, String>,
}

impl Client {
    pub fn new(path: &Path, publish: bool) -> io::Result<Self> {
        let store = canonical_store(path)?;
        let root = runtime_dir()?;
        // A short, stable filename fits macOS's sockaddr_un limit. The envelope
        // also checks the actual configuration path, not just its derived name.
        let key = store_key(&store);
        Ok(Self {
            store,
            root,
            key,
            isolated: !publish,
        })
    }
    fn name(&self) -> io::Result<Name<'static>> {
        // A window can outlive its original engine. Follow the compatibility
        // alias if a later default launch safely relocated the idle store.
        let key = store_key(&canonical_store(&self.store)?);
        #[cfg(unix)]
        {
            self.root
                .join(format!("{key}.sock"))
                .to_fs_name::<interprocess::local_socket::GenericFilePath>()
        }
        #[cfg(windows)]
        {
            format!("soundrouter-{key}")
                .to_ns_name::<interprocess::local_socket::GenericNamespaced>()
        }
    }
    pub fn stream(&self) -> io::Result<Stream> {
        Stream::connect(self.name()?)
    }
    fn write_request(&self, stream: &mut Stream, request: Value) -> Result<(), String> {
        json_line(
            stream,
            &Request {
                version: VERSION,
                store: canonical_store(&self.store).map_err(|e| e.to_string())?
                    .as_os_str().as_encoded_bytes().to_vec(),
                isolated: self.isolated,
                request,
            },
        )
        .map_err(|e| e.to_string())
    }
    pub fn send(&self, mut stream: Stream, request: Value) -> Result<Value, String> {
        self.write_request(&mut stream, request)?;
        read_reply(&mut BufReader::new(stream))
    }
    pub fn subscribe(&self, mut receive: impl FnMut(Value) -> bool) -> Result<(), String> {
        let mut socket = self.stream().map_err(|e| e.to_string())?;
        self.write_request(&mut socket, serde_json::json!({"op":"subscribe"}))?;
        let mut input = BufReader::new(socket);
        while receive(read_reply(&mut input)?) {}
        Ok(())
    }
    pub fn request(&self, request: Value) -> Result<Value, String> {
        let stream = self
            .stream()
            .map_err(|e| format!("音频引擎未连接（{}）：{e}", self.store.display()))?;
        self.send(stream, request)
    }
    /// Serialize explicit launchers for this store, not ordinary readers or another store.
    pub fn launch_guard(&self) -> Result<fs::File, String> {
        let key = store_key(&canonical_store(&self.store).map_err(|e| e.to_string())?);
        let path = self.root.join(format!("{key}.launch.lock"));
        let lock = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        Ok(lock)
    }
    pub(crate) fn try_store_guard(&self) -> io::Result<Option<fs::File>> {
        let file = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true)
            .open(self.root.join(format!("{}.lock", self.key)))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => Err(error),
        }
    }
    fn lock(&self, name: &str) -> Result<fs::File, String> {
        let path = self.root.join(format!("{name}.lock"));
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => {
                "另一个引擎已持有此存档或虚拟设备发布权。备用存档请使用 --no-virtual-devices。"
                    .to_owned()
            }
            std::fs::TryLockError::Error(e) => e.to_string(),
        })?;
        Ok(file)
    }
    pub fn serve(&self, publish: bool, ready: impl FnOnce()) -> Result<(), String> {
        // Acquire ownership before touching any store, HAL manifest or device.
        let _owner = self.lock(&self.key)?;
        if canonical_store(&self.store).map_err(|e| e.to_string())? != self.store {
            return Err("配置目录已迁移，请重新打开客户端以连接新的存档位置。".into());
        }
        let _hal = if cfg!(any(target_os = "macos", target_os = "linux")) && publish {
            Some(self.lock("hal")?)
        } else {
            None
        };
        let opts = ListenerOptions::new().name(self.name().map_err(|e| e.to_string())?);
        #[cfg(unix)]
        let opts = opts.try_overwrite(true); // The containing directory is owner-only.
        #[cfg(windows)]
        let opts = {
            use interprocess::os::windows::{
                local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
            };
            opts.security_descriptor(
                SecurityDescriptor::deserialize(widestring::u16cstr!("D:P(A;;GA;;;OW)"))
                    .map_err(|e| e.to_string())?,
            )
        };
        let listener = opts.create_sync().map_err(|e| e.to_string())?;
        let mut control = crate::control::Controller::open(&self.store, publish)?;
        ready();
        let mut watchers = Vec::<Watcher>::new();
        let mut ticking = false;
        loop {
            let now = Instant::now();
            watchers.retain_mut(|w| w.tick(now, &mut control));
            if ticking == watchers.is_empty() {
                ticking = !watchers.is_empty();
                listener
                    .set_nonblocking(if ticking {
                        ListenerNonblockingMode::Accept
                    } else {
                        ListenerNonblockingMode::Neither
                    })
                    .map_err(|e| e.to_string())?;
            }
            let mut stream = match listener.accept() {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(12));
                    continue;
                }
                Err(e) => return Err(e.to_string()),
            };
            #[cfg(unix)]
            {
                // BSD inherits O_NONBLOCK from the listener. Only accept should
                // poll; framed reads/writes must wait for the remaining bytes.
                stream.set_nonblocking(false).map_err(|e| e.to_string())?;
                stream
                    .set_recv_timeout(Some(Duration::from_secs(3)))
                    .map_err(|e| e.to_string())?;
                stream
                    .set_send_timeout(Some(Duration::from_secs(3)))
                    .map_err(|e| e.to_string())?;
            }
            let mut bytes = Vec::new();
            let Ok(n) = BufReader::new(&stream)
                .take(1024 * 1024)
                .read_until(b'\n', &mut bytes)
            else {
                continue;
            };
            if n == 0 {
                continue;
            }
            let request = serde_json::from_slice::<Request>(&bytes)
                .map_err(|e| e.to_string())
                .and_then(|r| {
                    if r.version != VERSION || r.store != self.store.as_os_str().as_encoded_bytes()
                    {
                        return Err("存档或控制协议版本不匹配。".into());
                    }
                    if r.isolated && publish {
                        return Err("此存档正在发布虚拟设备；隔离测试请使用独立 --config。".into());
                    }
                    Ok(r.request)
                });
            if request.as_ref().is_ok_and(|r| r["op"] == "subscribe") {
                watchers.push(Watcher::new(stream));
                continue;
            }
            let result = request.and_then(|r| control.request(r));
            // Closing a window midway through a read must never stop audio.
            let _ = json_line(&mut stream, &Reply { result });
            if control.stopping() {
                break;
            }
        }
        Ok(())
    }
}

fn read_reply(reader: &mut impl BufRead) -> Result<Value, String> {
    let mut bytes = Vec::new();
    reader
        .read_until(b'\n', &mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.is_empty() {
        return Err("引擎已断开连接。".into());
    }
    serde_json::from_slice::<Reply>(&bytes)
        .map_err(|e| e.to_string())?
        .result
}

struct Watcher {
    revision: Option<u64>,
    next: Instant,
    period: Duration,
    tx: mpsc::SyncSender<Reply>,
}
impl Watcher {
    fn new(mut stream: Stream) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Reply>(1);
        // A slow WebView must not block other clients or the engine owner.
        std::thread::spawn(move || {
            for frame in rx {
                if json_line(&mut stream, &frame).is_err() {
                    break;
                }
            }
        });
        Self {
            revision: None,
            next: Instant::now(),
            period: Duration::from_millis(140),
            tx,
        }
    }
    fn tick(&mut self, now: Instant, control: &mut crate::control::Controller) -> bool {
        if now < self.next {
            return true;
        }
        let mut sync = serde_json::json!({"op":"sync"});
        if let Some(r) = self.revision {
            sync["revision"] = r.into();
        }
        let result = control.request(sync);
        let revision = result.as_ref().ok().and_then(|v| v["revision"].as_u64());
        if let Some(profiles) = result
            .as_ref()
            .ok()
            .and_then(|v| v["state"]["profiles"].as_array())
        {
            self.period = Duration::from_millis(if profiles.iter().any(|p| p["enabled"] == true) {
                140
            } else {
                500
            });
        }
        self.next = now + self.period;
        match self.tx.try_send(Reply { result }) {
            Ok(()) => {
                self.revision = revision;
                true
            }
            Err(mpsc::TrySendError::Full(_)) => true,
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        }
    }
}

fn json_line(stream: &mut Stream, value: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    stream.write_all(&bytes)
}
