use super::*;
use std::collections::BTreeSet;
use std::sync::mpsc;
use std::thread;

#[derive(Default)]
struct Simulated {
    calls: Vec<(u32, Vec<u8>, usize)>,
    fail: Option<(u32, i32)>,
    short_exchange: bool,
    version: Option<u32>,
    closes: usize,
    registered: BTreeSet<u64>,
}

struct Fake(Arc<Mutex<Simulated>>);

impl Control for Fake {
    fn call(&mut self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
        let mut sim = self.0.lock().unwrap();
        sim.calls.push((code, input.to_vec(), output.len()));
        if let Some((_, error)) = sim.fail.filter(|&(op, _)| op == code) {
            return Err(io::Error::from_raw_os_error(error));
        }
        if code == VERSION {
            output.copy_from_slice(&sim.version.unwrap_or(1).to_le_bytes());
        }
        if code == UPSERT || code == REMOVE {
            let id = u64::from_le_bytes(input[..8].try_into().unwrap());
            if code == UPSERT {
                sim.registered.insert(id);
            } else {
                sim.registered.remove(&id);
            }
        }
        if code == EXCHANGE {
            for frame in output.chunks_exact_mut(4) {
                frame.copy_from_slice(&[0x00, 0x40, 0x00, 0xe0]);
            }
            if sim.short_exchange {
                return Ok(output.len() - 4);
            }
        }
        Ok(output.len())
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let mut sim = self.0.lock().unwrap();
        sim.closes += 1;
        sim.registered.clear();
    }
}

fn device(id: u64, name: &str) -> Device {
    Device {
        id,
        name: name.into(),
        channels: 2,
        format: Format::default(),
    }
}

fn sync_at(
    publisher: &mut Publisher,
    devices: &[Device],
    sim: &Arc<Mutex<Simulated>>,
    now: Instant,
    observe: impl Fn() -> endpoints::Active,
) -> SyncReport {
    publisher.sync(
        devices,
        || Ok(Box::new(Fake(Arc::clone(sim)))),
        |_| Ok(observe()),
        || now,
    )
}

fn active_pair(id: u64) -> endpoints::Pair {
    endpoints::Pair {
        render: Some(format!("render-{id}")),
        capture: Some(format!("capture-{id}")),
    }
}

fn sync(publisher: &mut Publisher, devices: &[Device], sim: &Arc<Mutex<Simulated>>) -> SyncReport {
    let now = Instant::now();
    let observe = || {
        sim.lock()
            .unwrap()
            .registered
            .iter()
            .map(|&id| (id, active_pair(id)))
            .collect()
    };
    for pass in 0..3 {
        let report = sync_at(publisher, devices, sim, now + STABLE_FOR * pass, observe);
        if report.checking.is_empty() || pass == 2 {
            return report;
        }
    }
    unreachable!()
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the virtual-device worker"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn abi_v1_keeps_exact_codes_utf16_and_exchange_byte_lengths() {
    assert_eq!(
        [VERSION, UPSERT, REMOVE, EXCHANGE],
        [0x83376000, 0x8337a004, 0x8337a008, 0x8337e00c]
    );
    let id = 0x0807_0605_0403_0201;
    let mut endpoint = device(id, &"😀".repeat(64));
    let request = upsert_request(&endpoint).unwrap();
    assert_eq!(request.len(), 272);
    assert_eq!(&request[..8], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(request[8..264]
        .chunks_exact(4)
        .all(|pair| pair == [0x3d, 0xd8, 0, 0xde]));
    assert_eq!(&request[264..], &[0; 8]);
    endpoint.name.push('x');
    assert!(upsert_request(&endpoint).is_err());
    endpoint.name = "a\0b".into();
    assert!(upsert_request(&endpoint).is_err());
    assert!(upsert_request(&device(0, "invalid")).is_err());

    let sim = Arc::new(Mutex::new(Simulated::default()));
    let lease = Lease::new(Box::new(Fake(Arc::clone(&sim))));
    for frames in [128u32, 256, 512] {
        let mut capture = vec![0.; frames as usize * 2];
        let mut playback = vec![0.; frames as usize * 2];
        playback[..4].copy_from_slice(&[-1.0, 1.0, 0.25, -0.5]);
        lease.exchange(id, true, None, &mut capture).unwrap();
        assert!(capture.chunks_exact(2).all(|frame| frame == [0.5, -0.25]));
        lease.exchange(id, false, Some(&playback), &mut capture).unwrap();
        lease.exchange(id, true, Some(&playback), &mut capture).unwrap();
        let mut sim = sim.lock().unwrap();
        let bytes = frames as usize * 4;
        assert_eq!(sim.calls.len(), 3);
        for (index, (code, request, reply_len)) in sim.calls.drain(..).enumerate() {
            assert_eq!(code, EXCHANGE);
            assert_eq!(&request[..8], &[1, 2, 3, 4, 5, 6, 7, 8]);
            assert_eq!(&request[8..12], &frames.to_le_bytes());
            assert_eq!(&request[12..16], &[index as u8 + 1, 0, 0, 0]);
            assert_eq!(reply_len, if index == 1 { 0 } else { bytes });
            assert_eq!(request.len(), if index == 0 { 16 } else { 16 + bytes });
            if index > 0 {
                assert_eq!(&request[16..24], &[0, 0x80, 0xff, 0x7f, 0, 0x20, 0, 0xc0]);
            }
        }
    }
}

#[test]
fn manifest_preserves_the_id_on_rename_and_only_updates_changes() {
    let sim = Arc::new(Mutex::new(Simulated::default()));
    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let mut manifest = [device(1, "Studio"), device(2, "Monitor")];
    assert_eq!(sync(&mut publisher, &manifest, &sim).status, Status::Ready);
    let original = Arc::clone(&access.0.lock().unwrap()[&1]);
    let peer = Arc::clone(&access.0.lock().unwrap()[&2]);
    assert_eq!(sync(&mut publisher, &manifest, &sim).status, Status::Ready);
    manifest[0].name = "New name".into();
    assert_eq!(sync(&mut publisher, &manifest, &sim).status, Status::Ready);
    assert!(Arc::ptr_eq(&original, &access.0.lock().unwrap()[&1]));
    manifest[0].format.sample_rate = 44_100;
    let report = sync(&mut publisher, &manifest, &sim);
    assert_eq!(report.status, Status::Ready);
    assert_eq!(report.errors, [(1, PORTCLS_FORMAT_LIMIT.to_owned())]);
    assert!(report.adjustable_format);
    assert_eq!(manifest[0].format.sample_rate, 44_100);
    let registered = sim.lock().unwrap().registered.clone();
    assert_eq!(registered, BTreeSet::from([2]));
    assert!(!access.0.lock().unwrap().contains_key(&1));
    assert!(Arc::ptr_eq(&peer, &access.0.lock().unwrap()[&2]));
    assert_eq!(
        sync(&mut publisher, &manifest[1..], &sim).status,
        Status::Ready
    );
    assert!(access
        .open(1, true, CHANNELS, Format::default(), Box::new(|_, _| {}))
        .is_err());
    let mut sim = sim.lock().unwrap();
    let writes: Vec<_> = sim
        .calls
        .drain(..)
        .filter(|(code, _, _)| *code != VERSION)
        .collect();
    assert_eq!(
        writes.iter().map(|c| c.0).collect::<Vec<_>>(),
        [UPSERT, UPSERT, UPSERT, REMOVE]
    );
    assert_eq!(&writes[0].1[..8], &1u64.to_le_bytes());
    assert_eq!(&writes[2].1[..8], &1u64.to_le_bytes());
    assert_eq!(writes[3].1, 1u64.to_le_bytes());
}

#[test]
fn bridge_buffer_changes_keep_portcls_registration_and_invalidate_old_streams() {
    let sim = Arc::new(Mutex::new(Simulated::default()));
    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let mut manifest = [device(1, "Studio")];
    sync(&mut publisher, &manifest, &sim);
    let open = |format| {
        let (send, receive) = mpsc::sync_channel(1);
        let stream = access.open(1, true, 2, format, Box::new(move |input, _| {
            let _ = send.try_send(input.unwrap().len());
        }));
        (stream, receive)
    };
    let (old, old_samples) = open(Format::default());
    let old = old.unwrap();
    assert_eq!(old_samples.recv_timeout(Duration::from_secs(3)).unwrap(), 1024);

    manifest[0].format.buffer_frames = 128;
    assert!(sync(&mut publisher, &manifest, &sim).errors.is_empty());
    assert!(old.error().is_some());
    assert!(open(Format::default()).0.is_err());
    let (new, new_samples) = open(manifest[0].format);
    let _new = new.unwrap();
    assert_eq!(new_samples.recv_timeout(Duration::from_secs(3)).unwrap(), 256);
    let sim = sim.lock().unwrap();
    assert_eq!(sim.registered, BTreeSet::from([1]));
    assert_eq!(sim.calls.iter().filter(|(code, _, _)| matches!(*code, UPSERT | REMOVE)).count(), 1);

    let format = Format { buffer_frames: 1024, ..Format::default() };
    assert!(check_format(2, format).is_err());
    assert!(check_format(4, Format::default()).is_err());
}

#[test]
fn publication_waits_for_old_endpoints_and_a_stable_new_pair() {
    let sim = Arc::new(Mutex::new(Simulated::default()));
    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let desired = [device(1, "Studio"), device(2, "Monitor")];
    let start = Instant::now();
    let mut observe = endpoints::Active::from([(1, active_pair(1))]);
    let sync = |publisher: &mut Publisher, at, active: &endpoints::Active| {
        sync_at(
            publisher,
            &desired,
            &sim,
            start + Duration::from_millis(at),
            || active.clone(),
        )
    };
    assert_eq!(sync(&mut publisher, 0, &observe).checking, [1, 2]);
    assert_eq!(sim.lock().unwrap().registered, BTreeSet::from([2]));

    observe.insert(2, active_pair(2));
    observe.get_mut(&1).unwrap().render = None;
    assert_eq!(sync(&mut publisher, 125, &observe).checking, [1, 2]);
    assert_eq!(sync(&mut publisher, 1125, &observe).checking, [1]);
    assert!(access.0.lock().unwrap().contains_key(&2));
    assert_eq!(sim.lock().unwrap().registered, BTreeSet::from([2]));

    observe.remove(&1);
    assert_eq!(sync(&mut publisher, 1250, &observe).checking, [1]);
    assert_eq!(sim.lock().unwrap().registered, BTreeSet::from([1, 2]));
    observe.insert(1, active_pair(1));
    assert_eq!(sync(&mut publisher, 1375, &observe).checking, [1]);
    observe.get_mut(&1).unwrap().render = None;
    assert_eq!(sync(&mut publisher, 1875, &observe).checking, [1]);
    observe.insert(1, active_pair(1));
    assert_eq!(sync(&mut publisher, 2000, &observe).checking, [1]);
    assert_eq!(sync(&mut publisher, 2999, &observe).checking, [1]);
    assert!(access
        .open(1, true, 2, Format::default(), Box::new(|_, _| {}))
        .is_err());
    let ready = sync(&mut publisher, 3000, &observe);
    assert!(ready.errors.is_empty() && ready.checking.is_empty());
    assert!(access.0.lock().unwrap().contains_key(&1));

    // A rapid disable/enable must not register again while either old side remains.
    let retired = sync_at(
        &mut publisher,
        &desired[1..],
        &sim,
        start + Duration::from_millis(3125),
        || observe.clone(),
    );
    assert!(retired.errors.is_empty());
    assert_eq!(sync(&mut publisher, 3250, &observe).checking, [1]);
    assert_eq!(sim.lock().unwrap().registered, BTreeSet::from([2]));
}

#[test]
fn shutdown_keeps_the_lease_until_both_raw_endpoint_ids_leave_active() {
    let sim = Arc::new(Mutex::new(Simulated::default()));
    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let manifest = [device(1, "Studio"), device(2, "Monitor")];
    assert!(sync(&mut publisher, &manifest, &sim).checking.is_empty());
    let mut pass = 0;
    publisher.withdraw(
        |known| {
            let driver = sim.lock().unwrap();
            assert_eq!(driver.closes, 0);
            assert!(driver.registered.is_empty());
            assert!(access.0.lock().unwrap().is_empty());
            pass += 1;
            assert_eq!(known[&2].capture.as_deref(), Some("capture-2"));
            match pass {
                1 => {
                    assert!(known[&1].complete() && known[&2].complete());
                    Err("AudioEndpointBuilder is busy".into())
                }
                2 => {
                    let mut snapshot = known.clone();
                    snapshot.remove(&1);
                    snapshot.get_mut(&2).unwrap().render = None;
                    Ok(snapshot)
                }
                3 => Ok(endpoints::Active::new()),
                _ => unreachable!(),
            }
        },
        || true,
    );
    assert_eq!(pass, 3);
    assert_eq!(sim.lock().unwrap().closes, 1);
    assert!(sync(&mut publisher, &manifest, &sim).checking.is_empty());
    publisher.withdraw(|known| Ok(known.clone()), || false);
    assert_eq!(sim.lock().unwrap().closes, 2);
}

#[test]
fn shutdown_during_publication_captures_the_new_raw_ids_before_remove() {
    let sim = Arc::new(Mutex::new(Simulated::default()));
    let mut publisher = Publisher::new(BridgeAccess::default());
    let report = sync_at(
        &mut publisher,
        &[device(1, "Studio")],
        &sim,
        Instant::now(),
        endpoints::Active::new,
    );
    assert_eq!(report.checking, [1]);
    let mut observed = 0;
    publisher.withdraw(
        |known| {
            let sim = sim.lock().unwrap();
            assert_eq!(sim.closes, 0);
            observed += 1;
            if observed == 1 {
                assert!(known.is_empty() && sim.registered.contains(&1));
                Ok(endpoints::Active::from([(1, active_pair(1))]))
            } else {
                assert!(known[&1].complete() && sim.registered.is_empty());
                Ok(endpoints::Active::new())
            }
        },
        || unreachable!(),
    );
    assert_eq!(observed, 2);
}

#[test]
fn a_missing_ready_endpoint_rechecks_only_that_device_without_reregistering() {
    let sim = Arc::new(Mutex::new(Simulated::default()));
    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let manifest = [device(1, "Studio"), device(2, "Monitor")];
    assert!(sync(&mut publisher, &manifest, &sim).checking.is_empty());
    let peer = Arc::clone(&access.0.lock().unwrap()[&2]);
    let mut visible = publisher.observed.clone();
    visible.get_mut(&1).unwrap().render = None;
    let start = Instant::now();
    assert_eq!(
        sync_at(&mut publisher, &manifest, &sim, start, || visible.clone()).checking,
        [1]
    );
    assert!(!access.0.lock().unwrap().contains_key(&1));
    visible.insert(1, active_pair(1));
    for tick in 1..=2 {
        let report = sync_at(
            &mut publisher,
            &manifest,
            &sim,
            start + STABLE_FOR * tick,
            || visible.clone(),
        );
        assert_eq!(report.checking.is_empty(), tick == 2);
        assert!(Arc::ptr_eq(&peer, &access.0.lock().unwrap()[&2]));
    }
    assert_eq!(
        sim.lock()
            .unwrap()
            .calls
            .iter()
            .filter(|(op, _, _)| *op == UPSERT)
            .count(),
        2
    );
}

#[test]
fn shared_worker_fans_out_inputs_sums_outputs_and_stops_when_idle() {
    let sim = Arc::new(Mutex::new(Simulated::default()));
    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let manifest = [device(1, "Studio"), device(2, "Other")];
    assert_eq!(sync(&mut publisher, &manifest, &sim).status, Status::Ready);
    assert!(BridgeAccess::default()
        .open(1, true, 2, Format::default(), Box::new(|_, _| {}))
        .is_err());
    let open =
        |id, input, cb: Box<Frames>| access.open(id, input, 2, Format::default(), cb).unwrap();
    let input = |id| {
        let (send, receive) = mpsc::sync_channel(1);
        let stream = open(
            id,
            true,
            Box::new(move |samples: Option<&[f32]>, _| {
                let samples = samples.unwrap();
                let _ = send.try_send((samples.len(), [samples[0], samples[1]]));
            }),
        );
        (stream, receive)
    };
    let (a, a_data) = input(1);
    let (b, b_data) = input(1);
    let (other, other_data) = input(2);
    let output = |left, right| {
        open(
            1,
            false,
            Box::new(move |_, samples: Option<&mut [f32]>| {
                for frame in samples.unwrap().chunks_exact_mut(2) {
                    frame.copy_from_slice(&[left, right]);
                }
            }),
        )
    };
    let first = output(1.5, -0.75);
    let second = output(-0.75, -0.75);
    for receive in [a_data, b_data, other_data] {
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(3)).unwrap(),
            (1024, [0.5, -0.25])
        );
    }
    let count_mixed = || {
        sim.lock()
            .unwrap()
            .calls
            .iter()
            .filter(|(code, request, _)| {
                *code == EXCHANGE
                    && request[..8] == 1u64.to_le_bytes()
                    && request[12] == 3
                    && request[16..]
                        .chunks_exact(4)
                        .all(|frame| frame == [0, 0x60, 0, 0x80])
            })
            .count()
    };
    until(|| count_mixed() >= 2);
    drop((a, b, first, second));
    let id_count = |id: u64| {
        sim.lock()
            .unwrap()
            .calls
            .iter()
            .filter(|(code, request, _)| *code == EXCHANGE && request[..8] == id.to_le_bytes())
            .count()
    };
    let stopped_count = id_count(1);
    let other_count = id_count(2);
    until(|| id_count(2) >= other_count + 3);
    assert_eq!(
        id_count(1),
        stopped_count,
        "the last listener must stop its own exchange worker"
    );
    drop(publisher);
    assert!(other.error().is_some());
    assert_eq!(
        sim.lock().unwrap().closes,
        1,
        "a live graph stream must not keep the lease open"
    );
}

#[test]
fn missing_busy_wrong_version_and_lost_exchange_have_distinct_recovery() {
    let sim = Arc::new(Mutex::new(Simulated::default()));
    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let manifest = [device(1, "Studio")];
    let connect_error =
        |error| Fault::Os(io::Error::from_raw_os_error(error)).status("打开控制设备");
    let unavailable = |publisher: &mut Publisher, code| {
        publisher.sync(
            &manifest,
            || Err(connect_error(code)),
            |_| unreachable!(),
            Instant::now,
        )
    };
    let absent = unavailable(&mut publisher, 2);
    assert_eq!(absent.status, Status::Unavailable);
    let busy = unavailable(&mut publisher, 32);
    assert!(matches!(busy.status, Status::Failed(text) if text.contains("占用")));
    assert!(matches!(connect_error(5), Status::Failed(text) if !text.contains("占用")));
    sim.lock().unwrap().version = Some(2);
    let wrong = sync(&mut publisher, &manifest, &sim);
    assert!(matches!(wrong.status, Status::Failed(text) if text.contains("ABI 为 2")));
    assert_eq!(sim.lock().unwrap().closes, 1);
    sim.lock().unwrap().version = None;
    assert_eq!(sync(&mut publisher, &manifest, &sim).status, Status::Ready);
    let open = || {
        access
            .open(1, true, 2, Format::default(), Box::new(|_, _| {}))
            .unwrap()
    };
    let stream = open();
    sim.lock().unwrap().fail = Some((EXCHANGE, 1167));
    until(|| stream.error().is_some());
    assert_eq!(
        sync(&mut publisher, &manifest, &sim).status,
        Status::Unavailable
    );
    assert_eq!(sim.lock().unwrap().closes, 2);
    sim.lock().unwrap().fail = None;
    assert_eq!(sync(&mut publisher, &manifest, &sim).status, Status::Ready);
    let new_stream = open();
    sim.lock().unwrap().short_exchange = true;
    until(|| {
        new_stream
            .error()
            .as_deref()
            .is_some_and(|text| text.contains("2044 字节"))
    });
    drop(stream);
    assert!(matches!(
        sync(&mut publisher, &manifest, &sim).status,
        Status::Failed(_)
    ));
    assert_eq!(sim.lock().unwrap().closes, 3);
}

#[test]
fn virtual_graph_retries_failed_streams_and_bridges_at_the_negotiated_rate() {
    use crate::audio::{Engine, Graph, Plan, StreamState, Target};
    use crate::profile::{Endpoint, Wire};

    let sim = Arc::new(Mutex::new(Simulated {
        fail: Some((EXCHANGE, 87)),
        ..Default::default()
    }));
    let access = BridgeAccess::default();
    let mut publisher = Publisher::new(access.clone());
    let mut devices = [device(1, "Source"), device(2, "Sink")];
    devices[0].format.buffer_frames = 128;
    devices[1].format.buffer_frames = 256;
    assert_eq!(
        sync(&mut publisher, &devices, &sim).status,
        Status::Ready
    );
    let engine = Engine::at_rate(44_100, Some(access));
    let target = |device: &Device| {
        Some(Target::Virtual {
            id: device.id,
            channels: device.channels,
            format: device.format,
        })
    };
    engine.configure(Plan {
        graph: Graph {
            wires: (0..2)
                .map(|channel| Wire {
                    from: Endpoint::Source { device: 0, channel },
                    to: Endpoint::Monitor { device: 0, channel },
                })
                .collect(),
            source_gain: vec![1.0],
            monitor_gain: vec![1.0],
            master: 1.0,
            ..Graph::default()
        },
        sources: vec![target(&devices[0])],
        outputs: vec![target(&devices[1])],
    });
    until(|| {
        let info = engine.snapshot();
        [&info.sources[..], &info.monitors[..]]
            .iter()
            .all(|streams| {
                streams.first().is_some_and(|stream| {
                    stream.state == StreamState::Failed && stream.error.contains("音频交换")
                })
            })
    });
    sim.lock().unwrap().fail = None;
    until(|| {
        sim.lock().unwrap().calls.iter().any(|(code, request, _)| {
            *code == EXCHANGE
                && request[..8] == 2u64.to_le_bytes()
                && request[12] == 2
                && request[16..].chunks_exact(4).any(|frame| {
                    let left = i16::from_le_bytes([frame[0], frame[1]]);
                    let right = i16::from_le_bytes([frame[2], frame[3]]);
                    left.abs_diff(16384) < 256 && right.abs_diff(-8192) < 256
                })
        })
    });
    let info = engine.snapshot();
    for (stream, frames) in [(&info.sources[0], 128), (&info.monitors[0], 256)] {
        assert_eq!(stream.state, StreamState::Running);
        assert_eq!(stream.sample_rate, Some(48_000));
        assert_eq!(stream.buffer_frames, Some(frames));
    }
}
