use super::super::{endpoints::Pair, Format};
use super::*;
use std::{
    ffi::OsStr,
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    sync::mpsc,
};

fn device(id: u64) -> Device {
    Device {
        id,
        name: format!("Test {id}"),
        channels: 2,
        format: Format::default(),
    }
}

fn pair(id: u64) -> Pair {
    Pair {
        render: Some(format!("render-{id}")),
        capture: Some(format!("capture-{id}")),
    }
}

fn import(session: &Session, id: u64) -> TcpStream {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, session.host.port())).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut request = [0; 40];
    request[..4].copy_from_slice(&[0x01, 0x11, 0x80, 0x03]);
    let bus = session.cables[&id].endpoint.bus_id().as_bytes();
    request[8..8 + bus.len()].copy_from_slice(bus);
    stream.write_all(&request).unwrap();
    let mut reply = [0; 320];
    stream.read_exact(&mut reply).unwrap();
    assert_eq!(&reply[..8], &[1, 0x11, 0, 3, 0, 0, 0, 0]);
    stream
}

#[test]
fn explicit_backend_overrides_the_build_default() {
    use super::super::super::Publisher as Selected;
    let default = if cfg!(feature = "windows-uac2-preview") {
        "uac2"
    } else {
        "portcls"
    };
    for value in [None, Some(""), Some("UAC2"), Some("uac2 "), Some("1")] {
        assert_eq!(Selected::backend_name(value.map(OsStr::new)), default);
    }
    assert!(matches!(
        Selected::select(BridgeAccess::default(), Selected::backend_name(Some(OsStr::new("portcls")))),
        Selected::PortCls(_)
    ));
    assert!(matches!(
        Selected::select(BridgeAccess::default(), Selected::backend_name(Some(OsStr::new("uac2")))),
        Selected::Uac2(_)
    ));
}

#[test]
fn no_virtual_devices_keeps_enabled_store_entries_offline() {
    use crate::{model::Model, runtime::Service};
    let model = Model::new();
    let id = model
        .devices
        .iter()
        .find(|device| device.enabled)
        .unwrap()
        .id;
    let mut runtime = Service::new(false);
    runtime.configure(&model);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let snapshot = runtime.snapshot();
        assert_eq!(snapshot.driver_status, None);
        if snapshot.devices.contains(&(id, Status::Unavailable)) {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn publishing_switch_retires_the_owned_import_and_reopens_the_same_logical_device() {
    use crate::publishing::set_usb_enabled;
    use std::fs;

    let root = std::env::temp_dir().join(format!("cuttlefish-uac2-publish-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let store = root.join("Boards.ron");
    fs::write(&store, "saved wiring").unwrap();
    let devices = [device(19)];
    let id = devices[0].id;
    let access = BridgeAccess::default();
    let mut slot = None;
    let publish = |slot: &mut Option<(Session, OwnedHandle)>| {
        let pending = Publisher::sync_configured(
            slot, &devices, Ok(root.clone()),
            || Ok((Session::new(Host::start()?, access.clone()), fs::File::open(&store).unwrap().into())),
            |_| Ok(Active::new()),
            |request, _| {
                assert!(matches!(request, Request::Attach(_)));
                Ok(String::new())
            },
        );
        assert_eq!(pending.checking, [id]);
        let (session, _) = slot.as_mut().unwrap();
        let peer = import(session, id);
        let visible = Active::from([(id, pair(id))]);
        let now = Instant::now();
        let no_command = |_: Request<'_>| -> Result<String, String> { panic!("import already connected") };
        session.sync(&devices, Ok(visible.clone()), now, no_command);
        let ready = session.sync(&devices, Ok(visible), now + STABLE_FOR, no_command);
        assert!(ready.errors.is_empty() && ready.checking.is_empty());
        let bridge = access.open(id, true, 2, Format::default(), Box::new(|_, _| {})).unwrap();
        (peer, bridge, session.cables[&id].target.clone())
    };
    let inactive = |slot: &mut _, manifest: &[Device]| {
        let mut commands = Vec::new();
        let result = Publisher::sync_configured(
            slot, manifest, Ok(root.clone()),
            || panic!("inactive publisher acquired a lease"),
            |_| panic!("inactive publisher enumerated endpoints"),
            |request, _| {
                commands.push(request.command());
                Ok("   -> usbip://127.0.0.1:55555/unrelated".into())
            },
        );
        (result.status, commands)
    };
    let cleanup = |target: &Target| vec![
        Request::Ports.command(), Request::Ports.command(), Request::Stop(target).command(),
    ];

    let (_peer, old_bridge, old_target) = publish(&mut slot);
    set_usb_enabled(&root, false).unwrap();
    assert_eq!(inactive(&mut slot, &devices), (Status::Disabled, cleanup(&old_target)));
    assert!(slot.is_none() && access.0.lock().unwrap().is_empty());
    assert!(old_bridge.error().is_some());
    for manifest in [devices.as_slice(), &[]] {
        assert_eq!(inactive(&mut slot, manifest), (Status::Disabled, Vec::new()));
    }

    set_usb_enabled(&root, true).unwrap();
    let (_peer, new_bridge, new_target) = publish(&mut slot);
    assert_ne!(new_target, old_target);
    assert!(new_bridge.error().is_none());
    let marker = root.join("uac2-publishing.disabled");
    fs::create_dir(&marker).unwrap();
    let (failed, commands) = inactive(&mut slot, &devices);
    assert!(matches!(&failed, Status::Failed(error) if error.contains("UAC2")));
    assert_eq!(commands, cleanup(&new_target));
    assert!(slot.is_none() && new_bridge.error().is_some());
    assert_eq!(inactive(&mut slot, &devices), (failed, Vec::new()));
    assert_eq!(fs::read(&store).unwrap(), b"saved wiring");
    fs::remove_dir(marker).unwrap();
    fs::remove_file(store).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn successful_command_and_unrelated_active_pair_are_not_proof_of_import() {
    let access = BridgeAccess::default();
    let mut session = Session::new(Host::start().unwrap(), access.clone());
    let now = Instant::now();
    let devices = [device(7)];
    let visible = Active::from([(7, pair(7))]);
    let old = session.sync(&devices, Ok(visible.clone()), now, |_| {
        panic!("cannot take over a stale pair")
    });
    assert_eq!(old.checking, [7]);
    assert!(session.cables.is_empty());

    let mut calls = Vec::new();
    let mut ok = |request: Request<'_>| {
        calls.push(request.command());
        Ok(String::new())
    };
    session.sync(&devices, Ok(Active::new()), now, &mut ok);
    let absent = session.sync(&devices, Ok(visible), now + PUBLICATION_TIMEOUT, &mut ok);
    assert!(matches!(absent.status, Status::Failed(_)));
    assert!(absent.errors[0].1.contains("IMPORT"));
    assert_eq!(
        calls,
        vec![Request::Attach(&session.cables[&7].target).command(); 2]
    );
    assert!(access.0.lock().unwrap().is_empty());
}

#[test]
fn denied_attach_keeps_the_export_for_a_verified_manual_import() {
    let access = BridgeAccess::default();
    let mut session = Session::new(Host::start().unwrap(), access.clone());
    let now = Instant::now();
    let devices = [device(9)];
    let denied = session.sync(&devices, Ok(Active::new()), now, |_| {
        Err("Access is denied (5)".into())
    });
    let hint = Request::Attach(&session.cables[&9].target).command();
    assert!(matches!(denied.status, Status::Failed(_)));
    assert!(denied.errors[0].1.contains("Access is denied (5)"));
    assert!(denied.errors[0].1.contains(&hint));
    let no_command =
        |_: Request<'_>| -> Result<String, String> { panic!("unexpected repeated usbip call") };
    let endpoint = Arc::clone(&session.cables[&9].endpoint);
    let capture_only = Active::from([(
        9,
        Pair {
            render: None,
            capture: pair(9).capture,
        },
    )]);
    let retry = session.sync(&devices, Ok(capture_only.clone()), now, no_command);
    assert_eq!(retry.errors, denied.errors);
    let peer = import(&session, 9);
    assert!(endpoint.is_attached());
    assert_eq!(
        session
            .sync(&devices, Ok(capture_only), now, no_command)
            .checking,
        [9]
    );
    let complete = Active::from([(9, pair(9))]);
    assert_eq!(
        session
            .sync(&devices, Ok(complete.clone()), now + STABLE_FOR, no_command)
            .checking,
        [9]
    );
    assert!(access.0.lock().unwrap().is_empty());
    let ready = session.sync(&devices, Ok(complete), now + 2 * STABLE_FOR, no_command);
    assert_eq!(ready.status, Status::Ready);
    assert!(ready.errors.is_empty() && ready.checking.is_empty());

    let (sent, blocks) = mpsc::channel();
    let read = access
        .open(
            9,
            true,
            2,
            Format::default(),
            Box::new(move |input, output| {
                let input = input.unwrap();
                assert!(output.is_none());
                let _ = sent.send((input.len(), input.iter().all(|&sample| sample == 0.)));
            }),
        )
        .unwrap();
    let (sent, writes) = mpsc::channel();
    let write = access
        .open(
            9,
            false,
            2,
            Format::default(),
            Box::new(move |input, output| {
                assert!(input.is_none());
                let output = output.unwrap();
                output.fill(0.5);
                let _ = sent.send(output.len());
            }),
        )
        .unwrap();
    assert_eq!(
        writes.recv_timeout(Duration::from_secs(2)).unwrap(),
        512 * 2
    );
    assert_eq!(
        blocks.recv_timeout(Duration::from_secs(2)).unwrap(),
        (512 * 2, true)
    );
    let stats = access.stats(9, 2, Format::default()).unwrap();
    assert!(stats.playback.subscribed && stats.capture.subscribed);
    assert!(!stats.playback.usb_active && !stats.capture.usb_active);
    assert_eq!(stats.playback.zero_filled_frames, 0);
    assert_eq!(stats.capture.overwritten_frames, 0);
    assert!(access.stats(9, 4, Format::default()).is_none());
    drop(peer);
    let deadline = Instant::now() + Duration::from_secs(3);
    while read.error().is_none() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(read.error(), write.error());
}

#[test]
fn rename_and_disable_only_retire_the_matching_import_and_streams() {
    let access = BridgeAccess::default();
    let mut session = Session::new(Host::start().unwrap(), access.clone());
    let now = Instant::now();
    let mut devices = [device(1), device(2)];
    let all = Active::from([(1, pair(1)), (2, pair(2))]);
    let second = Active::from([(2, pair(2))]);
    let mut stops = Vec::new();
    let mut cli = |request: Request<'_>| {
        if let Request::Stop(target) = request {
            stops.push(target.clone());
        }
        Ok(String::new())
    };
    session.sync(&devices, Ok(Active::new()), now, &mut cli);
    let mut old = import(&session, 1);
    let _peer = import(&session, 2);
    let target = session.cables[&1].target.clone();
    session.sync(&devices, Ok(all.clone()), now, &mut cli);
    session.sync(&devices, Ok(all.clone()), now + STABLE_FOR, &mut cli);
    let other = access.0.lock().unwrap()[&2].clone();
    let stream = access
        .open(1, true, 2, Format::default(), Box::new(|_, _| {}))
        .unwrap();
    devices[0].name = "New descriptor".into();
    let report = session.sync(&devices, Ok(all), now + 2 * STABLE_FOR, &mut cli);
    assert_eq!(report.checking, [1]);
    assert!(stream.error().is_some());
    assert!(!session.cables.contains_key(&1));
    let mut byte = [0];
    match old.read(&mut byte) {
        Ok(count) => assert_eq!(count, 0),
        Err(error) => assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset
            ),
            "{error}"
        ),
    }
    assert!(session.cables[&2].endpoint.is_attached());
    let transient = session.sync(
        &devices,
        Err("AudioEndpointBuilder 正在更新".into()),
        now + 2 * STABLE_FOR,
        &mut cli,
    );
    assert_eq!(
        transient.errors,
        [(1, "AudioEndpointBuilder 正在更新".into())]
    );
    assert!(Arc::ptr_eq(&other, &access.0.lock().unwrap()[&2]));
    session.sync(&devices, Ok(second.clone()), now + 3 * STABLE_FOR, &mut cli);
    assert_eq!(session.cables[&1].name, devices[0].name);
    let renamed = session.cables[&1].target.clone();
    assert_ne!(renamed, target);
    devices[0].format.sample_rate = 44_100;
    let invalid = session.sync(&devices, Ok(second.clone()), now + 4 * STABLE_FOR, &mut cli);
    assert!(invalid
        .errors
        .iter()
        .any(|(id, error)| *id == 1 && error.contains("48 kHz")));
    assert!(!session.cables.contains_key(&1));
    let report = session.sync(&devices[1..], Ok(second), now + 5 * STABLE_FOR, &mut cli);
    assert_eq!(report.status, Status::Ready);
    assert!(Arc::ptr_eq(&other, &access.0.lock().unwrap()[&2]));
    assert_eq!(stops, [target, renamed]);
}

#[test]
fn withdrawal_denial_names_the_exact_stop_command_without_harming_a_peer() {
    let access = BridgeAccess::default();
    let mut session = Session::new(Host::start().unwrap(), access.clone());
    let now = Instant::now();
    let devices = [device(11), device(12)];
    let all = Active::from([(11, pair(11)), (12, pair(12))]);
    let ok = |_: Request<'_>| Ok(String::new());
    session.sync(&devices, Ok(Active::new()), now, ok);
    let _old = import(&session, 11);
    let _peer = import(&session, 12);
    session.sync(&devices, Ok(all.clone()), now, ok);
    session.sync(&devices, Ok(all.clone()), now + STABLE_FOR, ok);
    let target = session.cables[&11].target.clone();
    let peer = Arc::clone(&access.0.lock().unwrap()[&12]);
    let denied = session.sync(&devices[1..], Ok(all), now + 2 * STABLE_FOR, |request| {
        assert!(matches!(request, Request::Ports));
        Err("Access is denied (5)".into())
    });
    assert_eq!(denied.status, Status::Ready);
    assert_eq!(denied.errors.len(), 1);
    assert_eq!(denied.errors[0].0, 11);
    assert!(denied.errors[0].1.contains("Access is denied (5)"));
    assert!(denied.errors[0]
        .1
        .contains(&Request::Stop(&target).command()));
    assert!(Arc::ptr_eq(&peer, &access.0.lock().unwrap()[&12]));
    assert_eq!(session.cables.len(), 1);
}
