use super::*;
use crate::profile::Endpoint::*;

fn input_slot(rate: f64, channels: usize) -> Slot {
    Slot {
        target: Some(Target::Device("fixture".into())),
        ticket: 1,
        rt: Some(Handle {
            channels,
            sample_rate: rate as u32,
            network_buffer: None,
            buf: Arc::new(Mutex::new(Elastic::new(
                channels,
                rate / f64::from(ENGINE_RATE),
                rate,
            ))),
            live: Arc::new(AtomicBool::new(true)),
        }),
        ..Slot::default()
    }
}

#[test]
fn aligned_full_band_reads_are_exact_but_downsampling_still_filters() {
    assert!(Arc::ptr_eq(&Kernel::for_step(1.0), &Kernel::for_step(0.5)));
    for step in [1.0, 2.0] {
        let mut buffer = Elastic::new(2, step, 48_000.0);
        for index in 0..2048 {
            let sample = if index % 2 == 0 { 0.75 } else { -0.75 };
            buffer.push(&[sample, -sample]);
        }
        buffer.starved = false;
        buffer.fade = 1.0;
        buffer.pos = 1024.0;
        let mut out = [0.0; 4];
        buffer.read(&mut out, 2, 2);
        if step == 1.0 {
            assert_eq!(out, [0.75, -0.75, -0.75, 0.75]);
        } else {
            assert!(out.iter().all(|sample| sample.abs() < 0.001));
        }
    }
}

#[test]
fn latency_budget_uses_the_live_ring_target_and_counts_sinc_lookahead_once() {
    let mut input = Elastic::new(2,48_000.0 / f64::from(ENGINE_RATE),48_000.0);
    assert!(input.latency().is_none(),"an unobserved callback has no invented size");
    input.observe_callback(512,Side::Source);
    let independent = input.latency().unwrap();
    assert!((independent.callback_ms - 512.0 / 48.0).abs() < 1e-9);
    assert!((independent.ring_ms - 1025.0 / 48.0).abs() < 1e-9);
    input.wake_mixer = Some(thread::current());
    let clocked = input.latency().unwrap();
    assert!((clocked.ring_ms - 129.0 / 48.0).abs() < 1e-9);
    assert_eq!(clocked.ring_ms,clocked.lookahead_ms);
    assert_eq!(clocked.callback_ms,independent.callback_ms);

    let mut output = Elastic::new(2,1.0,48_000.0);
    output.observe_callback(512,Side::Monitor);
    output.peer = PeerBlock::Writes(512.0);
    let budget = output.latency().unwrap();
    assert!((budget.ring_ms - 1281.0 / 48.0).abs() < 1e-9);
    assert!((budget.lookahead_ms - 129.0 / 48.0).abs() < 1e-9);
}

#[cfg(windows)]
#[test]
fn a_virtual_only_windows_plan_paces_from_one_live_bridge_not_the_wall_timer() {
    let rate = 48_000.0;
    let mut sources = [input_slot(rate, 2), input_slot(rate, 2)];
    for (index, source) in sources.iter_mut().enumerate() {
        source.ticket = index as u64 + 1;
        source.target = Some(Target::Virtual { id: source.ticket, channels: 2, format: Format::default() });
        let mut buffer = source.rt.as_ref().unwrap().buf.lock().unwrap();
        buffer.observe_callback(512, Side::Source);
        for _ in 0..512 { buffer.push(&[0.25, -0.25]); }
    }
    let mut clock = MixClock::default();
    let now = Instant::now();
    let late = sources[0].rt.take();
    assert_eq!(clock.schedule(&sources, now, 50).1.map(|pace| pace.source), Some(1));
    sources[0].rt = late;
    assert_eq!(clock.schedule(&sources, now, 50).1.map(|pace| pace.source), Some(1));
    sources[1] = Slot::default();
    assert_eq!(clock.schedule(&sources, now, 50).1.map(|pace| pace.source), Some(0));
    sources[1] = input_slot(rate, 2);
    assert!(MixClock::default().schedule(&sources, now, 50).1.is_none());
}

#[cfg(windows)]
#[test]
fn a_capture_paced_windows_duplex_bridge_preserves_pitch_without_locking_other_devices() {
    const RATE: u32 = 48_000;
    let target = |id| Target::Virtual { id, channels: 2, format: Format::default() };
    let mut capture = input_slot(f64::from(RATE), 2);
    capture.target = Some(target(7));
    let pace = CapturePace { source: 0, block: 512.0, rate: RATE };
    let mut mixer = Mixer { flow: flow::Flow::at_rate(RATE), ..Default::default() };
    for id in [7, 8] {
        let mut monitor = input_slot(f64::from(RATE), 2);
        monitor.target = Some(target(id));
        let buffer = &monitor.rt.as_ref().unwrap().buf;
        let mut samples = [0.0; 1024];
        {
            let mut output = buffer.lock().unwrap();
            *output = Elastic::new(2, 1.0, f64::from(RATE));
            for _ in 0..2048 { output.push(&[0.25, -0.25]); }
            output.playback(&mut samples, 512, 2);
            for _ in 0..2048 { output.push(&[0.25, -0.25]); }
            output.steer(DRIFT_SMOOTH);
            assert_ne!(output.drift, 0.0);
        }
        for clock in [Some(pace), None] {
            mix(std::slice::from_ref(&capture), std::slice::from_ref(&monitor),
                &Graph::default(), &mut mixer, 0, 0.0, clock);
            let mut output = buffer.lock().unwrap();
            let start = output.pos;
            output.playback(&mut samples, 512, 2);
            assert_eq!(output.pos - start == 512.0, id == 7 && clock.is_some(),
                "device {id}, capture paced={}, drift={}", clock.is_some(), output.drift);
        }
    }
}

#[test]
fn capture_clock_preserves_sample_time_and_channels_across_callbacks_and_empty_ticks() {
    let rate = 48_000.0;
    let step = rate / f64::from(ENGINE_RATE);
    // A disabled source before the real one must not change the clock choice.
    let mut sources = vec![Slot::default(), input_slot(rate, 4)];
    let monitor = input_slot(f64::from(ENGINE_RATE), 4);
    let graph = Graph {
        wires: vec![
            Wire {
                from: Source {
                    device: 1,
                    channel: 0,
                },
                to: OutputIn { channel: 2 },
            },
            Wire {
                from: Source {
                    device: 1,
                    channel: 3,
                },
                to: OutputIn { channel: 0 },
            },
            Wire {
                from: Output { channel: 0 },
                to: Monitor {
                    device: 0,
                    channel: 3,
                },
            },
        ],
        source_gain: vec![0.0, 0.5],
        monitor_gain: vec![1.0],
        master: 1.0,
        out_channels: 4,
        ..Graph::default()
    };
    let sample = |i: f64, hz: f64| (i * hz * std::f64::consts::TAU / rate).sin() as f32;
    let (mut clock, mut mixer) = (MixClock::default(), Mixer::default());
    let mut now = Instant::now();
    let (mut sent, mut rendered) = (0, 0);
    for size in [128, 512, 256, 1024, 128].into_iter().cycle().take(70) {
        let stream = sources[1].rt.as_ref().unwrap();
        let mut input = stream.buf.lock().unwrap();
        input.observe_callback(size, Side::Source);
        for i in sent..sent + size {
            input.push(&[
                sample(i as f64, 997.0),
                0.75,
                -0.5,
                sample(i as f64, 19_000.0),
            ]);
        }
        drop(input);
        sent += size;
        now += Duration::from_secs_f64(size as f64 / rate);
        let (n, pace) = clock.schedule(&sources, now, 220);
        assert_eq!(pace.unwrap().source, 1);
        mix(
            &sources,
            std::slice::from_ref(&monitor),
            &graph,
            &mut mixer,
            n,
            0.005,
            pace,
        );
        for (offset, frame) in mixer.flow.bus().chunks_exact(4).enumerate() {
            let output = rendered + offset;
            if output > 100 {
                let at = BEHIND as f64 + output as f64 * step;
                assert!(
                    (frame[0] - 0.5 * sample(at, 19_000.0)).abs() < 0.005,
                    "frame {output}"
                );
                assert!((frame[2] - 0.5 * sample(at, 997.0)).abs() < 0.001);
                assert_eq!((frame[1], frame[3]), (0.0, 0.0));
            }
        }
        rendered += n;
        // Back-to-back control messages are legitimate zero-frame ticks,
        // even when both the bus and a live sink are wired above channel 0.
        let (empty, pace) = clock.schedule(&sources, now, 0);
        assert_eq!(empty, 0);
        mix(
            &sources,
            std::slice::from_ref(&monitor),
            &graph,
            &mut mixer,
            empty,
            0.0,
            pace,
        );
        assert!(mixer.flow.bus().is_empty());
    }
    let expected = (sent - (TAPS - 1)) as f64 / step;
    assert!((rendered as f64 - expected).abs() <= 1.0);
    assert_eq!(mixer.source_drop[1], 0);

    // Adding an input must not interrupt an established capture clock;
    // an initial multi-source plan retains the independent timer instead.
    sources[0].target = Some(Target::Application("other".into()));
    let (empty, pace) = clock.schedule(&sources, now, 220);
    assert_eq!((empty, pace.unwrap().source), (0, 1));
    let (timed, pace) = MixClock::default().schedule(&sources, now, 220);
    assert_eq!(timed, 220);
    assert!(pace.is_none());
}

#[test]
fn capture_pause_fades_once_and_resumes_on_the_next_delivery() {
    let rate = f64::from(ENGINE_RATE);
    let sources = [input_slot(rate, 1)];
    let buffer = &sources[0].rt.as_ref().unwrap().buf;
    let (mut mixer, mut clock) = (Mixer::default(), MixClock::default());
    let graph = Graph {
        out_channels: 1,
        ..Default::default()
    };
    let mut now = Instant::now();
    let mut render = |now| {
        let (n, pace) = clock.schedule(&sources, now, 220);
        mix(&sources, &[], &graph, &mut mixer, n, 0.005, pace);
        mixer.inputs.clone()
    };
    let supply = |v| {
        let mut buf = buffer.lock().unwrap();
        buf.observe_callback(512, Side::Source);
        for _ in 0..512 {
            buf.push(&[v]);
        }
    };
    supply(0.5);
    assert!((render(now).last().unwrap() - 0.5).abs() < 0.001);
    now += Duration::from_millis(5);
    assert!(render(now).is_empty());
    now += Duration::from_millis(22);
    let fade = render(now);
    assert!((fade[0] - 0.5).abs() < 0.001 && fade[100..].iter().all(|x| *x == 0.0));
    now += Duration::from_millis(5);
    assert!(render(now).iter().all(|x| *x == 0.0));
    supply(-0.25);
    now += Duration::from_millis(5);
    let recovered = render(now);
    assert_eq!(recovered[0], 0.0);
    assert!((recovered.last().unwrap() + 0.25).abs() < 0.001);
    assert_eq!(buffer.lock().unwrap().dropouts, 1);
}

#[test]
fn an_overrun_fades_to_the_live_tail_instead_of_replaying_the_old_ring() {
    let mut buf = Elastic::new(2, 1.0, f64::from(ENGINE_RATE));
    buf.observe_callback(512, Side::Source);
    for _ in 0..2048 {
        buf.push(&[0.25, -0.5]);
    }
    let mut out = vec![0.0; 512 * 2];
    buf.read(&mut out, 512, 2);
    for _ in 0..CAP {
        buf.push(&[0.25, -0.5]);
    }
    for _ in 0..CAP {
        buf.push(&[-0.5, 0.25]);
    }
    buf.read(&mut out, 512, 2);
    assert!((out[0] - 0.25).abs() < 0.001 && (out[1] + 0.5).abs() < 0.001);
    assert!(out.chunks_exact(2).any(|f| f[0] == 0.0 && f[1] == 0.0));
    assert!(out
        .chunks_exact(2)
        .skip(200)
        .all(|f| (f[0] + 0.5).abs() < 0.001 && (f[1] - 0.25).abs() < 0.001));
    assert_eq!(buf.dropouts, 1);
}

#[test]
fn independent_clocks_tolerate_phase_sweep_and_callback_jitter_on_both_sides() {
    const BURST: usize = 1024;
    const CALLBACK: usize = 256;
    for (side, skew) in [
        (Side::Source, -0.001),
        (Side::Source, 0.001),
        (Side::Monitor, -0.001),
        (Side::Monitor, 0.001),
    ] {
        let (rate, reader) = match side {
            Side::Source => (48_000.0, f64::from(ENGINE_RATE)),
            Side::Monitor => (f64::from(ENGINE_RATE), 48_000.0),
        };
        let mut buf = Elastic::new(1, rate / reader, rate);
        buf.peer = match side {
            Side::Source => PeerBlock::Reads(CALLBACK as f64 * buf.step),
            Side::Monitor => PeerBlock::Writes(BURST as f64),
        };
        let mut out = [0.0; CALLBACK];
        let (mut sent, mut played) = (0, 0);
        // In 40 seconds free-running clocks separate by 40 ms, more than a
        // prefill. Every fifth batch arrives 2 ms late as their phases sweep.
        while played < reader as usize * 40 {
            let capture_at = sent as f64 / (rate * (1.0 + skew))
                + if (sent / BURST) % 5 == 0 { 0.002 } else { 0.0 };
            if capture_at < played as f64 / reader + 0.001 {
                if side == Side::Source {
                    buf.observe_callback(BURST, side);
                }
                for _ in 0..BURST {
                    buf.push(&[0.25]);
                }
                sent += BURST;
            } else {
                match side {
                    Side::Source => {
                        buf.steer(CALLBACK as f32 / ENGINE_RATE);
                        buf.read(&mut out, CALLBACK, 1);
                    }
                    Side::Monitor => buf.playback(&mut out, CALLBACK, 1),
                }
                if played > reader as usize / 2 {
                    assert!(
                        out.iter().all(|x| (*x - 0.25).abs() < 0.001),
                        "skew {skew} at {played}"
                    );
                }
                played += CALLBACK;
            }
        }
        assert_eq!(buf.dropouts, 0, "skew {skew}");
    }
}

#[test]
fn physical_output_demand_tracks_variable_blocks_at_another_rate_and_recovers() {
    let rate = 48_000.0;
    let out = Slot {
        target: Some(Target::Device("speaker".into())),
        ticket: 43,
        rt: Some(Handle {
            channels: 1, sample_rate: 44_100, network_buffer: None,
            buf: Arc::new(Mutex::new(Elastic::new(1, rate / 44_100.0, rate))),
            live: Arc::new(AtomicBool::new(true)),
        }),
        ..Slot::default()
    };
    let outputs = [out];
    let buf = &outputs[0].rt.as_ref().unwrap().buf;
    let mut clock = OutputClock::default();
    let start = Instant::now();
    let mut now = start;
    let mut written = 0usize;
    let mut consumed = 0usize;
    let mut audible = 0usize;
    assert_eq!(clock.schedule(Some(0), &outputs, now).1, Some(0), "wait for real callbacks");
    for tick in 0..4500 {
        let count = [128, 512, 192, 448][tick % 4];
        now += Duration::from_secs_f64(count as f64 / 44_100.0);
        let mut block = vec![0.; count];
        buf.lock().unwrap().playback(&mut block, count, 1);
        if tick > 4 { audible += block.iter().filter(|&&sample| sample > 0.15).count(); }
        let (demand, suspended) = clock.schedule(Some(0), &outputs, now);
        let (frames, pace) = demand.unwrap();
        assert_eq!(pace.index, 0);
        assert_eq!(suspended, None);
        let mut buffer = buf.lock().unwrap();
        for _ in 0..frames { buffer.push(&[0.25]); }
        assert!(buffer.written as f64 - buffer.pos <= buffer.output_lead() + 1.0);
        drop(buffer);
        assert_eq!(clock.schedule(Some(0), &outputs, now).0.unwrap().0, 0);
        consumed += count;
        written += frames;
    }
    assert!(audible > consumed - 4096);
    assert_eq!(buf.lock().unwrap().dropouts, 0);
    assert!((written as f64 - consumed as f64 * rate / 44_100.0).abs() < 4096.0);

    let (demand, suspended) = clock.schedule(Some(0), &outputs, now + Duration::from_millis(150));
    assert!(demand.is_none(), "other routes must fall back instead of blocking");
    assert_eq!(suspended, Some(0));
    let mut block = [0.; 192];
    buf.lock().unwrap().playback(&mut block, 192, 1);
    assert!(block.iter().all(|&sample| sample == 0.0), "no stale audio after the stall");
    assert!(clock.schedule(Some(0), &outputs, now + Duration::from_millis(151)).0.is_some());
    assert!(clock.schedule(None, &outputs, now + Duration::from_millis(152)).0.is_none());
    assert!(buf.lock().unwrap().output_wake.is_none());
}

#[test]
fn stalled_primary_keeps_an_independent_mix_audible_and_rejoins_without_replay() {
    const RATE: u32 = 48_000;
    const N: usize = 240; // 5 ms: the mixer's watchdog tick
    let slot = |ticket| {
        let mut slot = input_slot(RATE as f64, 1);
        slot.ticket = ticket;
        *slot.rt.as_ref().unwrap().buf.lock().unwrap() = Elastic::new(1, 1.0, RATE as f64);
        slot
    };
    // Two live inputs force the timer fallback, not a capture-paced graph.
    let sources = [slot(1), slot(2)];
    let outputs = [slot(3), slot(4)];
    let graph = Graph {
        wires: (0..2).map(|device| Wire {
            from: Source { device: 0, channel: 0 },
            to: Monitor { device, channel: 0 },
        }).collect(),
        source_gain: vec![1.0; 2],
        monitor_gain: vec![1.0; 2],
        master: 1.0,
        out_channels: 2,
        ..Graph::default()
    };
    let mut mixer = Mixer { flow: flow::Flow::at_rate(RATE), ..Default::default() };
    let (mut output, mut fallback) = (OutputClock::default(), MixClock::default());
    let start = Instant::now();
    let primary = &outputs[0].rt.as_ref().unwrap().buf;
    let peer = &outputs[1].rt.as_ref().unwrap().buf;
    for tick in 0..300 {
        let now = start + TICK * tick;
        let mut input = sources[0].rt.as_ref().unwrap().buf.lock().unwrap();
        input.observe_callback(N, Side::Source);
        for _ in 0..N { input.push(&[if tick < 100 { -0.25 } else { 0.5 }]); }
        drop(input);
        // Include a second, shorter gap that ends before the loss timeout.
        if tick % 2 == 0 && !(100..130).contains(&tick) && !(200..206).contains(&tick) {
            let mut samples = [0.0; 2 * N];
            primary.lock().unwrap().playback(&mut samples, 2 * N, 1);
            if tick == 130 { assert!(samples.iter().all(|&v| v == 0.0)); }
            if tick >= 130 { assert!(samples.iter().all(|&v| v >= -0.01)); }
            if tick >= 150 { assert!(samples.iter().all(|&v| (v - 0.5).abs() < 0.01)); }
        }
        let mut samples = [0.0; N];
        peer.lock().unwrap().playback(&mut samples, N, 1);
        if tick >= 80 {
            // A sign change passes through zero in the resampling kernel.
            assert!(samples.iter().filter(|&&v| v.abs() > 0.21).count() > N - 8,
                "peer went quiet at tick {tick}");
        }
        let (demand, suspended) = output.schedule(Some(0), &outputs, now);
        if tick == 100 { assert_eq!(demand.unwrap().0, 2 * N, "cover the missed callback"); }
        if tick == 101 { assert_eq!(demand.unwrap().0, N, "coast before loss timeout"); }
        if tick == 110 { assert!(demand.is_none() && suspended == Some(0)); }
        if tick == 130 { assert!(demand.unwrap().0 <= 2 * N, "no graph-wide prefill burst"); }
        mixer.output_pace = demand.map(|(_, pace)| pace);
        mixer.suspended_output = suspended;
        let (frames, pace) = demand.map(|(frames, _)| (frames, None))
            .unwrap_or_else(|| fallback.schedule(&sources, now, N));
        mix(&sources, &outputs, &graph, &mut mixer, frames, 0.005, pace);
    }
    assert_eq!(peer.lock().unwrap().dropouts, 0);
    assert!(output.driving);
}
