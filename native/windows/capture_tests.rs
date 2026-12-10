//! WASAPI contract checks and opt-in capture tests on a dedicated render endpoint.

use super::*;
use cpal::DeviceDirection;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Instant,
};

const TONE_CHANNEL: &str = "CUTTLEFISH_TEST_TONE_CHANNEL";
const TONE_CHILD_CHANNEL: &str = "CUTTLEFISH_TEST_TONE_CHILD_CHANNEL";
const TONE_ENDPOINT: &str = "CUTTLEFISH_TEST_RENDER_ENDPOINT";

#[test]
fn endpoint_volume_rejects_invalid_values_before_accessing_a_device() {
    let uid = DeviceId::new(cpal::HostId::Wasapi, "validation-only").to_string();
    for value in [-0.01, 1.01, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            device_volume(&uid, false, Some(value)).unwrap_err(),
            "系统设备音量必须在 0–1 之间。"
        );
    }
    let nul = DeviceId::new(cpal::HostId::Wasapi, "endpoint\0suffix").to_string();
    assert_eq!(
        device_volume(&nul, false, Some(0.5)).unwrap_err(),
        "需要 WASAPI 端点 ID。"
    );
}

#[test]
#[ignore = "reads application session metadata from the local WASAPI mixer"]
fn windows_application_session_volume_read_only() {
    let applications = applications();
    let mut sessions = 0;
    for app in &applications {
        assert_eq!(application_resolve(&app.id).unwrap(), app.id);
        let state = application_volume(&app.id, None, None).unwrap();
        sessions += state.sessions;
        assert_eq!(state.writable, state.sessions > 0);
        assert!(state
            .volume
            .is_none_or(|value| (0.0..=1.0).contains(&value)));
        if state.sessions == 0 {
            assert_eq!(state, crate::virtual_audio::ApplicationVolume::default());
        }
    }
    let absent = format!("wasapi-app:v1:{}", "0".repeat(64));
    assert_eq!(
        application_volume(&absent, None, None).unwrap(),
        crate::virtual_audio::ApplicationVolume::default()
    );
    println!(
        "Read volume metadata for {sessions} sessions across {} application identities",
        applications.len()
    );
}

#[test]
#[ignore = "reads active endpoints and opens the current default render endpoint for loopback"]
fn windows_wasapi_read_only_smoke() {
    let build = windows_version::OsVersion::current().build;
    println!("Windows build {build}");
    let host = cpal::default_host();
    let mut endpoints = [0usize; 2];
    for device in host.devices().unwrap() {
        let description = device.description().unwrap();
        let input = match description.direction() {
            DeviceDirection::Input => true,
            DeviceDirection::Output => false,
            other => panic!("WASAPI endpoint has no concrete direction: {other:?}"),
        };
        endpoints[usize::from(input)] += 1;
        let uid = device.id().unwrap().to_string();
        let volume = device_volume(&uid, input, None).unwrap();
        if let Some((value, writable)) = volume {
            assert!((0.0..=1.0).contains(&value));
            assert!(writable);
        }
        assert_eq!(device_volume(&uid, !input, None).unwrap(), None);
        // The direction check must fail before SetMasterVolumeLevelScalar is reached.
        let error = device_volume(&uid, !input, Some(0.5)).unwrap_err();
        assert!(error.contains("方向与节点不符"), "{error}");
        println!(
            "{} | {:?} | {uid} | volume={volume:?}",
            description.name(),
            description.direction()
        );
    }
    assert!(endpoints[0] > 0, "requires an active render endpoint");
    println!("render/capture endpoints: {endpoints:?}");

    let output = host.default_output_device().unwrap();
    let expected_rate = output.default_output_config().unwrap().sample_rate();
    let name = output.description().unwrap().name().to_owned();
    assert!(
        device_volume(&output.id().unwrap().to_string(), false, None)
            .unwrap()
            .is_some()
    );
    // No render stream is created: an idle Windows mixer is allowed to send no packets.
    // Open twice to exercise releasing and reacquiring the capture resources.
    for attempt in 1..=2 {
        let frames = Arc::new(AtomicUsize::new(0));
        let received = Arc::clone(&frames);
        let malformed = Arc::new(AtomicBool::new(false));
        let invalid = Arc::clone(&malformed);
        let (stream, rate) = Stream::system(move |input, output| {
            if let Some(input) = input {
                if output.is_some()
                    || input.len() % 2 != 0
                    || input.iter().any(|sample| !sample.is_finite())
                {
                    invalid.store(true, Ordering::Relaxed);
                }
                received.fetch_add(input.len() / 2, Ordering::Relaxed);
            } else {
                invalid.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        assert_eq!(rate, expected_rate);
        thread::sleep(Duration::from_millis(250));
        assert_eq!(stream.error(), None);
        let closing = Instant::now();
        drop(stream);
        assert!(closing.elapsed() < Duration::from_secs(5));
        assert!(!malformed.load(Ordering::Relaxed));
        println!(
            "system loopback {attempt}: {name}, {rate} Hz, stereo frames={}",
            frames.load(Ordering::Relaxed)
        );
    }
}

#[test]
#[ignore = "child of the process isolation tests"]
fn render_test_tone() {
    let Ok(ch) = std::env::var(TONE_CHANNEL) else {
        return;
    };
    let ch = ch.parse::<usize>().unwrap();
    assert!(ch < 2);
    let uid = std::env::var(TONE_ENDPOINT).expect("requires an explicit test endpoint");
    let output = cpal::default_host()
        .device_by_id(&uid.parse().unwrap())
        .expect("test render endpoint is unavailable");
    let mut n = 0u32;
    let hz = [997., 1301.][ch];
    // WASAPI's shared render stream accepts float with AUTOCONVERTPCM.
    let stream = output
        .build_output_stream::<f32, _, _>(
            cpal::StreamConfig {
                channels: 2,
                sample_rate: 44_100,
                buffer_size: cpal::BufferSize::Default,
            },
            move |buffer: &mut [f32], _| {
                for pair in buffer.chunks_exact_mut(2) {
                    pair.fill(0.);
                    pair[ch] = (n as f64 * std::f64::consts::TAU * hz / 44100.).sin() as f32 * 0.18;
                    n = (n + 1) % 44100;
                }
            },
            |e| eprintln!("Test tone render: {e}"),
            Some(Duration::from_secs(5)),
        )
        .unwrap();
    stream.play().unwrap();
    let _descendant = std::env::var(TONE_CHILD_CHANNEL).ok().map(|channel| {
        let exe = std::env::current_exe().unwrap();
        Tone::start(&exe, channel.parse().unwrap(), &uid, None)
    });
    // Closing stdin is a graceful shutdown, including if the controlling test exits early.
    let _ = std::io::stdin().read(&mut [0u8]);
}

struct Tone(Child);

impl Tone {
    fn start(exe: &Path, channel: usize, render_uid: &str, descendant: Option<usize>) -> Self {
        let mut command = Command::new(exe);
        command
            .args(["render_test_tone", "--ignored", "--nocapture"])
            .env(TONE_CHANNEL, channel.to_string())
            .env(TONE_ENDPOINT, render_uid)
            .env_remove(TONE_CHILD_CHANNEL)
            .stdin(Stdio::piped());
        if let Some(channel) = descendant {
            command.env(TONE_CHILD_CHANNEL, channel.to_string());
        }
        Self(command.spawn().unwrap())
    }
    fn id(&mut self) -> String {
        let (_, uid) = process::test_identity(self.0.id());
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if applications().into_iter().any(|app| app.id == uid) {
                return uid;
            }
            assert!(self.0.try_wait().unwrap().is_none(), "tone process exited");
            assert!(
                Instant::now() < until,
                "tone did not open a WASAPI render session"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }
}

struct FixtureCopy(PathBuf);

impl FixtureCopy {
    fn new(exe: &Path, name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!(
            "cuttlefish-tone-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir(&folder).unwrap();
        let copy = Self(folder.join(exe.file_name().unwrap()));
        std::fs::copy(exe, &copy.0).unwrap();
        copy
    }
}

impl Drop for FixtureCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_dir(self.0.parent().unwrap());
    }
}

impl Drop for Tone {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn observe() -> (Box<Frames>, mpsc::Receiver<Vec<f32>>) {
    let (send, recv) = mpsc::sync_channel(512);
    let cb = move |input: Option<&[f32]>, out: Option<&mut [f32]>| {
        assert!(out.is_none());
        let _ = send.try_send(input.unwrap().to_vec());
    };
    (Box::new(cb), recv)
}

fn peaks(rx: mpsc::Receiver<Vec<f32>>, rate: u32) -> [f32; 2] {
    let mut peak = [0f32; 2];
    let mut frames = 0;
    let until = Instant::now() + Duration::from_secs(5);
    while frames < rate as usize {
        let data = rx
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .expect("capture did not deliver one second of audio");
        for frame in data.chunks_exact(2) {
            for ch in 0..2 {
                peak[ch] = peak[ch].max(frame[ch].abs());
            }
            frames += 1;
        }
    }
    peak
}

#[test]
#[ignore = "requires Windows build 19041+ and an idle, non-default render endpoint"]
fn windows_endpoint_process_isolation() {
    let uid =
        std::env::var(TONE_ENDPOINT).expect("set CUTTLEFISH_TEST_RENDER_ENDPOINT from io list");
    let id: DeviceId = uid.parse().expect("requires a WASAPI render endpoint ID");
    assert_eq!(id.host(), cpal::HostId::Wasapi);
    assert_eq!(
        cpal::default_host()
            .device_by_id(&id)
            .expect("test render endpoint is unavailable")
            .description()
            .unwrap()
            .direction(),
        DeviceDirection::Output,
        "test endpoint must be a playback device"
    );
    {
        let _com = Apartment::enter().unwrap();
        unsafe {
            use ::windows::Win32::System::Com::CoTaskMemFree;
            let devices = enumerator().unwrap();
            for role in [audio::eConsole, audio::eMultimedia, audio::eCommunications] {
                let device = devices
                    .GetDefaultAudioEndpoint(audio::eRender, role)
                    .unwrap();
                let raw = device.GetId().unwrap();
                let name = raw.to_string();
                CoTaskMemFree(Some(raw.0.cast()));
                assert!(
                    !name.unwrap().eq_ignore_ascii_case(id.id()),
                    "test endpoint is a default output"
                );
            }
            let endpoint = devices.GetDevice(&HSTRING::from(id.id())).unwrap();
            let sessions = endpoint
                .Activate::<audio::IAudioSessionManager2>(CLSCTX_ALL, None)
                .and_then(|manager| manager.GetSessionEnumerator())
                .unwrap();
            for i in 0..sessions.GetCount().unwrap() {
                assert_ne!(
                    sessions.GetSession(i).unwrap().GetState().unwrap(),
                    audio::AudioSessionStateActive,
                    "test endpoint has an active audio session"
                );
            }
        }
    }
    process_isolation(&uid);
}

fn process_isolation(render_uid: &str) {
    process::require_capture_support().unwrap();
    let exe = std::env::current_exe().unwrap();
    let left_exe = FixtureCopy::new(&exe, "left");
    let right_exe = FixtureCopy::new(&exe, "right");
    let mut left = Tone::start(&left_exe.0, 0, render_uid, None);
    let mut right = Tone::start(&right_exe.0, 1, render_uid, None);
    let (left_id, right_id) = (left.id(), right.id());
    assert_ne!(left_id, right_id);
    let left_before = application_volume(&left_id, None, None).unwrap();
    let right_before = application_volume(&right_id, None, None).unwrap();
    assert_eq!(left_before.sessions, 1);
    assert_eq!(right_before.sessions, 1);
    assert!(left_before.writable && right_before.writable);
    let changed = application_volume(&left_id, Some(0.375), Some(true)).unwrap();
    assert_eq!(changed.volume, Some(0.375));
    assert_eq!(changed.muted, Some(true));
    assert_eq!(application_volume(&left_id, None, None).unwrap(), changed);
    assert_eq!(application_volume(&right_id, None, None).unwrap(), right_before);
    let restored = application_volume(&left_id, left_before.volume, left_before.muted).unwrap();
    assert_eq!(restored, left_before);
    println!("WASAPI session volume and mute restored after an isolated write");
    let (legacy, _) = process::test_identity(left.0.id());
    assert_eq!(application_resolve(&legacy).unwrap(), left_id);
    let stale = Stream::application(&format!("wasapi-process:{}:1", left.0.id()), |_, _| {});
    assert!(stale.err().is_some_and(|e| e.contains("原进程已退出")));
    let ids = [&left_id, &right_id];
    let captures = ids.map(|id| {
        let (cb, rx) = observe();
        let (stream, rate) = Stream::application(id, cb).unwrap();
        (stream, rate, rx)
    });
    for (ch, (stream, rate, rx)) in captures.into_iter().enumerate() {
        let id = ids[ch];
        assert_eq!(rate, process::RATE);
        let peak = peaks(rx, rate);
        assert!(
            peak[ch] > 0.03 && peak[1 - ch] < 0.001,
            "application {id}: {peak:?}"
        );
        assert_eq!(stream.error(), None);
        println!("process {id}, {rate} Hz, L/R {peak:?}");
    }
    let (legacy_capture, _) = Stream::application(&legacy, |_, _| {}).unwrap();
    assert_eq!(legacy_capture.error(), None);
    drop(legacy_capture);
    let (closing, _) = Stream::application(&left_id, |_, _| {}).unwrap();
    let (cb, rx) = observe();
    let (shared, rate) = Stream::application(&left_id, cb).unwrap();
    assert!(peaks(rx, rate)[0] > 0.03);
    drop(left);
    await_invalidation(&closing);
    await_invalidation(&shared);
    drop(closing);
    drop(shared);
    assert_eq!(
        application_volume(&left_id, None, None).unwrap().sessions,
        0
    );

    let mut restarted = Tone::start(&left_exe.0, 0, render_uid, Some(1));
    assert_eq!(restarted.id(), left_id);
    assert_eq!(application_resolve(&legacy).unwrap(), left_id);
    await_session_count(&left_id, 2);
    assert_eq!(process::test_root_count(&left_id), 1);
    let (cb, rx) = observe();
    let (stream, rate) = Stream::application(&left_id, cb).unwrap();
    assert!(peaks(rx, rate).iter().all(|peak| *peak > 0.03));

    let _independent = Tone::start(&left_exe.0, 0, render_uid, None);
    await_session_count(&left_id, 3);
    await_invalidation(&stream);
    assert_eq!(process::test_root_count(&left_id), 2);
    let (cb, rx) = observe();
    let (stream, rate) = Stream::application(&left_id, cb).unwrap();
    assert!(peaks(rx, rate).iter().all(|peak| *peak > 0.03));
    assert_eq!(stream.error(), None);
}

fn await_invalidation(stream: &Stream) {
    let until = Instant::now() + Duration::from_secs(5);
    while stream.error().is_none() {
        assert!(
            Instant::now() < until,
            "capture did not notice a change to the process roots"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn await_session_count(uid: &str, count: usize) {
    let until = Instant::now() + Duration::from_secs(5);
    while application_volume(uid, None, None).unwrap().sessions != count {
        assert!(
            Instant::now() < until,
            "application did not reach {count} sessions"
        );
        thread::sleep(Duration::from_millis(50));
    }
}
