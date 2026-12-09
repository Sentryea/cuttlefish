//! WASAPI process-tree loopback. Activation and packet draining belong to this stream's MTA thread.

use super::{enumerator, Apartment, Frames};
use crate::virtual_audio::Application;
use ::windows::{
    core::{implement, Error, Interface, Owned, Ref, HRESULT, PWSTR},
    Win32::{
        Foundation::{E_POINTER, FILETIME, HANDLE, S_OK, WAIT_TIMEOUT},
        Media::Audio::{
            self as audio, IActivateAudioInterfaceAsyncOperation,
            IActivateAudioInterfaceCompletionHandler,
            IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
        },
        System::{
            Com::{
                StructuredStorage::{
                    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
                },
                BLOB, CLSCTX_ALL,
            },
            Threading::{
                CreateEventW, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, SetEvent,
                WaitForMultipleObjects, WaitForSingleObject, INFINITE, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            },
            Variant::VT_BLOB,
        },
    },
};
use std::{
    collections::BTreeSet,
    mem::ManuallyDrop,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{mpsc, Arc, OnceLock},
    thread::{self, JoinHandle},
    time::Duration,
};

pub(super) const RATE: u32 = 44_100;
const MIN_BUILD: u32 = 20348;

struct Process {
    handle: Owned<HANDLE>,
    born: u64,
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
                born: u64::from(dwHighDateTime) << 32 | u64::from(dwLowDateTime),
            })
        }
    }

    fn name(&self) -> Option<String> {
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
        let path = String::from_utf16_lossy(&path[..len as usize]);
        let exe = path.rsplit('\\').next()?;
        Some(exe.strip_suffix(".exe").unwrap_or(exe).to_owned())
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
    let Ok(devices) = enumerator()
        .and_then(|e| unsafe { e.EnumAudioEndpoints(audio::eRender, audio::DEVICE_STATE_ACTIVE) })
    else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut apps = Vec::new();
    unsafe {
        for i in 0..devices.GetCount().unwrap_or(0) {
            let Ok(sessions) = devices
                .Item(i)
                .and_then(|d| d.Activate::<audio::IAudioSessionManager2>(CLSCTX_ALL, None))
                .and_then(|m| m.GetSessionEnumerator())
            else {
                continue;
            };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(session) = sessions
                    .GetSession(j)
                    .and_then(|s| s.cast::<audio::IAudioSessionControl2>())
                else {
                    continue;
                };
                if session.GetState().ok() != Some(audio::AudioSessionStateActive)
                    || session.IsSystemSoundsSession() == S_OK
                {
                    continue;
                }
                // GetProcessId also returns a success *warning* for shared sessions. The
                // wrapper erases it and would present the creator as the only participant.
                let mut pid = 0;
                if (session.vtable().GetProcessId)(session.as_raw(), &mut pid) != S_OK {
                    continue;
                }
                if pid == 0 || pid == std::process::id() || !seen.insert(pid) {
                    continue;
                }
                let Ok(process) = Process::open(pid) else {
                    continue;
                };
                let Some(name) = process.name() else { continue };
                apps.push(Application {
                    id: format!("wasapi-process:{pid}:{}", process.born),
                    name: format!("{name} (PID {pid})"),
                    icon: None,
                });
            }
        }
    }
    apps.sort_by(|a, b| a.name.cmp(&b.name));
    apps
}

fn identity(id: &str) -> Option<(u32, u64)> {
    let (pid, born) = id.strip_prefix("wasapi-process:")?.split_once(':')?;
    let pid = pid.parse().ok()?;
    let born = born.parse().ok()?;
    (pid != 0 && pid != std::process::id() && born != 0).then_some((pid, born))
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
    // Borrowed payload, valid throughout activation. Do not PropVariantClear stack-owned data.
    let prop = PROPVARIANT {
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
    };
    let (tx, rx) = mpsc::channel();
    let completion: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
    let operation = unsafe {
        audio::ActivateAudioInterfaceAsync(
            audio::VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&prop),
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
    stop: Arc<OwnedHandle>,
    worker: Option<JoinHandle<()>>,
}

impl ProcessStream {
    pub fn open(
        id: &str,
        callback: Box<Frames>,
        failure: Arc<OnceLock<String>>,
    ) -> Result<Self, String> {
        require_capture_support()?;
        let (pid, born) =
            identity(id).ok_or("无效的 Windows 进程标识，请刷新并选择正在播放的进程。")?;
        let stop = unsafe {
            CreateEventW(None, true, false, None).map(|h| OwnedHandle::from_raw_handle(h.0))
        }
        .map_err(|e| e.to_string())?;
        let stop = Arc::new(stop);
        let signal = Arc::clone(&stop);
        let (ready, status) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("wasapi-process-loopback".into())
            .spawn(move || {
                if let Err(e) = capture(pid, born, &signal, &ready, callback) {
                    let _ = failure.set(e.clone());
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|e| e.to_string())?;
        let stream = Self {
            stop,
            worker: Some(worker),
        };
        status.recv().map_err(|_| "进程音频线程在启动时退出。")??;
        Ok(stream)
    }
}

impl Drop for ProcessStream {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(HANDLE(self.stop.as_raw_handle()));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn capture(
    pid: u32,
    born: u64,
    stop: &OwnedHandle,
    ready: &mpsc::Sender<Result<(), String>>,
    mut callback: Box<Frames>,
) -> Result<(), String> {
    let _com = Apartment::enter().map_err(|e| e.to_string())?;
    let process = Process::open(pid)
        .map_err(|e| format!("无法打开 PID {pid}，请刷新并选择正在播放的进程。{e}"))?;
    if process.born != born || unsafe { WaitForSingleObject(*process.handle, 0) } != WAIT_TIMEOUT {
        return Err("原进程已退出，请刷新并选择新的进程实例。".into());
    }
    let client = activate(pid)?;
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
    let event =
        unsafe { Owned::new(CreateEventW(None, false, false, None).map_err(|e| e.to_string())?) };
    let (capture, size): (IAudioCaptureClient, _) = unsafe {
        client
            .Initialize(audio::AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &format, None)
            .map_err(|e| format!("无法初始化进程音频格式。{e}"))?;
        client.SetEventHandle(*event).map_err(|e| e.to_string())?;
        (
            client.GetService().map_err(|e| e.to_string())?,
            client.GetBufferSize().map_err(|e| e.to_string())?,
        )
    };
    let mut scratch = vec![0.; size as usize * 2];
    unsafe { client.Start() }.map_err(|e| format!("WASAPI 进程采集启动失败。{e}"))?;
    let _ = ready.send(Ok(()));
    // Stop has priority even if the audio service continuously signals new data.
    let handles = [HANDLE(stop.as_raw_handle()), *process.handle, *event];
    let result = loop {
        match unsafe { WaitForMultipleObjects(&handles, false, INFINITE) }.0 {
            0 => break Ok(()),
            1 => break Err("原进程已退出，请重新选择进程实例。".to_owned()),
            2 => {
                if let Err(e) = drain(&capture, &mut scratch, &mut callback, handles[0]) {
                    break Err(format!("读取 WASAPI 进程音频失败。{e}"));
                }
            }
            _ => {
                break Err(format!(
                    "等待 WASAPI 音频事件失败。{}",
                    std::io::Error::last_os_error()
                ))
            }
        }
    };
    let stopped = unsafe { client.Stop() }.map_err(|e| format!("停止 WASAPI 进程采集失败。{e}"));
    result.and(stopped)
}

fn drain(
    capture: &IAudioCaptureClient,
    scratch: &mut [f32],
    callback: &mut Frames,
    stop: HANDLE,
) -> ::windows::core::Result<()> {
    unsafe {
        while capture.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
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
            callback(Some(output), None);
            if WaitForSingleObject(stop, 0) != WAIT_TIMEOUT {
                break;
            }
        }
    }
    Ok(())
}
