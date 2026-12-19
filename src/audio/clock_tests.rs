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
fn timing_tail_needs_a_full_window_and_expires_old_spikes() {
    let times = port::WorkTimes::default();
    times.record(900);
    times.record(240);
    for _ in 0..1021 { times.record(40); }
    assert_eq!(times.p999(), None);
    times.record(41);
    assert_eq!(times.p999(), Some(240));
    times.record(41);
    assert_eq!(times.p999(), Some(41));
}

#[test]
fn overflowed_capture_queue_rejoins_at_new_samples_not_the_old_recording() {
    let mut buffer = Elastic::new(1, 1.0, 48_000.);
    let mut tap = Tap::new(&mut buffer, &Arc::new(AtomicBool::new(true)));
    let capacity = buffer.capacity();
    tap.capture_samples(&vec![0.5; capacity + 1]);
    tap.report(Instant::now(), 240);
    buffer.service(Side::Source);
    assert_eq!(buffer.discarded, capacity as u64);
    assert_eq!(buffer.dropouts, 1);
    tap.capture_samples(&[-0.5; 2048]);
    tap.report(Instant::now(), 240);
    buffer.service(Side::Source);
    let mut audio = [0.; 256];
    buffer.read(&mut audio, 256, 1);
    assert!(audio.iter().all(|sample| *sample <= 0.));
    assert!(audio[255] < -0.49);
}

#[test]
fn independent_output_pauses_cannot_replay_the_frozen_queue_or_ratchet_delay() {
    let mut buffer = Elastic::new(2, 1.0, 48_000.);
    let live = Arc::new(AtomicBool::new(true));
    let mut tap = Tap::new(&mut buffer, &live);
    let mut block = [0.; 480];
    for tick in 0..200 {
        if !(30..130).contains(&tick) {
            tap.playback_samples(&mut block, true);
            tap.report(Instant::now(), 240);
            if tick == 25 { assert!(block[0] > 0.35); }
            if tick >= 130 {
                assert!(block.iter().all(|sample| *sample <= 0.001), "old PCM replay at {tick}");
            }
            if tick >= 145 { assert!(block[0] < -0.35, "route still silent at {tick}"); }
        }
        buffer.service(Side::Monitor);
        for _ in 0..240 { buffer.push(&[if tick < 130 { 0.4 } else { -0.4 }; 2]); }
        buffer.deliver();
    }
    assert_eq!(buffer.dropouts, 1);
    assert!(buffer.total_depth() < 1500.);
}

#[test]
fn port_queues_hold_a_minute_of_cross_rate_playback_and_camera_delivery() {
    for (input_block, output_block, width, rate, ppm) in [
        (1024, 512, 8, 44_100., 1000.), (480, 1024, 2, 48_000., -1000.),
        (1024, 128, 8, 44_100., -500.), (1024, 512, 32, 44_100., 500.),
    ] {
        let source = input_slot(48_000., 1);
        let mut monitor = input_slot(rate, width);
        monitor.target = Some(Target::Device("separate-output".into()));
        let input = source.rt.as_ref().unwrap();
        let output = monitor.rt.as_ref().unwrap();
        *output.buf.lock().unwrap() = Elastic::new(width, 44_100. / rate, 44_100.);
        let mut capture = Tap::new(&mut input.buf.lock().unwrap(), &input.live);
        let mut render = Tap::new(&mut output.buf.lock().unwrap(), &output.live);
        let graph = Graph {
            wires: (0..2).map(|channel| Wire {
                from: Source { device: 0, channel: 0 },
                to: Monitor { device: 0, channel },
            }).collect(),
            source_gain: vec![1.0], monitor_gain: vec![1.0],
            ..Default::default()
        };
        let mut mixer = Mixer::default();
        mixer.flow.prepare(&graph, 1);
        let mut clock = MixClock::default();
        let input_period = input_block as f64 / 48_000.;
        let output_period = output_block as f64 / (rate * (1. + ppm * 1e-6));
        let start = Instant::now();
        let mut next_input = 0.0_f64;
        let mut next_output = output_period * 0.37;
        let samples = vec![0.25; input_block];
        let mut block = vec![0.; output_block * width];
        while next_input.min(next_output) < 60. {
            if next_output < next_input {
                render.playback_samples(&mut block, true);
                render.report(start + Duration::from_secs_f64(next_output), output_block);
                if next_output > 0.5 {
                    assert!(block.chunks_exact(width).all(|frame| frame[0] > 0.24 && frame[0] == frame[1]
                        && frame[2..].iter().all(|value| *value == 0.0)), "gap at {next_output:.4}s, {ppm} ppm");
                }
                next_output += output_period;
                continue;
            }
            let now = start + Duration::from_secs_f64(next_input);
            capture.capture_samples(&samples);
            capture.report(now, input_block);
            input.buf.lock().unwrap().service(Side::Source);
            output.buf.lock().unwrap().service(Side::Monitor);
            let sources = std::slice::from_ref(&source);
            let monitors = std::slice::from_ref(&monitor);
            let (mut frames, pace) = clock.schedule_from(sources, now, 220, &[0]);
            while frames != 0 {
                let chunk = frames.min(RENDER_BLOCK);
                mix_route(sources, monitors, &graph, &mut mixer, chunk, chunk as f32 / ENGINE_RATE, pace, None);
                frames -= chunk;
            }
            next_input += input_period;
        }
        let mut diagnostics = Diagnostics::default();
        render.port.collect(&mut diagnostics);
        assert_eq!(diagnostics.underruns, 0);
        assert_eq!(output.buf.lock().unwrap().dropouts, 0);
    }
}

#[test]
fn an_unwired_output_cannot_take_over_the_connected_mix() {
    let mut graph = Graph {
        output_clock: Some(0),
        wires: vec![Wire { from: Source { device: 0, channel: 0 }, to: Monitor { device: 1, channel: 0 } }],
        ..Default::default()
    };
    assert_eq!(graph.connected_output_clock(), None);
    graph.output_clock = Some(1);
    assert_eq!(graph.connected_output_clock(), Some(1));
}

#[test]
fn reordering_endpoints_preserves_the_live_stream_and_rejects_a_late_open() {
    let mut slots = vec![input_slot(48_000., 1), input_slot(48_000., 1)];
    slots[0].ticket = 10;
    slots[1].ticket = 20;
    slots[0].target = Some(Target::Device("removed".into()));
    let before = slots[1].rt.as_ref().unwrap().live.clone();
    let mut infos = vec![StreamInfo::default(), StreamInfo::default()];
    infos[1].diagnostics.xruns = 9;
    infos[1].ticket = 20;
    let target = slots[1].target.clone();
    assign(&mut slots, &mut infos, vec![target], true);
    assert_eq!(slots[0].ticket, 20);
    assert!(Arc::ptr_eq(&before, &slots[0].rt.as_ref().unwrap().live));
    let shared = Mutex::new(Shared { sources: infos, ..Default::default() });
    let stale = input_slot(48_000., 1).rt.unwrap();
    let old_live = stale.live.clone();
    handle(Cmd::Opened { side: Side::Source, index: 0, ticket: 10, result: Ok(stale) },
        &mut Graph::default(), &mut slots, &mut vec![], &shared);
    assert!(!old_live.load(Ordering::Relaxed));
    assert!(before.load(Ordering::Relaxed));
    assert_eq!(shared.lock().unwrap().sources[0].diagnostics.xruns, 9);
}

#[cfg(all(windows, feature = "windows-asio"))]
#[test]
fn reordered_asio_microphone_stays_silent_and_a_timeout_invalidates_the_shared_driver() {
    let mut source = input_slot(44_100., 4);
    source.target = Some(Target::Device("asio:fixture".into()));
    let graph = Graph {
        wires: vec![Wire { from: Source { device: 0, channel: 2 }, to: Monitor { device: 0, channel: 0 } }],
        source_gain: vec![1.0],
        monitor_gain: vec![1.0],
        ..Default::default()
    };
    let names = |labels: [&str; 4]| Some(labels.into_iter().map(String::from).collect());
    let original = names(["Realtek L", "Realtek R", "Camera L", "Camera R"]);
    source.verify_input_layout(0, &graph, original.clone(), 4);
    source.verify_input_layout(0, &graph, names(["Camera L", "Camera R", "Realtek L", "Realtek R"]), 4);
    assert_eq!(source.blocked_lanes, [2]);
    let lease = Arc::new(AtomicBool::new(true));
    {
        let mut buffer = source.rt.as_ref().unwrap().buf.lock().unwrap();
        buffer.asio_lease = Some(Arc::downgrade(&lease));
        buffer.observe_callback(128, Side::Source);
        for _ in 0..2048 { buffer.push(&[0.1, 0.1, 0.75, 0.75]); }
    }
    let mut mixer = Mixer::default();
    let output = input_slot(44_100., 1);
    mix(std::slice::from_ref(&source), std::slice::from_ref(&output), &graph, &mut mixer, 256, 0.005, None);
    assert!(mixer.inputs.chunks_exact(4).all(|frame| frame[2] == 0.));
    assert!(mixer.inputs.chunks_exact(4).any(|frame| frame[3] > 0.7));
    assert!(mixer.playback.iter().all(|&sample| sample == 0.));
    source.verify_input_layout(0, &graph, original, 4);
    assert!(source.blocked_lanes.is_empty());
    source.failed(&mut StreamInfo::default());
    assert!(!lease.load(Ordering::Acquire));
}

#[test]
fn aligned_full_band_reads_are_exact_but_downsampling_still_filters() {
    assert!(Arc::ptr_eq(&Kernel::for_step(48_000.0 / 44_100.0), &Kernel::for_step(96_000.0 / 88_200.0)));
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
fn split_routes_share_neither_capture_demand_nor_the_playback_deadline() {
    let mut sources = [input_slot(48_000.0, 1), input_slot(48_000.0, 1)];
    let mut outputs = [input_slot(44_100.0, 8), input_slot(48_000.0, 2)];
    let mut graph = Graph {
        output_clock: Some(0),
        wires: vec![
            Wire { from: Source { device: 0, channel: 0 }, to: Monitor { device: 0, channel: 0 } },
            Wire { from: Source { device: 1, channel: 0 }, to: Monitor { device: 1, channel: 0 } },
            Wire { from: Source { device: 1, channel: 0 }, to: Monitor { device: 1, channel: 1 } },
        ],
        source_gain: vec![1.0; 2], monitor_gain: vec![1.0; 2],
        ..Default::default()
    };
    let mut mixer = Mixer::default();
    mixer.flow.prepare(&graph, outputs.len());
    let mut taps = Vec::new();
    for (index, slot) in sources.iter_mut().chain(outputs.iter_mut()).enumerate() {
        slot.ticket = index as u64 + 1;
        let stream = slot.rt.as_ref().unwrap();
        let mut buffer = stream.buf.lock().unwrap();
        if index >= 2 {
            *buffer = Elastic::new(stream.channels, 44_100.0 / f64::from(stream.sample_rate), 44_100.0);
        }
        taps.push(Tap::new(&mut buffer, &stream.live));
    }
    let mut routes = Route::compile(&graph, &sources, &outputs, &mixer.flow.stages(), &mut vec![]);
    assert_eq!(routes.len(), 2);
    let mut master = OutputClock::default();
    let mut stats = ClockReport::default();
    let start = Instant::now();
    for tick in 0..700 {
        let now = start + TICK * tick;
        for tap in &mut taps[..2] {
            tap.capture_samples(&[0.375; 240]);
            tap.report(Instant::now(), 240);
        }
        if tick % 2 == 0 && !(100..106).contains(&tick) && !(200..230).contains(&tick) && !(400..500).contains(&tick) {
            let mut primary = [0.0; 441 * 8];
            taps[2].playback_samples(&mut primary, true);
            taps[2].report(Instant::now(), 441);
            assert!(primary.chunks_exact(8).all(|frame| frame[1..].iter().all(|value| *value == 0.0)));
            if tick == 230 || tick == 500 { assert!(primary.iter().all(|value| *value == 0.0)); }
            if tick > 550 { assert!(primary[0] > 0.35); }
        }
        let mut mic = [0.0; 480];
        taps[3].playback_samples(&mut mic, false);
        taps[3].report(Instant::now(), 240);
        if tick > 20 {
            assert!(mic.chunks_exact(2).all(|frame| frame[0] > 0.36 && frame[0] == frame[1]), "tick {tick}");
        }
        for (slots, side) in [(&sources, Side::Source), (&outputs, Side::Monitor)] {
            for slot in slots { slot.rt.as_ref().unwrap().buf.lock().unwrap().service(side); }
        }
        let (demand, suspended) = master.schedule(Some(0), &outputs, now);
        for route in &mut routes {
            let demand = demand.filter(|_| route.monitors[0]);
            mixer.output_pace = demand.map(|(_, pace)| pace);
            mixer.suspended_output = suspended;
            let (requested, pace) = demand.map(|(frames, _)| (frames, None))
                .unwrap_or_else(|| route.clock.schedule_from(&sources, now, 220, &route.candidates));
            let mut remaining = route.budget(requested, 44_100, 441.0, &mut stats);
            while remaining > 0 {
                let block = remaining.min(RENDER_BLOCK);
                mix_route(&sources, &outputs, &graph, &mut mixer, block, block as f32 / ENGINE_RATE, pace, Some(route));
                remaining -= block;
            }
        }
    }
    let mut diagnostics = Diagnostics::default();
    taps[3].port.collect(&mut diagnostics);
    assert_eq!((diagnostics.underruns, diagnostics.missing_frames), (0, 0));
    assert!(routes[1].frames.abs_diff(154_350) < 300);
    graph.wires.push(Wire { from: Source { device: 0, channel: 0 }, to: Monitor { device: 1, channel: 0 } });
    assert_eq!(Route::compile(&graph, &sources, &outputs, &mixer.flow.stages(), &mut routes).len(), 1);
}

/// One virtual playback feeds a muted 8-channel driver and headphones,
/// while one camera microphone independently feeds both sides of a virtual mic.
/// Stalling the muted driver's callbacks must not stall either audible branch.
#[test]
fn muted_driver_on_a_shared_bus_cannot_block_headphones_or_the_separate_microphone() {
    let mut sources = [input_slot(48_000., 1), input_slot(48_000., 2)];
    let mut outputs = [input_slot(44_100., 8), input_slot(48_000., 2), input_slot(44_100., 2)];
    let mut graph = Graph {
        source_gain: vec![1.0; 2], monitor_gain: vec![0.0, 1.0, 1.0],
        out_channels: 2, master: 1.0, ..Default::default()
    };
    for channel in 0..2 {
        graph.wires.extend([
            Wire { from: Source { device: 0, channel: 0 }, to: Monitor { device: 1, channel } },
            Wire { from: Source { device: 1, channel }, to: OutputIn { channel } },
            Wire { from: Output { channel }, to: Monitor { device: 0, channel } },
            Wire { from: Output { channel }, to: Monitor { device: 2, channel } },
        ]);
    }
    let mut mixer = Mixer::default();
    mixer.flow.prepare(&graph, outputs.len());
    let mut taps = Vec::new();
    for (index, slot) in sources.iter_mut().chain(outputs.iter_mut()).enumerate() {
        slot.ticket = index as u64 + 1;
        slot.target = Some(Target::Device(format!("endpoint-{index}")));
        let stream = slot.rt.as_ref().unwrap();
        let mut buffer = stream.buf.lock().unwrap();
        if index >= 2 {
            *buffer = Elastic::new(stream.channels, 44_100. / f64::from(stream.sample_rate), 44_100.);
        }
        taps.push(Tap::new(&mut buffer, &stream.live));
    }
    let mut routes = Route::compile(&graph, &sources, &outputs, &mixer.flow.stages(), &mut vec![]);
    assert_eq!(routes.len(), 2);
    let mut stats = ClockReport::default();
    let start = Instant::now();
    let mut next = [0.0_f64, 0.0003, 0.0017, 0.003, 0.001];
    let frames = [480, 1024, 128, 1024, 441];
    let rates = [48_000., 48_000., 44_093., 48_009., 44_103.];
    let mut pcm = vec![vec![0.375; 480], [0.25, -0.125].repeat(1024),
        vec![0.; 128 * 8], vec![0.; 1024 * 2], vec![0.; 441 * 2]];
    for tick in 0..30_000 {
        let ms = tick as f64 / 1000.;
        let now = start + Duration::from_millis(tick);
        for i in 0..5 {
            if next[i] > ms { continue; }
            next[i] += frames[i] as f64 / rates[i];
            if i == 2 && (5000..5500).contains(&tick) { continue; }
            if i < 2 {
                taps[i].capture_samples(&pcm[i]);
            } else {
                taps[i].playback_samples(&mut pcm[i], true);
                if i == 2 {
                    assert!(pcm[i].iter().all(|sample| *sample == 0.0));
                } else if tick > 500 {
                    let expected = if i == 3 { [0.375, 0.375] } else { [0.25, -0.125] };
                    assert!(pcm[i].chunks_exact(2).all(|pair| (pair[0] - expected[0]).abs() < 0.001
                        && (pair[1] - expected[1]).abs() < 0.001), "endpoint {i}, {tick}ms");
                }
            }
            taps[i].report(now, frames[i]);
        }
        for (slots, side) in [(sources.as_slice(), Side::Source), (outputs.as_slice(), Side::Monitor)] {
            for slot in slots { slot.rt.as_ref().unwrap().buf.lock().unwrap().service(side); }
        }
        for route in &mut routes {
            let (requested, pace) = route.clock.schedule_from(&sources, now, 44, &route.candidates);
            let mut left = route.budget(requested, 44_100, pace.map_or(0., |p| p.block), &mut stats);
            loop {
                let block = left.min(RENDER_BLOCK);
                mix_route(&sources, &outputs, &graph, &mut mixer, block, 0.001, pace, Some(route));
                left -= block;
                if left == 0 { break; }
            }
        }
    }
    assert!(outputs[0].rt.as_ref().unwrap().buf.lock().unwrap().discarded > 0);
    for i in 1..3 {
        let mut stats = Diagnostics::default();
        taps[i+2].port.collect(&mut stats);
        assert_eq!((stats.underruns, stats.missing_frames), (0, 0));
        assert_eq!(outputs[i].rt.as_ref().unwrap().buf.lock().unwrap().dropouts, 0);
    }
}

#[test]
fn burst_size_expires_and_the_maximum_clock_lead_fits() {
    let mut buffer = Elastic::new(1, 1.0, 192_000.0);
    buffer.observe_callback(4096, Side::Monitor);
    assert_eq!(buffer.output_lead(), buffer.margin + 8192.0);
    for _ in 0..4000 { buffer.observe_callback(512, Side::Monitor); }
    assert_eq!(buffer.block, 512.0);
    assert!((buffer.fade_step * 384.0 - 1.0).abs() < 0.001);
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
