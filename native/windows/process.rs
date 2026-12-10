//! WASAPI process-tree loopback. Activation and packet draining belong to this stream's MTA thread.

use super::{enumerator, Apartment, Frames};
use crate::virtual_audio::{Application, ApplicationVolume};
use ::windows::{
    core::{implement, w, Error, Interface, Owned, Ref, BOOL, HRESULT, PCWSTR, PWSTR},
    Win32::{
        Foundation::{
            GetLastError, APPMODEL_ERROR_NO_APPLICATION, APPMODEL_ERROR_NO_PACKAGE,
            ERROR_NO_MORE_FILES, ERROR_SUCCESS, E_POINTER, FILETIME, HANDLE, INVALID_HANDLE_VALUE,
            S_FALSE, S_OK, WAIT_TIMEOUT, WIN32_ERROR,
        },
        Media::Audio::{
            self as audio, IActivateAudioInterfaceAsyncOperation,
            IActivateAudioInterfaceCompletionHandler,
            IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
        },
        System::{
            Com::{
                CoTaskMemFree,
                StructuredStorage::{
                    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
                },
                BLOB, CLSCTX_ALL,
            },
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::{
                CreateEventW, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, SetEvent,
                WaitForMultipleObjects, WaitForSingleObject, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            },
            Variant::VT_BLOB,
        },
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    mem::ManuallyDrop,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex, OnceLock, Weak,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) const RATE: u32 = 44_100;
// Process filtering works on Windows 10 2004+, the same compatibility floor as OBS.
const MIN_BUILD: u32 = 19041;
const APP_PREFIX: &str = "wasapi-app:v1:";
const LEGACY_PREFIX: &str = "wasapi-process:";
const ID_ERROR: &str = "无效的 Windows 应用标识，请刷新应用列表。";
const EXPIRED: &str = "原进程已退出，无法验证旧标识。请重新选择应用。";
const OFFLINE: &str = "此应用当前没有活跃的播放会话。";
const ROOTS_CHANGED: &str = "应用的播放进程已更改，正在重新连接。";

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    exe: [u16; 260],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetApplicationUserModelId(process: HANDLE, length: *mut u32, value: PWSTR) -> WIN32_ERROR;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
    fn Process32FirstW(snapshot: HANDLE, entry: *mut ProcessEntry) -> BOOL;
    fn Process32NextW(snapshot: HANDLE, entry: *mut ProcessEntry) -> BOOL;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlUpcaseUnicodeChar(unit: u16) -> u16;
}

#[link(name = "crypt32")]
unsafe extern "system" {
    fn CryptHashCertificate2(
        algorithm: PCWSTR,
        flags: u32,
        reserved: *const c_void,
        bytes: *const u8,
        length: u32,
        hash: *mut u8,
        hash_length: *mut u32,
    ) -> BOOL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ProcessKey {
    pid: u32,
    born: u64,
}

struct Process {
    handle: Owned<HANDLE>,
    key: ProcessKey,
}

impl Process {
    fn open(pid: u32) -> ::windows::core::Result<Self> {
        // Holding a real handle also prevents the PID from being recycled during activation.
        unsafe {
            let handle = Owned::new(OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )?);
            let (mut born, mut exited, mut kernel, mut user) = Default::default();
            GetProcessTimes(*handle, &mut born, &mut exited, &mut kernel, &mut user)?;
            let FILETIME {
                dwHighDateTime,
                dwLowDateTime,
            } = born;
            Ok(Self {
                handle,
                key: ProcessKey {
                    pid,
                    born: u64::from(dwHighDateTime) << 32 | u64::from(dwLowDateTime),
                },
            })
        }
    }

    fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(*self.handle, 0) == WAIT_TIMEOUT }
    }

    fn path(&self) -> Option<Vec<u16>> {
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                *self.handle,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut len,
            )
        }
        .ok()?;
        path.truncate(len as usize);
        (!path.is_empty()).then_some(path)
    }

    fn application(&self) -> Option<Application> {
        let path = self.path()?;
        let mut aumid = [0u16; 131];
        let mut len = aumid.len() as u32;
        let status =
            unsafe { GetApplicationUserModelId(*self.handle, &mut len, PWSTR(aumid.as_mut_ptr())) };
        let id = match status {
            ERROR_SUCCESS if (2..=aumid.len() as u32).contains(&len) => {
                stable_id(b"aumid\0", &aumid[..len as usize - 1])?
            }
            APPMODEL_ERROR_NO_APPLICATION | APPMODEL_ERROR_NO_PACKAGE => {
                stable_id(b"exe\0", &path)?
            }
            _ => return None,
        };
        let exe = String::from_utf16_lossy(path.rsplit(|unit| *unit == u16::from(b'\\')).next()?);
        let name = match exe.get(exe.len().saturating_sub(4)..) {
            Some(extension) if extension.eq_ignore_ascii_case(".exe") => &exe[..exe.len() - 4],
            _ => &exe,
        };
        Some(Application {
            id,
            name: name.to_owned(),
            icon: None,
        })
    }
}

fn stable_id(domain: &[u8], value: &[u16]) -> Option<String> {
    let mut bytes = Vec::with_capacity(domain.len() + value.len() * 2);
    bytes.extend_from_slice(domain);
    for &unit in value {
        bytes.extend_from_slice(&unsafe { RtlUpcaseUnicodeChar(unit) }.to_le_bytes());
    }
    let mut digest = [0u8; 32];
    let mut len = digest.len() as u32;
    let success = unsafe {
        CryptHashCertificate2(
            w!("SHA256"),
            0,
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as u32,
            digest.as_mut_ptr(),
            &mut len,
        )
    };
    if !success.as_bool() || len != digest.len() as u32 {
        return None;
    }
    let mut id = String::with_capacity(APP_PREFIX.len() + digest.len() * 2);
    id.push_str(APP_PREFIX);
    for byte in digest {
        use std::fmt::Write;
        write!(id, "{byte:02x}").unwrap();
    }
    Some(id)
}

enum Selector<'a> {
    Stable(&'a str),
    Legacy(ProcessKey),
}

impl<'a> Selector<'a> {
    fn parse(uid: &'a str) -> Option<Self> {
        if let Some(hex) = uid.strip_prefix(APP_PREFIX) {
            return (hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
            .then_some(Self::Stable(uid));
        }
        let (pid, born) = uid.strip_prefix(LEGACY_PREFIX)?.split_once(':')?;
        let (pid, born) = (pid.parse().ok()?, born.parse().ok()?);
        (pid != 0 && pid != std::process::id() && born != 0)
            .then_some(Self::Legacy(ProcessKey { pid, born }))
    }
}

pub fn application_resolve(uid: &str) -> Result<String, String> {
    static VERIFIED: OnceLock<Mutex<BTreeMap<ProcessKey, String>>> = OnceLock::new();
    let key = match Selector::parse(uid).ok_or(ID_ERROR)? {
        Selector::Stable(id) => return Ok(id.to_owned()),
        Selector::Legacy(key) => key,
    };
    let aliases = VERIFIED.get_or_init(Mutex::default);
    if let Some(id) = aliases.lock().unwrap().get(&key) {
        return Ok(id.clone());
    }
    let process = legacy_process(key)?;
    let app = process.application().ok_or("无法验证原进程的应用身份。")?;
    aliases.lock().unwrap().insert(key, app.id.clone());
    Ok(app.id)
}

fn legacy_process(key: ProcessKey) -> Result<Process, String> {
    let process = Process::open(key.pid).map_err(|_| EXPIRED)?;
    if process.key == key && process.alive() {
        Ok(process)
    } else {
        Err(EXPIRED.into())
    }
}

pub(super) fn require_capture_support() -> Result<(), String> {
    if windows_version::OsVersion::current().build < MIN_BUILD {
        return Err(format!(
            "进程音频采集需要 Windows build {MIN_BUILD} 或更新版本。"
        ));
    }
    Ok(())
}

pub fn applications() -> Vec<Application> {
    if require_capture_support().is_err() {
        return Vec::new();
    }
    let Ok(_com) = Apartment::enter() else {
        return Vec::new();
    };
    let Ok(playback) = Playback::scan() else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut apps: Vec<_> = playback
        .sessions
        .iter()
        .map(|session| &playback.owners[&session.pid])
        .filter(|owner| owner.process.alive() && seen.insert(&owner.app.id))
        .map(|owner| owner.app.clone())
        .collect();
    apps.sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));
    apps
}

struct Owner {
    process: Process,
    app: Application,
}

struct Session {
    endpoint: u32,
    pid: u32,
    control: audio::IAudioSessionControl2,
}

struct Playback {
    owners: BTreeMap<u32, Owner>,
    sessions: Vec<Session>,
}

fn active_pid(session: &audio::IAudioSessionControl2) -> Option<u32> {
    unsafe {
        if session.GetState().ok()? != audio::AudioSessionStateActive
            || session.IsSystemSoundsSession() != S_FALSE
        {
            return None;
        }
        // GetProcessId returns a success warning for multi-process sessions.
        let mut pid = 0;
        ((session.vtable().GetProcessId)(session.as_raw(), &mut pid) == S_OK
            && pid != 0
            && pid != std::process::id())
        .then_some(pid)
    }
}

impl Playback {
    fn scan() -> ::windows::core::Result<Self> {
        let mut owners = BTreeMap::<u32, Owner>::new();
        let mut sessions = Vec::new();
        unsafe {
            let endpoints =
                enumerator()?.EnumAudioEndpoints(audio::eRender, audio::DEVICE_STATE_ACTIVE)?;
            for endpoint in 0..endpoints.GetCount()? {
                let Ok(list) = endpoints
                    .Item(endpoint)
                    .and_then(|device| {
                        device.Activate::<audio::IAudioSessionManager2>(CLSCTX_ALL, None)
                    })
                    .and_then(|manager| manager.GetSessionEnumerator())
                else {
                    continue;
                };
                for index in 0..list.GetCount().unwrap_or(0) {
                    let Ok(control) = list
                        .GetSession(index)
                        .and_then(|session| session.cast::<audio::IAudioSessionControl2>())
                    else {
                        continue;
                    };
                    let Some(pid) = active_pid(&control) else {
                        continue;
                    };
                    let owner = match owners.entry(pid) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            let Ok(process) = Process::open(pid) else {
                                continue;
                            };
                            let Some(app) = process.application() else {
                                continue;
                            };
                            entry.insert(Owner { process, app })
                        }
                    };
                    if owner.process.alive() && active_pid(&control) == Some(pid) {
                        sessions.push(Session {
                            endpoint,
                            pid,
                            control,
                        });
                    }
                }
            }
        }
        Ok(Self { owners, sessions })
    }
}

fn session_instance(control: &audio::IAudioSessionControl2) -> ::windows::core::Result<Vec<u16>> {
    unsafe {
        let raw = control.GetSessionInstanceIdentifier()?;
        if raw.0.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        let id = raw.as_wide().to_vec();
        CoTaskMemFree(Some(raw.0.cast()));
        if id.is_empty() {
            Err(Error::from_hresult(E_POINTER))
        } else {
            Ok(id)
        }
    }
}

fn summarize(states: impl IntoIterator<Item = (f32, bool)>) -> ApplicationVolume {
    let mut states = states.into_iter();
    let Some((volume, muted)) = states.next() else {
        return ApplicationVolume::default();
    };
    let mut result = ApplicationVolume {
        volume: Some(volume),
        muted: Some(muted),
        sessions: 1,
        writable: true,
    };
    for (volume, muted) in states {
        result.volume = result.volume.filter(|first| *first == volume);
        result.muted = result.muted.filter(|first| *first == muted);
        result.sessions += 1;
    }
    result
}

pub fn application_volume(
    uid: &str,
    volume: Option<f32>,
    muted: Option<bool>,
) -> Result<ApplicationVolume, String> {
    if volume.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
        return Err("系统应用音量必须在 0–1 之间。".into());
    }
    let uid = application_resolve(uid)?;
    let write = volume.is_some() || muted.is_some();
    let _com = Apartment::enter().map_err(|error| error.to_string())?;
    let playback = Playback::scan().map_err(|error| error.to_string())?;
    let mut seen = BTreeSet::new();
    let mut controls = Vec::new();
    for session in &playback.sessions {
        let owner = &playback.owners[&session.pid];
        if owner.app.id != uid
            || !owner.process.alive()
            || active_pid(&session.control) != Some(session.pid)
        {
            continue;
        }
        let instance = session_instance(&session.control).map_err(|error| error.to_string())?;
        if seen.insert((session.endpoint, instance)) {
            let control = session
                .control
                .cast::<audio::ISimpleAudioVolume>()
                .map_err(|error| error.to_string())?;
            controls.push((session, &owner.process, control));
        }
    }
    if write && controls.is_empty() {
        return Err(OFFLINE.into());
    }
    let mut states = Vec::new();
    for (session, process, control) in controls {
        if !process.alive() || active_pid(&session.control) != Some(session.pid) {
            if write {
                return Err("播放会话已更改，请刷新后重试。".into());
            }
            continue;
        }
        let update = || unsafe {
            if let Some(value) = volume {
                control.SetMasterVolume(value, std::ptr::null())?;
            }
            if let Some(value) = muted {
                control.SetMute(value, std::ptr::null())?;
            }
            Ok::<_, Error>((control.GetMasterVolume()?, control.GetMute()?.as_bool()))
        };
        states.push(update().map_err(|error| format!("无法访问 WASAPI 应用会话音量。{error}"))?);
    }
    Ok(summarize(states))
}

fn parent_snapshot() -> ::windows::core::Result<BTreeMap<u32, u32>> {
    const TH32CS_SNAPPROCESS: u32 = 2;
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if handle == INVALID_HANDLE_VALUE {
            return Err(Error::from_thread());
        }
        let snapshot = Owned::new(handle);
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = size_of_val(&entry) as u32;
        Process32FirstW(*snapshot, &mut entry).ok()?;
        let mut parents = BTreeMap::new();
        loop {
            parents.insert(entry.pid, entry.parent);
            if !Process32NextW(*snapshot, &mut entry).as_bool() {
                let error = GetLastError();
                return if error == ERROR_NO_MORE_FILES {
                    Ok(parents)
                } else {
                    Err(error.into())
                };
            }
        }
    }
}

fn highest_root(
    owner: ProcessKey,
    mut parent: impl FnMut(u32) -> Option<(ProcessKey, bool)>,
) -> ProcessKey {
    let mut root = owner;
    let mut child = owner;
    while let Some((ancestor, matches_app)) = parent(child.pid) {
        if ancestor.born >= child.born {
            break;
        }
        if matches_app {
            root = ancestor;
        }
        child = ancestor;
    }
    root
}

fn capture_roots(id: &str) -> ::windows::core::Result<Vec<Process>> {
    let Playback {
        mut owners,
        sessions,
    } = Playback::scan()?;
    let playing: BTreeSet<_> = sessions
        .into_iter()
        .filter_map(|session| {
            let owner = &owners[&session.pid];
            (owner.app.id == id && owner.process.alive()).then_some(owner.process.key)
        })
        .collect();
    if playing.is_empty() {
        return Ok(Vec::new());
    }
    let parents = parent_snapshot()?;
    let mut ancestors = BTreeMap::<u32, Option<(Process, bool)>>::new();
    let roots: BTreeSet<_> = playing
        .into_iter()
        .map(|owner| {
            highest_root(owner, |child| {
                let pid = *parents.get(&child)?;
                if pid == 0 || pid == std::process::id() {
                    return None;
                }
                if let Some(owner) = owners.get(&pid) {
                    return owner
                        .process
                        .alive()
                        .then_some((owner.process.key, owner.app.id == id));
                }
                let (process, matches) = ancestors
                    .entry(pid)
                    .or_insert_with(|| {
                        let process = Process::open(pid).ok()?;
                        let matches = process.application().is_some_and(|app| app.id == id);
                        Some((process, matches))
                    })
                    .as_ref()?;
                process.alive().then_some((process.key, *matches))
            })
        })
        .collect();
    Ok(roots
        .into_iter()
        .map(|root| {
            if let Some(owner) = owners.remove(&root.pid) {
                owner.process
            } else {
                ancestors.remove(&root.pid).flatten().unwrap().0
            }
        })
        .collect())
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> ::windows::core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

fn activate(pid: u32) -> Result<IAudioClient, String> {
    let mut params = audio::AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: audio::AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: audio::AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: audio::AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: audio::PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // This VT_BLOB borrows stack storage. PropVariantClear would free it as an owned allocation.
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of_val(&params) as u32,
                        pBlobData: std::ptr::from_mut(&mut params).cast(),
                    },
                },
                ..Default::default()
            }),
        },
    });
    let (tx, rx) = mpsc::channel();
    let completion: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
    let operation = unsafe {
        audio::ActivateAudioInterfaceAsync(
            audio::VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop),
            &completion,
        )
    }
    .map_err(|e| format!("WASAPI 无法激活 PID {pid} 的进程回环。{e}"))?;
    rx.recv_timeout(Duration::from_secs(5))
        .map_err(|_| "等待 Windows 激活进程音频超时。")?;
    let mut status = HRESULT::default();
    let mut interface = None;
    unsafe { operation.GetActivateResult(&mut status, &mut interface) }
        .and_then(|()| status.ok())
        .and_then(|()| interface.ok_or_else(|| Error::from_hresult(E_POINTER)))
        .and_then(|it| it.cast())
        .map_err(|e| format!("无法捕获 PID {pid} 的音频。{e}"))
}

pub(super) struct ProcessStream {
    capture: Option<Arc<ProcessCapture>>,
    subscription: u64,
}

type Subscribers = Mutex<BTreeMap<u64, Box<Frames>>>;

static CAPTURES: Mutex<BTreeMap<String, Weak<ProcessCapture>>> = Mutex::new(BTreeMap::new());
static NEXT_SUBSCRIPTION: AtomicU64 = AtomicU64::new(0);

impl ProcessStream {
    pub fn open(id: &str, callback: Box<Frames>) -> Result<Self, String> {
        require_capture_support()?;
        let subscription = NEXT_SUBSCRIPTION.fetch_add(1, Ordering::Relaxed);
        let mut captures = CAPTURES.lock().unwrap_or_else(|error| error.into_inner());
        captures.retain(|_, worker| worker.strong_count() > 0);
        let active = captures
            .get(id)
            .and_then(Weak::upgrade)
            .filter(|worker| worker.failure.get().is_none());
        let capture = match active {
            Some(active) => {
                active
                    .subscribers
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert(subscription, callback);
                active
            }
            None => {
                let worker = Arc::new(ProcessCapture::start(id, subscription, callback)?);
                captures.insert(id.to_owned(), Arc::downgrade(&worker));
                worker
            }
        };
        Ok(Self {
            capture: Some(capture),
            subscription,
        })
    }

    pub fn error(&self) -> Option<String> {
        self.capture.as_ref()?.failure.get().cloned()
    }
}

impl Drop for ProcessStream {
    fn drop(&mut self) {
        let _captures = CAPTURES.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(capture) = self.capture.take() {
            capture
                .subscribers
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&self.subscription);
            drop(capture);
        }
    }
}

struct ProcessCapture {
    stop: Arc<OwnedHandle>,
    worker: Option<JoinHandle<()>>,
    subscribers: Arc<Subscribers>,
    failure: Arc<OnceLock<String>>,
}

impl ProcessCapture {
    fn start(id: &str, subscription: u64, callback: Box<Frames>) -> Result<Self, String> {
        let id = id.to_owned();
        let stop = unsafe {
            CreateEventW(None, true, false, None).map(|h| OwnedHandle::from_raw_handle(h.0))
        }
        .map_err(|e| e.to_string())?;
        let stop = Arc::new(stop);
        let subscribers = Arc::new(Mutex::new(BTreeMap::from([(subscription, callback)])));
        let failure = Arc::new(OnceLock::new());
        let signal = Arc::clone(&stop);
        let audience = Arc::clone(&subscribers);
        let worker_failure = Arc::clone(&failure);
        let (ready, status) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("wasapi-process-loopback".into())
            .spawn(move || {
                let broadcast = move |input: Option<&[f32]>, _: Option<&mut [f32]>| {
                    for callback in audience
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .values_mut()
                    {
                        callback(input, None);
                    }
                };
                if let Err(e) = capture(&id, &signal, &ready, Box::new(broadcast)) {
                    let _ = worker_failure.set(e.clone());
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|e| e.to_string())?;
        let stream = Self {
            stop,
            worker: Some(worker),
            subscribers,
            failure,
        };
        status.recv().map_err(|_| "进程音频线程在启动时退出。")??;
        Ok(stream)
    }
}

impl Drop for ProcessCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(HANDLE(self.stop.as_raw_handle()));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Capture {
    capture: IAudioCaptureClient,
    client: IAudioClient,
    process: Process,
    next_frame: Option<u64>,
}

impl Capture {
    fn open(process: Process, event: HANDLE) -> Result<Self, String> {
        if !process.alive() {
            return Err(ROOTS_CHANGED.into());
        }
        let client = activate(process.key.pid)?;
        let format = audio::WAVEFORMATEX {
            wFormatTag: audio::WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let flags = audio::AUDCLNT_STREAMFLAGS_LOOPBACK
            | audio::AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | audio::AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
        let capture: IAudioCaptureClient = unsafe {
            client
                .Initialize(audio::AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &format, None)
                .map_err(|error| format!("无法初始化进程音频格式。{error}"))?;
            client
                .SetEventHandle(event)
                .map_err(|error| error.to_string())?;
            client.GetService().map_err(|error| error.to_string())?
        };
        Ok(Self {
            capture,
            client,
            process,
            next_frame: None,
        })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

const MIX_DELAY: u64 = RATE as u64 * 40 / 1000;
const MIX_FRAMES: usize = RATE as usize / 4;

struct Mix {
    cursor: u64,
    samples: Vec<f32>,
}

impl Mix {
    fn new(cursor: u64) -> Self {
        Self {
            cursor,
            samples: vec![0.0; MIX_FRAMES * 2],
        }
    }

    fn add(&mut self, start: u64, data: &[f32]) {
        let first = start.max(self.cursor);
        let end = (start + (data.len() / 2) as u64).min(self.cursor + MIX_FRAMES as u64);
        for frame in first..end {
            let to = (frame % MIX_FRAMES as u64) as usize * 2;
            let from = (frame - start) as usize * 2;
            self.samples[to] += data[from];
            self.samples[to + 1] += data[from + 1];
        }
    }

    fn emit(&mut self, end: u64, callback: &mut Frames) {
        if end.saturating_sub(self.cursor) > MIX_FRAMES as u64 {
            self.samples.fill(0.0);
            self.cursor = end;
        }
        while self.cursor < end {
            let offset = (self.cursor % MIX_FRAMES as u64) as usize;
            let frames = ((end - self.cursor) as usize).min(MIX_FRAMES - offset);
            let samples = &mut self.samples[offset * 2..(offset + frames) * 2];
            callback(Some(samples), None);
            samples.fill(0.0);
            self.cursor += frames as u64;
        }
    }
}

fn clock_frames(frequency: i64) -> ::windows::core::Result<u64> {
    let mut counter = 0;
    unsafe { QueryPerformanceCounter(&mut counter)? };
    Ok((counter as u128 * u128::from(RATE) / frequency as u128) as u64)
}

fn capture(
    id: &str,
    stop: &OwnedHandle,
    ready: &mpsc::Sender<Result<(), String>>,
    mut callback: Box<Frames>,
) -> Result<(), String> {
    let _com = Apartment::enter().map_err(|error| error.to_string())?;
    let target = Selector::parse(id).ok_or(ID_ERROR)?;
    let roots = match target {
        Selector::Stable(id) => capture_roots(id).map_err(|error| error.to_string())?,
        Selector::Legacy(key) => vec![legacy_process(key)?],
    };
    if roots.is_empty() {
        return Err(OFFLINE.into());
    }
    let event =
        unsafe { Owned::new(CreateEventW(None, false, false, None).map_err(|e| e.to_string())?) };
    let mut streams = roots
        .into_iter()
        .map(|process| Capture::open(process, *event))
        .collect::<Result<Vec<_>, _>>()?;
    let mut frequency = 0;
    let mut mix = if streams.len() > 1 {
        unsafe { QueryPerformanceFrequency(&mut frequency) }.map_err(|error| error.to_string())?;
        let now = clock_frames(frequency).map_err(|error| error.to_string())?;
        Some(Mix::new(now.saturating_sub(MIX_DELAY)))
    } else {
        None
    };
    for stream in &streams {
        if !stream.process.alive() {
            return Err(ROOTS_CHANGED.into());
        }
        unsafe { stream.client.Start() }
            .map_err(|error| format!("WASAPI 进程采集启动失败。{error}"))?;
    }
    let mut scratch = Vec::new();
    let _ = ready.send(Ok(()));
    // Stop has priority even if the audio service continuously signals new data.
    let handles = [HANDLE(stop.as_raw_handle()), *event];
    let mut refresh = Instant::now() + Duration::from_secs(1);
    let timeout = if mix.is_some() { 10 } else { 250 };
    loop {
        match unsafe { WaitForMultipleObjects(&handles, false, timeout) } {
            result if result.0 == 0 => return Ok(()),
            result if result.0 == 1 || result == WAIT_TIMEOUT => {}
            _ => {
                return Err(format!(
                    "等待 WASAPI 音频事件失败。{}",
                    std::io::Error::last_os_error()
                ))
            }
        }
        if streams.iter().any(|stream| !stream.process.alive()) {
            return Err(ROOTS_CHANGED.into());
        }
        if let Selector::Stable(id) = target {
            if Instant::now() >= refresh {
                let roots = capture_roots(id).map_err(|error| error.to_string())?;
                if !roots.is_empty()
                    && roots
                        .iter()
                        .map(|process| process.key)
                        .ne(streams.iter().map(|stream| stream.process.key))
                {
                    return Err(ROOTS_CHANGED.into());
                }
                refresh = Instant::now() + Duration::from_secs(1);
            }
        }
        for stream in &mut streams {
            let next = &mut stream.next_frame;
            drain(
                &stream.capture,
                &mut scratch,
                handles[0],
                |samples, time, flags| {
                    let Some(mix) = &mut mix else {
                        callback(Some(samples), None);
                        return Ok(());
                    };
                    let frames = (samples.len() / 2) as u64;
                    let expected = (*next).filter(|_| {
                        flags & audio::AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 == 0
                    });
                    let start = if time != 0
                        && flags & audio::AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0
                    {
                        let timestamp = (u128::from(time) * u128::from(RATE) / 10_000_000) as u64;
                        expected
                            .filter(|frame| frame.abs_diff(timestamp) <= 1)
                            .unwrap_or(timestamp)
                    } else {
                        let now = clock_frames(frequency)?;
                        expected
                            .filter(|frame| mix.cursor <= *frame && *frame <= now)
                            .unwrap_or_else(|| now.saturating_sub(frames))
                    };
                    *next = Some(start + frames);
                    mix.add(start, samples);
                    Ok(())
                },
            )
            .map_err(|error| format!("读取 WASAPI 进程音频失败。{error}"))?;
        }
        if let Some(mix) = &mut mix {
            let now = clock_frames(frequency).map_err(|error| error.to_string())?;
            mix.emit(now.saturating_sub(MIX_DELAY), &mut *callback);
        }
    }
}

fn drain(
    capture: &IAudioCaptureClient,
    scratch: &mut Vec<f32>,
    stop: HANDLE,
    mut packet: impl FnMut(&[f32], u64, u32) -> ::windows::core::Result<()>,
) -> ::windows::core::Result<()> {
    unsafe {
        loop {
            let next = capture.GetNextPacketSize()? as usize * 2;
            if next == 0 {
                break;
            }
            // GetBufferSize is unreliable on the process loopback client.
            if next > scratch.len() {
                scratch.resize(next, 0.0);
            }
            let (mut data, mut frames, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut time))?;
            if frames == 0 {
                return Ok(());
            }
            let len = frames as usize * 2;
            let silent = flags & audio::AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            if len > scratch.len() || (!silent && data.is_null()) {
                capture.ReleaseBuffer(frames)?;
                return Err(Error::new(E_POINTER, "invalid audio packet"));
            }
            let output = &mut scratch[..len];
            if silent {
                output.fill(0.0);
            } else {
                let input = std::slice::from_raw_parts(data.cast::<i16>(), len);
                for (dst, &sample) in output.iter_mut().zip(input) {
                    *dst = f32::from(sample) / 32768.0;
                }
            }
            // Finish with the OS-owned memory before invoking the engine callback.
            capture.ReleaseBuffer(frames)?;
            packet(output, time, flags)?;
            if WaitForSingleObject(stop, 0) != WAIT_TIMEOUT {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn test_identity(pid: u32) -> (String, String) {
    let process = Process::open(pid).unwrap();
    let legacy = format!("{LEGACY_PREFIX}{pid}:{}", process.key.born);
    (legacy, process.application().unwrap().id)
}

#[cfg(test)]
pub(super) fn test_root_count(id: &str) -> usize {
    let _com = Apartment::enter().unwrap();
    capture_roots(id).unwrap().len()
}

#[cfg(test)]
#[path = "application_tests.rs"]
mod application_tests;
