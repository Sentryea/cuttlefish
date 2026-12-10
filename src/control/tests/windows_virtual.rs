//! Exercise the selected Windows virtual backend with a disposable guest and store.
use super::{add, edit, first_profile, wire, Controller, Sandbox, Value};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceDirection, DeviceId, SampleFormat, StreamConfig};
use serde_json::json;
use std::{
    f64::consts::TAU,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const RATE: u32 = 48_000;
const A: &str = "Cuttlefish QA Studio";
const RENAMED: &str = "Cuttlefish QA Studio Renamed";
const B: &str = "Cuttlefish QA Conference";
const TONES: [f64; 2] = [1_000., 1_500.];
const TIMEOUT: Duration = Duration::from_secs(20);

fn await_state<T>(label: &str, mut read: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(result) = read() {
            return result;
        }
        assert!(Instant::now() < deadline, "timed out: {label}");
        thread::sleep(Duration::from_millis(80));
    }
}

fn ready(c: &mut Controller, states: &[&str]) {
    let mut last = Value::Null;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let telemetry = c.request(json!({ "op": "sync" })).unwrap()["telemetry"].clone();
        let statuses = telemetry["device_statuses"].as_array().unwrap();
        if telemetry["driver_status"]["status"] == "ready"
            && statuses.len() == states.len()
            && statuses
                .iter()
                .zip(states)
                .all(|(row, state)| row["status"] == *state)
        {
            return;
        }
        let current = json!({"driver":telemetry["driver_status"], "devices":statuses});
        if current != last {
            println!("publication: {current}");
            last = current;
        }
        assert!(Instant::now() < deadline, "expected {states:?}, got {last}");
        thread::sleep(Duration::from_millis(80));
    }
}

fn inventory() -> Vec<(DeviceId, DeviceDirection, String)> {
    cpal::default_host()
        .devices()
        .unwrap()
        .filter_map(|device| {
            let description = device.description().ok()?;
            Some((
                device.id().ok()?,
                description.direction(),
                description.name().to_owned(),
            ))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pair {
    render: DeviceId,
    capture: DeviceId,
}

fn endpoint_pair(label: &str, matches: impl Fn(&DeviceId, &str) -> bool) -> Pair {
    let mut last = Vec::new();
    await_state(label, || {
        let all = inventory();
        let found: Vec<_> = all
            .iter()
            .filter(|(id, _, name)| matches(id, name))
            .collect();
        if found.len() == 2 {
            let by_flow = |flow| {
                found
                    .iter()
                    .find(|(_, direction, _)| *direction == flow)
                    .map(|(id, _, _)| id.clone())
            };
            if let (Some(render), Some(capture)) = (
                by_flow(DeviceDirection::Output),
                by_flow(DeviceDirection::Input),
            ) {
                println!("{label}: {found:?}");
                return Some(Pair { render, capture });
            }
        }
        if last != all {
            println!("waiting for {label}: {all:?}");
            last = all;
        }
        None
    })
}

fn new_pair(label: &str, before: &[(DeviceId, DeviceDirection, String)]) -> Pair {
    endpoint_pair(label, |id, _| {
        !before.iter().any(|(known, _, _)| known == id) && crate::virtual_audio::owns_endpoint(id)
    })
}

fn assert_present(pair: &Pair) {
    let actual = endpoint_pair("saved WASAPI pair", |id, _| {
        id == &pair.render || id == &pair.capture
    });
    assert_eq!(&actual, pair);
}

fn assert_device_name(c: &Controller, id: u64, expected: &str) {
    let status = c.status();
    let actual = status["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["id"] == id)
        .and_then(|device| device["name"].as_str())
        .unwrap_or_else(|| panic!("missing virtual device {id}"));
    assert_eq!(actual, expected);
}

fn absent(pair: &Pair) {
    await_state("both endpoints withdrawn", || {
        inventory()
            .iter()
            .all(|(id, _, _)| id != &pair.render && id != &pair.capture)
            .then_some(())
    });
}

fn open_stream<T>(
    id: &DeviceId,
    open: impl FnOnce(cpal::Device, Duration) -> Result<T, cpal::Error>,
) -> T {
    let device = cpal::default_host()
        .device_by_id(id)
        .unwrap_or_else(|| panic!("ready WASAPI endpoint {id} is absent"));
    open(device, TIMEOUT)
        .unwrap_or_else(|error| panic!("could not open ready WASAPI endpoint {id}: {error}"))
}

fn test_config(id: &DeviceId, config: cpal::SupportedStreamConfig) -> StreamConfig {
    assert_eq!(config.channels(), 2, "{id}");
    assert_eq!(config.sample_rate(), RATE, "{id}");
    config.config()
}

fn tone(channel: usize) -> impl FnMut(&mut [f32]) {
    let mut index = 0u32;
    move |samples| {
        for frame in samples.chunks_exact_mut(2) {
            frame.fill(0.);
            frame[channel] =
                (TAU * TONES[channel] * f64::from(index) / f64::from(RATE)).sin() as f32 * 0.08;
            index = (index + 1) % RATE;
        }
    }
}

fn render(id: &DeviceId, channel: usize) -> cpal::Stream {
    open_stream(id, |device, timeout| {
        let config = test_config(id, device.default_output_config()?);
        let mut tone = tone(channel);
        let tag = id.to_string();
        device.build_output_stream::<f32, _, _>(
            config,
            move |samples, _| tone(samples),
            move |error| eprintln!("render {tag}: {error}"),
            Some(timeout),
        )
    })
}

fn capture(id: &DeviceId) -> (cpal::Stream, mpsc::Receiver<Result<Vec<f32>, cpal::Error>>) {
    open_stream(id, |device, timeout| {
        let supported = device.default_input_config()?;
        let format = supported.sample_format();
        let config = test_config(id, supported);
        let (send, receive) = mpsc::sync_channel(512);
        let send_error = send.clone();
        let error = move |error| {
            let _ = send_error.try_send(Err(error));
        };
        let stream = match format {
            SampleFormat::F32 => device.build_input_stream(
                config,
                move |samples: &[f32], _| {
                    let _ = send.try_send(Ok(samples.to_vec()));
                },
                error,
                Some(timeout),
            ),
            SampleFormat::I16 => device.build_input_stream(
                config,
                move |samples: &[i16], _| {
                    let _ =
                        send.try_send(Ok(samples.iter().map(|&x| f32::from(x) / 32768.).collect()));
                },
                error,
                Some(timeout),
            ),
            other => panic!("unexpected capture format {other:?} for {id}"),
        }?;
        Ok((stream, receive))
    })
}

fn check_signal(
    label: &str,
    channel: usize,
    read: mpsc::Receiver<Result<Vec<f32>, cpal::Error>>,
) -> bool {
    let warmup = RATE as usize / 4;
    let window = RATE as usize / 50;
    let deadline = Instant::now() + TIMEOUT;
    let mut samples = Vec::new();
    let mut startup_xruns = 0;
    let mut measurement_xruns = 0;
    while samples.len() < 2 * (warmup + RATE as usize) {
        match read
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| panic!("capture {label}: {error}"))
        {
            Ok(block) => samples.extend(block),
            Err(error) if error.kind() == cpal::ErrorKind::Xrun => {
                let frames = samples.len() / 2;
                if frames < warmup {
                    startup_xruns += 1;
                } else {
                    measurement_xruns += 1;
                }
                println!("{label}: WASAPI discontinuity after {frames} captured frames");
            }
            Err(error) => panic!("capture {label}: {error}"),
        }
    }
    // Aggregate short windows so different WASAPI and graph clocks need not be phase coherent.
    let mut target = 0.;
    let mut leakage = [0.; 2];
    let mut sum_squares = 0.;
    let (mut below, mut cycles) = (false, 0);
    let (mut silent_run, mut longest_silence) = (0, 0);
    for block in samples[2 * warmup..][..2 * RATE as usize].chunks_exact(2 * window) {
        let mut re = 0.;
        let mut im = 0.;
        let mut other = (0., 0.);
        for (index, frame) in block.chunks_exact(2).enumerate() {
            let angle = TAU * index as f64 / f64::from(RATE);
            let (sin, cos) = (angle * TONES[channel]).sin_cos();
            let sample = f64::from(frame[channel]);
            sum_squares += sample * sample;
            if sample < -0.01 {
                below = true;
            } else if below && sample > 0.01 {
                below = false;
                cycles += 1;
            }
            if sample.abs() < 1.0 / 32768.0 {
                silent_run += 1;
                longest_silence = longest_silence.max(silent_run);
            } else {
                silent_run = 0;
            }
            re += sample * cos;
            im += sample * sin;
            let (sin, cos) = (angle * TONES[1 - channel]).sin_cos();
            other.0 += sample * cos;
            other.1 += sample * sin;
            leakage[1] += f64::from(frame[1 - channel]).powi(2);
        }
        target += (2. * re.hypot(im) / window as f64).powi(2);
        leakage[0] += (2. * other.0.hypot(other.1) / window as f64).powi(2);
    }
    let peak = (target / 50.).sqrt();
    let foreign_tone = (leakage[0] / 50.).sqrt();
    let other_channel = (leakage[1] / f64::from(RATE)).sqrt();
    let rms = (sum_squares / f64::from(RATE)).sqrt();
    let isolated = peak > 0.025 && foreign_tone < peak * 0.05 && other_channel < peak * 0.05;
    println!("{label}: {} Hz on channel {}, {peak:.6} FS; {} Hz {foreign_tone:.6} FS; other channel {other_channel:.6} FS RMS; signal {rms:.6} FS RMS; {cycles} cycles crossing ±0.01 FS in 1 s; longest silence {longest_silence} frames; isolated={isolated}; WASAPI discontinuities: warmup={startup_xruns}, measurement={measurement_xruns}",
        TONES[channel], channel + 1, TONES[1 - channel]);
    isolated && measurement_xruns == 0
}

fn crossed_audio(c: &mut Controller, a: &Pair, b: &Pair) -> bool {
    await_state("four running graph streams", || {
        let telemetry = c.request(json!({ "op": "sync" })).unwrap()["telemetry"].clone();
        let streams = telemetry["streams"].as_array().unwrap();
        (streams.len() == 4
            && streams.iter().all(|s| {
                s["state"] == "running"
                    && s["sample_rate"] == RATE
                    && s["buffer_frames"] == 512
                    && s["channels"] == 2
            }))
        .then_some(())
    });
    let transmit = [render(&a.render, 0), render(&b.render, 1)];
    let (record_a, samples_a) = capture(&a.capture);
    let (record_b, samples_b) = capture(&b.capture);
    for stream in [&transmit[0], &transmit[1], &record_a, &record_b] {
        stream.play().unwrap();
    }
    let a_passed = check_signal(&a.capture.to_string(), 1, samples_a);
    let b_passed = check_signal(&b.capture.to_string(), 0, samples_b);
    let sync = c.request(json!({"op":"sync"})).unwrap();
    println!("crossed graph streams: {}", sync["telemetry"]["streams"]);
    a_passed && b_passed
}

const FORMAT_TONES: [f64; 8] = [400., 650., 900., 1150., 1400., 1650., 1900., 2150.];

type CaptureBlock = (Vec<f32>, bool);

fn exact_wasapi(
    pair: &Pair,
    channels: usize,
    packets: mpsc::SyncSender<CaptureBlock>,
    stop: mpsc::Receiver<()>,
) -> windows::core::Result<()> {
    use cuttlefish_uac2::ChannelLayout;
    use std::{ptr, slice};
    use windows::{
        core::{GUID, PCWSTR},
        Win32::{
            Media::Audio::{
                IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
                MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
                AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
                AUDCLNT_SHAREMODE_EXCLUSIVE,
            },
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
                COINIT_MULTITHREADED,
            },
        },
    };

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _apartment = Apartment;
    let layout = ChannelLayout::from_channels(channels).unwrap();
    let frame_bytes = channels * 3;
    let format = WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: 0xfffe,
            nChannels: channels as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * frame_bytes as u32,
            nBlockAlign: frame_bytes as u16,
            wBitsPerSample: 24,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 24 },
        dwChannelMask: layout.channel_mask(),
        SubFormat: GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71),
    };
    let endpoints: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let open = |id: &DeviceId| unsafe {
        let raw: Vec<_> = id.id().encode_utf16().chain([0]).collect();
        let client = endpoints.GetDevice(PCWSTR(raw.as_ptr()))?.Activate::<IAudioClient>(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let (mix_channels, mix_rate) = ((*mix).nChannels, (*mix).nSamplesPerSec);
        CoTaskMemFree(Some(mix.cast()));
        println!("{id}: shared mix {mix_channels} ch / {mix_rate} Hz; opening {channels} ch / {RATE} Hz in exclusive mode");
        client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &raw const format.Format, None).ok()?;
        client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, 0, 400_000, 0, &raw const format.Format, None)?;
        Ok::<_, windows::core::Error>(client)
    };
    let output = open(&pair.render)?;
    let input = open(&pair.capture)?;
    unsafe {
        let render = output.GetService::<IAudioRenderClient>()?;
        let capture = input.GetService::<IAudioCaptureClient>()?;
        let capacity = output.GetBufferSize()?;
        let mut frame_index = 0;
        let mut write = |frames: u32| -> windows::core::Result<()> {
            let buffer = render.GetBuffer(frames)?;
            let samples = slice::from_raw_parts_mut(buffer, frames as usize * frame_bytes);
            for frame in samples.chunks_exact_mut(frame_bytes) {
                let phase = TAU * f64::from(frame_index) / f64::from(RATE);
                for (sample, tone) in frame.chunks_exact_mut(3).zip(FORMAT_TONES) {
                    let pcm = ((phase * tone).sin() * 0.08 * 8_388_608.).round() as i32;
                    sample.copy_from_slice(&pcm.to_le_bytes()[..3]);
                }
                frame_index = (frame_index + 1) % RATE;
            }
            render.ReleaseBuffer(frames, 0)
        };
        write(capacity)?;
        input.Start()?;
        output.Start()?;
        while stop.try_recv() == Err(mpsc::TryRecvError::Empty) {
            let available = capacity.saturating_sub(output.GetCurrentPadding()?);
            if available > 0 {
                write(available)?;
            }
            loop {
                let (mut data, mut frames, mut flags) = (ptr::null_mut(), 0, 0);
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                if frames == 0 {
                    break;
                }
                let count = frames as usize * channels;
                let block = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    vec![0.; count]
                } else {
                    slice::from_raw_parts(data, count * 3).chunks_exact(3).map(|sample| {
                        let pcm = i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8;
                        pcm as f32 / 8_388_608.
                    }).collect()
                };
                capture.ReleaseBuffer(frames)?;
                let discontinuity = flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
                let _ = packets.try_send((block, discontinuity));
            }
            thread::sleep(Duration::from_millis(2));
        }
        output.Stop()?;
        input.Stop()?;
    }
    Ok(())
}

fn check_layout_audio(
    channels: usize,
    buffer_frames: u32,
    read: &mpsc::Receiver<CaptureBlock>,
) {
    let warmup = RATE as usize / 2;
    let window = RATE as usize / 50;
    let deadline = Instant::now() + TIMEOUT;
    let mut samples = Vec::new();
    let mut xruns = 0;
    while samples.len() < channels * (warmup + RATE as usize) {
        let (block, discontinuity) = read
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("timed out waiting for WASAPI capture");
        assert_eq!(block.len() % channels, 0);
        xruns += usize::from(discontinuity && samples.len() >= channels * warmup);
        samples.extend(block);
        assert!(Instant::now() < deadline, "WASAPI capture did not advance");
    }
    let basis: Vec<_> = FORMAT_TONES[..channels].iter().map(|tone| {
        (0..window)
            .map(|frame| (TAU * tone * frame as f64 / f64::from(RATE)).sin_cos())
            .collect::<Vec<_>>()
    }).collect();
    for channel in 0..channels {
        let peaks: Vec<_> = basis.iter().map(|tone| {
            let power: f64 = samples[channels * warmup..][..channels * RATE as usize]
                .chunks_exact(channels * window)
                .map(|block| {
                    let (mut re, mut im) = (0., 0.);
                    for (frame, &(sin, cos)) in block.chunks_exact(channels).zip(tone) {
                        let sample = f64::from(frame[channel]);
                        re += sample * cos;
                        im += sample * sin;
                    }
                    (2. * re.hypot(im) / window as f64).powi(2)
                })
                .sum();
            (power / 50.).sqrt()
        }).collect();
        let expected = channel ^ 1;
        let peak = peaks[expected];
        println!("{channels} ch / {buffer_frames} frames, capture channel {}: {peaks:?} FS, measurement XRUNs={xruns}", channel + 1);
        assert!(peak > 0.025);
        assert!(peaks.iter().enumerate().all(|(tone, level)| tone == expected || *level < peak * 0.05));
    }
    assert_eq!(xruns, 0, "WASAPI capture discontinuities at {channels} ch / {buffer_frames} frames");
}

#[test]
#[ignore = "requires the USB/IP controller in a disposable Windows x64 guest"]
fn windows_uac2_multichannel_wasapi() {
    assert_eq!(std::env::var("CUTTLEFISH_WINDOWS_BACKEND").as_deref(), Ok("uac2"));
    let dir = Sandbox::new();
    let file = dir.file();
    let mut offline = Controller::open(&file, false).unwrap();
    let id = offline.status()["devices"][0]["id"].as_u64().unwrap();
    let state = edit(&mut offline, json!({"op":"device.update","id":id,"patch":{
        "name":A,"enabled":false,"channels":4,"format":{"sample_rate":RATE,"buffer_frames":512}
    }})).unwrap();
    let uid = state["devices"][0]["io_uid"].clone();
    let source = add(&mut offline, json!({"op":"source.add","source_kind":"device","uid":uid}));
    let monitor = add(&mut offline, json!({"op":"monitor.add","uid":uid}));
    edit(&mut offline, json!({"op":"profile.rate","id":1,"sample_rate":RATE})).unwrap();
    drop(offline);

    let before = inventory();
    let mut controller = Controller::open(&file, true).unwrap();
    ready(&mut controller, &["disabled"]);
    let mut last_pair = None;
    for (channels, previously_wired) in [(4, 0), (8, 4)] {
        let state = edit(&mut controller, json!({"op":"device.update","id":id,"patch":{
            "enabled":true,"channels":channels,"format":{"sample_rate":RATE,"buffer_frames":512}
        }})).unwrap();
        assert_eq!(state["devices"][0]["id"], id);
        assert_eq!(state["devices"][0]["io_uid"], uid);
        for channel in previously_wired..channels {
            wire(&mut controller, &source, channel, &monitor, channel ^ 1);
        }
        if previously_wired == 0 {
            edit(&mut controller, json!({"op":"profile.start","id":1})).unwrap();
        }
        ready(&mut controller, &["ready"]);
        let pair = new_pair(&format!("{channels}-channel WASAPI endpoints"), &before);
        thread::scope(|scope| {
            let (keep_open, stop) = mpsc::channel();
            let (send, samples) = mpsc::sync_channel(512);
            let endpoints = &pair;
            let worker = scope.spawn(move || {
                exact_wasapi(endpoints, channels, send, stop).expect("exclusive WASAPI loopback failed");
            });
            for buffer_frames in [512, 128, 256, 1024] {
                if buffer_frames != 512 {
                    edit(&mut controller, json!({"op":"device.update","id":id,"patch":{
                        "format":{"sample_rate":RATE,"buffer_frames":buffer_frames}
                    }})).unwrap();
                }
                await_state("both virtual bridge streams running at the requested format", || {
                    let telemetry = controller.request(json!({"op":"sync"})).unwrap()["telemetry"].clone();
                    let streams = telemetry["streams"].as_array().unwrap();
                    (telemetry["adjustable_format"] == true && streams.len() == 2
                        && streams.iter().all(|stream| {
                            stream["state"] == "running"
                                && stream["channels"] == channels
                                && stream["sample_rate"] == RATE
                                && stream["buffer_frames"] == buffer_frames
                        })).then(|| println!("bridge streams: {streams:?}"))
                });
                assert_present(&pair);
                samples.try_iter().for_each(drop);
                check_layout_audio(channels, buffer_frames, &samples);
            }
            drop(keep_open);
            worker.join().unwrap();
        });
        last_pair = Some(pair);
    }
    drop(controller);
    absent(&last_pair.unwrap());
}

fn measure_callback_delay(render: &DeviceId, record: &DeviceId) {
    use std::sync::{atomic::{AtomicBool, Ordering}, Arc};

    let armed = Arc::new(AtomicBool::new(false));
    let trigger = armed.clone();
    let (sent, emission) = mpsc::sync_channel(1);
    let (reader, received) = capture(record);
    let writer = open_stream(render, |device, timeout| {
        device.build_output_stream(
            test_config(render, device.default_output_config()?),
            move |samples: &mut [f32], _| {
                samples.fill(0.);
                if trigger.swap(false, Ordering::AcqRel) {
                    let _ = sent.try_send(Instant::now());
                    for frame in samples.chunks_exact_mut(2).take(96) {
                        frame[0] = 0.15;
                    }
                }
            },
            |error| eprintln!("latency render: {error}"),
            Some(timeout),
        )
    });
    reader.play().unwrap();
    writer.play().unwrap();
    let mut delays = Vec::new();
    for _ in 0..3 {
        thread::sleep(Duration::from_millis(500));
        received.try_iter().for_each(drop);
        armed.store(true, Ordering::Release);
        let start = emission.recv_timeout(TIMEOUT).unwrap();
        loop {
            let block = received.recv_timeout(TIMEOUT.saturating_sub(start.elapsed())).expect("no captured latency pulse");
            match block {
                Ok(samples) if samples.chunks_exact(2).any(|frame| frame[0].abs() > 0.015) => break,
                Ok(_) => {}
                Err(error) if error.kind() == cpal::ErrorKind::Xrun => {}
                Err(error) => panic!("latency capture: {error}"),
            }
            assert!(start.elapsed() < TIMEOUT, "latency pulse never reached capture");
        }
        delays.push(start.elapsed().as_secs_f64() * 1000.);
    }
    println!("Render callback to capture reader (includes both WASAPI buffers and scheduling), ms: {delays:?}");
}

#[test]
#[ignore = "run the Before and After phases on either side of a Secure Boot guest restart"]
fn windows_uac2_reboot_binding() {
    use std::{fs, path::PathBuf};

    assert_eq!(std::env::var("CUTTLEFISH_WINDOWS_BACKEND").as_deref(), Ok("uac2"));
    let dir = PathBuf::from(std::env::var_os("CUTTLEFISH_UAC2_QA_DIR").unwrap());
    let file = dir.join("Boards.ron");
    let record = dir.join("bindings.json");
    let phase = std::env::var("CUTTLEFISH_UAC2_QA_PHASE").unwrap();
    let binding = |pair: &Pair| json!([pair.render.to_string(), pair.capture.to_string()]);
    if phase == "Before" {
        fs::create_dir(&dir).unwrap();
        let mut c = Controller::open(&file, false).unwrap();
        let id = c.status()["devices"][0]["id"].as_u64().unwrap();
        edit(&mut c, json!({"op":"device.update","id":id,"patch":{"name":A,"enabled":true}})).unwrap();
        let saved = edit(&mut c, json!({"op":"device.create","patch":{"name":B,"enabled":false}})).unwrap();
        let devices = &saved["devices"];
        let source = add(&mut c, json!({"op":"source.add","source_kind":"device","uid":devices[0]["io_uid"]}));
        let monitor = add(&mut c, json!({"op":"monitor.add","uid":devices[1]["io_uid"]}));
        wire(&mut c, &source, 0, &monitor, 0);
        drop(c);
        let before = inventory();
        let mut c = Controller::open(&file, true).unwrap();
        ready(&mut c, &["ready", "disabled"]);
        let first = new_pair(A, &before);
        let before = inventory();
        edit(&mut c, json!({"op":"device.update","id":devices[1]["id"],"patch":{"enabled":true}})).unwrap();
        ready(&mut c, &["ready", "ready"]);
        let second = new_pair(B, &before);
        let state = c.status();
        let evidence = json!({"pairs":[binding(&first),binding(&second)], "devices":state["devices"],
            "wires":first_profile(&state)["wires"]});
        println!("before restart: {evidence}");
        fs::write(&record, evidence.to_string()).unwrap();
    } else {
        assert_eq!(phase, "After");
        let expected: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        let mut c = Controller::open(&file, true).unwrap();
        ready(&mut c, &["ready", "ready"]);
        let state = c.status();
        assert_eq!(state["devices"], expected["devices"]);
        assert_eq!(first_profile(&state)["wires"], expected["wires"]);
        let pairs: Vec<_> = expected["pairs"].as_array().unwrap().iter().map(|ids| Pair {
            render: ids[0].as_str().unwrap().parse().unwrap(),
            capture: ids[1].as_str().unwrap().parse().unwrap(),
        }).collect();
        for pair in &pairs { assert_present(pair); }
        edit(&mut c, json!({"op":"device.update","id":expected["devices"][0]["id"],"patch":{"enabled":false}})).unwrap();
        ready(&mut c, &["disabled", "ready"]);
        absent(&pairs[0]);
        assert_present(&pairs[1]);
        println!("after restart: saved logical IDs, routes and both WASAPI pairs matched");
    }
}

#[test]
#[ignore = "requires a disposable Windows x64 guest with the cuttlefish PortCls driver loaded"]
fn windows_virtual_devices_bridge_probe() {
    use crate::virtual_audio::{BridgeAccess, Device, Format, Publisher, Status, Stream};

    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let format = Format::default();
    let mut manifest = Vec::new();
    let mut pairs = Vec::new();
    for (id, name) in [
        (7001, "Cuttlefish QA Bridge A"),
        (7002, "Cuttlefish QA Bridge B"),
    ] {
        let before = inventory();
        manifest.push(Device {
            id,
            name: name.into(),
            channels: 2,
            format,
        });
        await_state(name, || {
            let report = publisher.sync_report(&manifest);
            assert_eq!(report.status, Status::Ready);
            assert!(report.errors.is_empty(), "{:?}", report.errors);
            report.checking.is_empty().then_some(())
        });
        pairs.push(new_pair(name, &before));
    }

    let [a, b] = pairs.as_slice() else {
        unreachable!()
    };
    let transmit = [render(&a.render, 0), render(&b.render, 1)];
    let (record_a, samples_a) = capture(&a.capture);
    let (record_b, samples_b) = capture(&b.capture);
    for stream in [&transmit[0], &transmit[1], &record_a, &record_b] {
        stream.play().unwrap();
    }

    let mut exchanges = Vec::new();
    for (channel, device) in manifest.iter().enumerate() {
        let (send, receive) = mpsc::sync_channel(512);
        let (send_timing, receive_timing) = mpsc::sync_channel(1);
        let (mut start, mut last) = (None, None);
        let (mut intervals, mut long_gaps) = (0, 0);
        let mut longest = Duration::ZERO;
        let read = Stream::bridge(&access, device.id, true, 2, format, move |input, _| {
            let samples = input.unwrap();
            if intervals < 100 {
                let now = Instant::now();
                let start = *start.get_or_insert(now);
                if let Some(last) = last.replace(now) {
                    let gap = now - last;
                    longest = longest.max(gap);
                    long_gaps += usize::from(gap > Duration::from_millis(16));
                    intervals += 1;
                    if intervals == 100 {
                        let frame_rate =
                            (intervals * (samples.len() / 2)) as f64 / (now - start).as_secs_f64();
                        let _ = send_timing.try_send((frame_rate, longest, long_gaps));
                    }
                }
            }
            let _ = send.try_send(Ok(samples.to_vec()));
        })
        .unwrap();
        let mut generate = tone(1 - channel);
        let write = Stream::bridge(&access, device.id, false, 2, format, move |_, output| {
            generate(output.unwrap());
        })
        .unwrap();
        exchanges.push((read, write, receive, receive_timing));
    }

    let a_output = check_signal(&format!("IOCTL write to {}", a.capture), 1, samples_a);
    let b_output = check_signal(&format!("IOCTL write to {}", b.capture), 0, samples_b);
    let mut passed = a_output && b_output;
    for (channel, (read, write, receive, timing)) in exchanges.into_iter().enumerate() {
        let label = format!("{} to IOCTL read", pairs[channel].render);
        let (frames_per_sec, longest, long_gaps) = timing.recv_timeout(TIMEOUT).unwrap();
        println!("{label}: {frames_per_sec:.1} frames/s; longest exchange gap {longest:?}; {long_gaps}/100 gaps over 16 ms");
        passed &= check_signal(&label, channel, receive);
        assert_eq!(read.error(), None);
        assert_eq!(write.error(), None);
    }
    assert!(passed, "direct WASAPI bridge capture failed");
}

#[test]
#[ignore = "requires a disposable Windows x64 guest with the selected backend installed"]
fn windows_virtual_devices_crossed_wasapi_and_lifecycle() {
    let dir = Sandbox::new();
    let file = dir.file();
    let mut c = Controller::open(&file, false).unwrap();
    let id_a = c.status()["devices"][0]["id"].as_u64().unwrap();
    edit(
        &mut c,
        json!({"op":"device.update","id":id_a,"patch":{"name":A,"enabled":false}}),
    )
    .unwrap();
    let state = edit(
        &mut c,
        json!({"op":"device.create","patch":{"name":B,"enabled":false}}),
    )
    .unwrap();
    let id_b = state["devices"][1]["id"].as_u64().unwrap();
    let uid_a = &state["devices"][0]["io_uid"];
    let uid_b = &state["devices"][1]["io_uid"];
    edit(
        &mut c,
        json!({"op":"profile.rate","id":1,"sample_rate":RATE}),
    )
    .unwrap();
    let from_a = add(
        &mut c,
        json!({"op":"source.add","source_kind":"device","uid":uid_a}),
    );
    let from_b = add(
        &mut c,
        json!({"op":"source.add","source_kind":"device","uid":uid_b}),
    );
    let to_a = add(&mut c, json!({"op":"monitor.add","uid":uid_a}));
    let to_b = add(&mut c, json!({"op":"monitor.add","uid":uid_b}));
    wire(&mut c, &from_a, 0, &to_b, 0);
    wire(&mut c, &from_b, 1, &to_a, 1);
    drop(c);

    let mut c = Controller::open(&file, true).unwrap();
    ready(&mut c, &["disabled", "disabled"]);
    let before_a = inventory();
    edit(
        &mut c,
        json!({"op":"device.update","id":id_a,"patch":{"enabled":true}}),
    )
    .unwrap();
    ready(&mut c, &["ready", "disabled"]);
    let a = new_pair(A, &before_a);
    let before_b = inventory();
    edit(
        &mut c,
        json!({"op":"device.update","id":id_b,"patch":{"enabled":true}}),
    )
    .unwrap();
    ready(&mut c, &["ready", "ready"]);
    let b = new_pair(B, &before_b);
    let io = c.request(json!({"op":"io.list"})).unwrap();
    for (key, endpoint) in [
        ("inputs", &a.capture),
        ("inputs", &b.capture),
        ("outputs", &a.render),
        ("outputs", &b.render),
    ] {
        assert!(
            !io[key]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == endpoint.to_string()),
            "{endpoint} appears as both a cuttlefish device and a hardware device"
        );
    }
    edit(&mut c, json!({"op":"profile.start","id":1})).unwrap();
    let initial_audio = crossed_audio(&mut c, &a, &b);
    if initial_audio && std::env::var("CUTTLEFISH_WINDOWS_BACKEND").as_deref() == Ok("uac2") {
        measure_callback_delay(&a.render, &b.capture);
    }
    let state = edit(
        &mut c,
        json!({"op":"device.update","id":id_a,"patch":{"name":RENAMED}}),
    )
    .unwrap();
    ready(&mut c, &["ready", "ready"]);
    assert_present(&a);
    assert_present(&b);
    assert_device_name(&c, id_a, RENAMED);
    assert_device_name(&c, id_b, B);
    let profile = first_profile(&state).clone();
    assert_eq!(profile["wires"].as_array().unwrap().len(), 2);
    // Reopen before polling for disappearance. The publisher must wait out
    // the previous WASAPI endpoints itself.
    drop(c);
    let mut c = Controller::open(&file, true).unwrap();
    ready(&mut c, &["ready", "ready"]);
    assert_eq!(first_profile(&c.status()), &profile);
    assert_present(&a);
    assert_present(&b);
    assert_device_name(&c, id_a, RENAMED);
    assert_device_name(&c, id_b, B);
    let reopened_audio = crossed_audio(&mut c, &a, &b);
    let mut survivor_wire = wire(&mut c, &from_b, 1, &to_b, 1);
    let retiring_writer = render(&a.render, 0);
    let (retiring_reader, _retiring_samples) = capture(&a.capture);
    let writer = render(&b.render, 1);
    let (reader, samples) = capture(&b.capture);
    for stream in [&retiring_writer, &retiring_reader, &writer, &reader] {
        stream.play().unwrap();
    }
    await_state("A and B are both audible on B before withdrawing A", || {
        samples
            .try_iter()
            .any(|block| match block {
                Ok(block) => (0..2).all(|channel| {
                    block
                        .chunks_exact(2)
                        .any(|frame| frame[channel].abs() > 0.025)
                }),
                Err(error) if error.kind() == cpal::ErrorKind::Xrun => false,
                Err(error) => panic!("capture B before withdrawal: {error}"),
            })
            .then_some(())
    });
    edit(
        &mut c,
        json!({"op":"device.update","id":id_a,"patch":{"enabled":false}}),
    )
    .unwrap();
    ready(&mut c, &["disabled", "ready"]);
    absent(&a);
    assert_present(&b);
    for block in samples.try_iter() {
        if let Err(error) = block {
            assert_eq!(
                error.kind(),
                cpal::ErrorKind::Xrun,
                "surviving stream: {error}"
            );
        }
    }
    let survivor_audio = check_signal("B still open with A disabled", 1, samples);
    drop((retiring_writer, retiring_reader, writer, reader));
    survivor_wire["op"] = "wire.disconnect".into();
    survivor_wire["id"] = 1.into();
    edit(&mut c, survivor_wire).unwrap();
    edit(
        &mut c,
        json!({"op":"device.update","id":id_a,"patch":{"enabled":true}}),
    )
    .unwrap();
    ready(&mut c, &["ready", "ready"]);
    assert_present(&a);
    assert_device_name(&c, id_a, RENAMED);
    let reenabled_audio = crossed_audio(&mut c, &a, &b);

    let removed = edit(&mut c, json!({"op":"device.delete","id":id_b})).unwrap();
    assert_eq!(first_profile(&removed)["wires"], profile["wires"]);
    assert_eq!(first_profile(&removed)["enabled"], true);
    ready(&mut c, &["ready"]);
    absent(&b);
    assert_present(&a);
    assert_device_name(&c, id_a, RENAMED);
    drop(c);
    absent(&a);
    assert!(
        initial_audio && reopened_audio && survivor_audio && reenabled_audio,
        "WASAPI capture failed: initial={initial_audio}, reopened={reopened_audio}, survivor={survivor_audio}, reenabled={reenabled_audio}"
    );
}
