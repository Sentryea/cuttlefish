use super::*;

#[test]
fn stable_ids_include_host_and_direction() {
    let expected = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    assert_eq!(
        uid(Host::Ks, Direction::Input, "test").unwrap(),
        format!("ks:input:{expected}")
    );
    assert_eq!(
        uid(Host::Ks, Direction::Output, "test").unwrap(),
        format!("ks:output:{expected}")
    );
    assert_eq!(
        uid(Host::Mme, Direction::Input, "test").unwrap(),
        format!("mme:input:{expected}")
    );
    assert_ne!(
        uid(Host::Ks, Direction::Input, "test").unwrap(),
        uid(Host::Ks, Direction::Input, "test\0pin").unwrap()
    );
}

#[test]
fn callbacks_use_the_supplied_frame_count_and_direction() {
    let captured = std::sync::Arc::new(Mutex::new(Vec::new()));
    let mut input_state = CallbackState {
        channels: 2,
        direction: Direction::Input,
        status: AtomicU8::new(ACTIVE),
        on_frames: UnsafeCell::new(Box::new({
            let captured = captured.clone();
            move |input, output| {
                assert!(output.is_none());
                captured.lock().unwrap().extend_from_slice(input.unwrap());
            }
        })),
    };
    let input = [0.125f32, -0.25, 0.5, 0.75, -1.0, 0.0];
    let code = unsafe {
        callback(
            input.as_ptr().cast(),
            ptr::null_mut(),
            3,
            ptr::null(),
            0,
            ptr::from_mut(&mut input_state).cast(),
        )
    };
    assert_eq!(code, CONTINUE);
    assert_eq!(*captured.lock().unwrap(), input);

    let mut output_state = CallbackState {
        channels: 2,
        direction: Direction::Output,
        status: AtomicU8::new(ACTIVE),
        on_frames: UnsafeCell::new(Box::new(|input, output| {
            assert!(input.is_none());
            let output = output.unwrap();
            assert_eq!(output, [0.0; 4]);
            output[0] = 0.75;
        })),
    };
    let mut output = [9.0f32; 6];
    let data = ptr::from_mut(&mut output_state).cast();
    let code = unsafe {
        callback(
            ptr::null(),
            output.as_mut_ptr().cast(),
            2,
            ptr::null(),
            0,
            data,
        )
    };
    assert_eq!(code, CONTINUE);
    assert_eq!(output, [0.75, 0.0, 0.0, 0.0, 9.0, 9.0]);
    unsafe { finished(data) };
    assert_eq!(output_state.status.load(Ordering::Acquire), FINISHED);
    let code = unsafe {
        callback(
            ptr::null(),
            output.as_mut_ptr().cast(),
            3,
            ptr::null(),
            0,
            data,
        )
    };
    assert_eq!(code, ABORT);
}

#[test]
#[ignore = "read-only enumeration of Windows audio devices"]
fn windows_legacy_hosts_read_only_enumeration() {
    {
        let session = Session::acquire().unwrap();
        for host in [Host::Ks, Host::Mme] {
            let index = unsafe { Pa_HostApiTypeIdToHostApiIndex(host as c_int) };
            assert!(index >= 0, "{} host is missing", host.name());
            let info = unsafe { Pa_GetHostApiInfo(index).as_ref() }.unwrap();
            let name = unsafe { CStr::from_ptr(info.name) }.to_string_lossy();
            assert_eq!(info.kind, host as c_int);
            let count = |direction| {
                session
                    .devices()
                    .iter()
                    .filter(|device| {
                        device.host == host && device.direction == direction && device.present()
                    })
                    .count()
            };
            println!(
                "{name} (type {}): {} native entries, {} selectable inputs, {} selectable outputs",
                info.kind,
                info.devices,
                count(Direction::Input),
                count(Direction::Output)
            );
        }
    }
    let before = devices().unwrap();
    let after = devices().unwrap();
    let ids = |list: &[DeviceInfo]| {
        list.iter()
            .map(|device| device.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&before.0), ids(&after.0));
    assert_eq!(ids(&before.1), ids(&after.1));
    for (direction, list) in [
        (Direction::Input, &before.0),
        (Direction::Output, &before.1),
    ] {
        for device in list {
            let mut parts = device.id.split(':');
            assert!(matches!(parts.next(), Some("ks" | "mme")));
            assert_eq!(parts.next(), Some(direction.key()));
            assert!(parts.next().is_some_and(|id| id.len() == 64));
            assert!((1..=MAX_CHANNELS).contains(&device.channels));
        }
    }
}
