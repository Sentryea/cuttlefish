//! Opt-in test against an already installed, idle VB-CABLE. No speaker or input-device fallback.

use super::*;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Instant,
};

const TONE_CHANNEL: &str = "CUTTLEFISH_TEST_CABLE_CHANNEL";

#[test]
#[ignore = "child of windows_cable_process_isolation"]
fn render_cable_test_tone() {
    let Ok(ch) = std::env::var(TONE_CHANNEL) else {
        return;
    };
    let ch = ch.parse::<usize>().unwrap();
    assert!(ch < 2);
    let pair = cable_pair()
        .unwrap()
        .expect("requires both active VB-CABLE endpoints");
    let output = cpal::default_host()
        .device_by_id(&pair.render_uid.parse().unwrap())
        .unwrap();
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
            |e| eprintln!("VB-CABLE render: {e}"),
            Some(Duration::from_secs(5)),
        )
        .unwrap();
    stream.play().unwrap();
    // Closing stdin is a graceful shutdown, including if the controlling test exits early.
    let _ = std::io::stdin().read(&mut [0u8]);
}

struct Tone(Child);

impl Tone {
    fn start(channel: usize) -> Self {
        Self(
            Command::new(std::env::current_exe().unwrap())
                .args(["render_cable_test_tone", "--ignored", "--nocapture"])
                .env(TONE_CHANNEL, channel.to_string())
                .stdin(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }
    fn id(&mut self) -> String {
        let prefix = format!("wasapi-process:{}:", self.0.id());
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(app) = applications()
                .into_iter()
                .find(|a| a.id.starts_with(&prefix))
            {
                return app.id;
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
#[ignore = "requires Windows build 20348+ and an idle, already installed VB-CABLE"]
fn windows_cable_process_isolation() {
    let pair = cable_pair()
        .unwrap()
        .expect("requires both active VB-CABLE endpoints");
    let (mut left, mut right) = (Tone::start(0), Tone::start(1));
    let (left_id, right_id) = (left.id(), right.id());
    let (pid, _) = left_id.rsplit_once(':').unwrap();
    let stale = Stream::application(&format!("{pid}:1"), |_, _| {});
    assert!(stale.err().is_some_and(|e| e.contains("原进程已退出")));
    for (ch, id) in [&left_id, &right_id].into_iter().enumerate() {
        let (cb, rx) = observe();
        let (stream, rate) = Stream::application(id, cb).unwrap();
        let peak = peaks(rx, rate);
        assert!(
            peak[ch] > 0.03 && peak[1 - ch] < 0.001,
            "PID input {id}: {peak:?}"
        );
        assert_eq!(stream.error(), None);
        println!("process {id}, {rate} Hz, L/R {peak:?}");
    }
    if cpal::default_host()
        .default_output_device()
        .and_then(|d| d.id().ok())
        .is_some_and(|id| id.to_string() == pair.render_uid)
    {
        let (cb, rx) = observe();
        let (stream, rate) = Stream::system(cb).unwrap();
        let peak = peaks(rx, rate);
        assert!(
            peak.iter().all(|v| *v > 0.03),
            "default cable mix: {peak:?}"
        );
        assert_eq!(stream.error(), None);
        println!("system, {rate} Hz, L/R {peak:?}");
    } else {
        println!("system check skipped: the existing default render device is not VB-CABLE");
    }
    let (closing, _) = Stream::application(&left_id, |_, _| {}).unwrap();
    drop(left);
    let until = Instant::now() + Duration::from_secs(5);
    while closing.error().is_none() {
        assert!(
            Instant::now() < until,
            "capture did not notice the process exit"
        );
        thread::sleep(Duration::from_millis(20));
    }
}
