use super::*;
use crate::profile::Endpoint::*;

const RATE: u32 = 48_000;
const PERIOD: u64 = 12_000;

#[derive(Default)]
struct Markers {
    frames: u64,
    last_signal: [u64; 2],
    onset: [Vec<u64>; 2],
}

impl Markers {
    fn record(&mut self, data: &[f32]) {
        for frame in data.chunks_exact(2) {
            for (ch, sample) in frame.iter().enumerate() {
                if sample.abs() > 0.06 {
                    if self.frames - self.last_signal[ch] > PERIOD / 2 {
                        self.onset[ch].push(self.frames);
                    }
                    self.last_signal[ch] = self.frames;
                }
            }
            self.frames += 1;
        }
    }
}

/// Send short pulses on the left channel and route them to the right channel.
/// The same capture callback timestamps both channels on the device's sample
/// clock, so the common HAL path cancels in the difference.
#[test]
#[ignore = "requires an idle, non-default BlackHole 2ch at 48 kHz with 512-frame buffers"]
fn monitor_latency_on_blackhole() {
    let uid = "BlackHole2ch_UID";
    let device = cpal::default_host().devices().unwrap()
        .find(|dev| dev.id().is_ok_and(|id| id.id() == uid))
        .expect("install BlackHole 2ch before running this test");
    for default in [cpal::default_host().default_input_device(), cpal::default_host().default_output_device()] {
        assert!(!default.and_then(|dev| dev.id().ok()).is_some_and(|id| id.id() == uid),
            "use an idle BlackHole device that is not a system default");
    }
    let input: StreamConfig = device.default_input_config().unwrap().into();
    let output: StreamConfig = device.default_output_config().unwrap().into();
    assert_eq!((input.channels, input.sample_rate), (2, RATE));
    assert_eq!((output.channels, output.sample_rate), (2, RATE));

    let markers = Arc::new(Mutex::new(Markers::default()));
    let record = Arc::clone(&markers);
    let input = device.build_input_stream(input, move |data: &[f32], _| {
        record.lock().unwrap().record(data);
    }, |error| eprintln!("test input: {error}"), None).unwrap();
    let mut n = 0;
    let output = device.build_output_stream(output, move |data: &mut [f32], _| {
        for frame in data.chunks_exact_mut(2) {
            let phase = n % PERIOD;
            frame[0] = if n >= u64::from(RATE) && phase < 48 {
                let angle = std::f32::consts::TAU * phase as f32 / 16.0;
                0.25 * angle.sin()
            } else {
                0.0
            };
            frame[1] = 0.0;
            n += 1;
        }
    }, |error| eprintln!("test output: {error}"), None).unwrap();

    let engine = Engine::new();
    let target = || Some(Target::Device(device.id().unwrap().to_string()));
    engine.configure(Plan {
        sources: vec![target()],
        outputs: vec![target()],
        graph: Graph {
            wires: vec![
                Wire { from: Source { device: 0, channel: 0 }, to: OutputIn { channel: 0 } },
                Wire { from: Output { channel: 0 }, to: Monitor { device: 0, channel: 1 } },
            ],
            source_gain: vec![1.0],
            monitor_gain: vec![0.8],
            master: 1.0,
            out_channels: 1,
            ..Default::default()
        },
    });
    input.play().unwrap();
    output.play().unwrap();
    assert_eq!(input.buffer_size().unwrap(), 512);
    assert_eq!(output.buffer_size().unwrap(), 512);
    thread::sleep(Duration::from_millis(5_125));
    let stats = engine.snapshot();
    engine.shutdown();
    drop(output);
    drop(input);

    assert_eq!(stats.sources[0].state, StreamState::Running);
    assert_eq!(stats.monitors[0].state, StreamState::Running);
    let markers = markers.lock().unwrap();
    let [dry, wet] = &markers.onset;
    let mut delay = Vec::new();
    // Ignore any pulse still traveling when the measurement stopped.
    for at in dry.iter().filter(|at| *at + PERIOD / 2 < markers.frames) {
        let next = wet.iter().find(|pos| **pos > *at && **pos < *at + PERIOD / 2)
            .unwrap_or_else(|| panic!("the pulse at frame {at} never reached the monitor"));
        delay.push((next - at) as f64 * 1000.0 / f64::from(RATE));
    }
    assert!(delay.len() >= 15, "only {} complete pulses", delay.len());
    delay.sort_by(f64::total_cmp);
    let median = delay[delay.len() / 2];
    println!("{} pulses, min/median/max {:.1}/{:.1}/{:.1} ms; capture/playback dropouts {}/{}",
        delay.len(), delay[0], median, delay.last().unwrap(),
        stats.sources[0].dropouts, stats.monitors[0].dropouts);
    assert!(median < 65.0 && delay.last().is_some_and(|max| *max < 75.0), "monitor delay: {delay:?}");
    assert_eq!(stats.sources[0].dropouts, 0);
    assert_eq!(stats.monitors[0].dropouts, 0);
}
