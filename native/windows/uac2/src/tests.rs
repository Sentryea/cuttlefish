use super::*;

fn connect(host: &Host) -> TcpStream {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, host.port())).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stream
}

fn import(host: &Host, bus: &str) -> (TcpStream, u32, Vec<u8>) {
    let mut stream = connect(host);
    let mut request = Vec::new();
    append_op_header(&mut request, OP_REQ_IMPORT, 0);
    let mut name = [0; 32];
    fixed_string(&mut name, bus);
    request.extend_from_slice(&name);
    stream.write_all(&request).unwrap();
    let header = read_op_header(&mut stream).unwrap();
    assert_eq!(header.code, OP_REP_IMPORT);
    let mut desc = vec![0; if header.status == 0 { 312 } else { 0 }];
    stream.read_exact(&mut desc).unwrap();
    (stream, header.status, desc)
}

fn submit(
    sequence: u32,
    direction: u32,
    ep: u32,
    setup: [u8; 8],
    size: u32,
    count: u32,
) -> Vec<u8> {
    let mut wire = Vec::new();
    for field in [
        CMD_SUBMIT, sequence, 0x10001, direction, ep, 0, size, 0, count, 1,
    ] {
        wire.extend_from_slice(&field.to_be_bytes());
    }
    wire.extend_from_slice(&setup);
    wire
}

fn reply(stream: &mut TcpStream, sequence: u32, extra: usize) -> Vec<u8> {
    let mut buf = vec![0; 48 + extra];
    stream.read_exact(&mut buf).unwrap();
    assert_eq!(&buf[..4], &RET_SUBMIT.to_be_bytes());
    assert_eq!(&buf[4..8], &sequence.to_be_bytes());
    assert_eq!(&buf[20..24], &[0; 4]);
    buf
}

fn control(stream: &mut TcpStream, setup: [u8; 8], out: &[u8]) -> Vec<u8> {
    let input = setup[0] & 0x80 != 0;
    let length = u16::from_le_bytes([setup[6], setup[7]]) as usize;
    let mut wire = submit(1, u32::from(input), 0, setup, length as u32, NO_ISO_PACKETS);
    wire.extend_from_slice(out);
    stream.write_all(&wire).unwrap();
    reply(stream, 1, if input { length } else { 0 })[48..].to_vec()
}

fn enable(stream: &mut TcpStream) {
    control(stream, [0, 9, 1, 0, 0, 0, 0, 0], &[]);
    for iface in [1, 2] {
        control(stream, [1, 11, 1, 0, iface, 0, 0, 0], &[]);
    }
}

fn iso(stream: &mut TcpStream, playback: Option<&[u8]>) -> Vec<u8> {
    let capture = playback.is_none();
    let size = 6;
    let mut wire = submit(
        42,
        u32::from(capture),
        if capture { 2 } else { 1 },
        [0; 8],
        size,
        1,
    );
    wire.extend_from_slice(playback.unwrap_or(&[]));
    for field in [0, size, 0, 0] {
        wire.extend_from_slice(&field.to_be_bytes());
    }
    stream.write_all(&wire).unwrap();
    let actual = if capture { size as usize } else { 0 };
    let frame = reply(stream, 42, actual + 16);
    assert_eq!(&frame[24..28], &size.to_be_bytes());
    assert_eq!(
        &frame[48 + actual + 8..48 + actual + 12],
        &size.to_be_bytes()
    );
    frame[48..48 + actual].to_vec()
}

#[test]
fn two_usb_devices_exchange_through_the_graph_only() {
    let mut host = Host::start().unwrap();
    let first = host.publish(7, "Monitor").unwrap();
    let second = host.publish(9, "Conference").unwrap();
    let (mut left, status, desc) = import(&host, first.bus_id());
    assert_eq!(status, 0);
    assert_eq!(&desc[300..304], &[0xff, 0xff, 0xc7, 0xf0]);
    let (mut right, status, _) = import(&host, second.bus_id());
    assert_eq!(status, 0);
    enable(&mut left);
    enable(&mut right);
    let pcm = [0, 0, 0x80, 0, 0, 0x40];
    iso(&mut left, Some(&pcm));
    assert_eq!(
        iso(&mut left, None),
        [0; 6],
        "playback must never reach capture directly"
    );
    let mut input = [0.0; 4];
    first.exchange(Some(&mut input), None).unwrap();
    assert_eq!(input, [-1.0, 0.5, 0.0, 0.0]);
    let mut other = [1.0; 2];
    second
        .exchange(Some(&mut other), Some(&[input[1], input[0]]))
        .unwrap();
    assert_eq!(other, [0.0; 2]);
    assert_eq!(iso(&mut right, None), [0, 0, 0x40, 0, 0, 0x80]);
    assert_eq!(iso(&mut right, None), [0; 6], "underflow is silence");
    control(&mut left, [0x21, 1, 0, 1, 0, 2, 1, 0], &[1]);
    iso(&mut left, Some(&pcm));
    first
        .exchange(Some(&mut input), Some(&[0.25, 0.5]))
        .unwrap();
    assert_eq!(input, [0.; 4], "playback mute");
    assert_eq!(
        iso(&mut left, None),
        [0, 0, 0x20, 0, 0, 0x40],
        "independent capture volume"
    );
    second.exchange(None, Some(&[0.25, 0.5])).unwrap();
    control(&mut right, [1, 11, 0, 0, 2, 0, 0, 0], &[]);
    control(&mut right, [1, 11, 1, 0, 2, 0, 0, 0], &[]);
    assert_eq!(
        iso(&mut right, None),
        [0; 6],
        "reactivation cannot replay stale capture"
    );
}

#[test]
fn imports_are_private_exclusive_and_withdrawal_is_scoped() {
    let mut host = Host::start().unwrap();
    let first = host.publish(1, "One").unwrap();
    let second = host.publish(2, "Two").unwrap();
    assert!(host.publish(3, &"🎤".repeat(64)).is_err());
    assert!(!first.is_attached());
    let mut list = connect(&host);
    let mut request = Vec::new();
    append_op_header(&mut request, OP_REQ_DEVLIST, 0);
    list.write_all(&request).unwrap();
    assert_eq!(read_op_header(&mut list).unwrap().code, OP_REP_DEVLIST);
    let mut count = [255; 4];
    list.read_exact(&mut count).unwrap();
    assert_eq!(count, [0; 4]);
    assert_ne!(import(&host, "1-1").1, 0);
    let (mut stream, status, _) = import(&host, first.bus_id());
    assert_eq!(status, 0);
    assert!(first.is_attached());
    assert_ne!(import(&host, first.bus_id()).1, 0);
    let (mut survivor, status, _) = import(&host, second.bus_id());
    assert_eq!(status, 0);
    host.withdraw(1);
    assert!(!first.is_attached());
    assert!(stream.read_exact(&mut count).is_err());
    assert!(first.exchange(None, None).is_err());
    assert_ne!(import(&host, first.bus_id()).1, 0);
    enable(&mut survivor);
    let new = host.publish(1, "Renamed").unwrap();
    assert_ne!(first.bus_id(), new.bus_id());
    assert_eq!(first.descriptors.strings[&3], new.descriptors.strings[&3]);
    assert_ne!(second.descriptors.strings[&3], new.descriptors.strings[&3]);
    let started = std::time::Instant::now();
    drop(host);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(survivor.read_exact(&mut count).is_err());
}

#[test]
fn unlink_suppresses_pending_completion() {
    let mut host = Host::start().unwrap();
    let device = host.publish(11, "Music").unwrap();
    let (mut stream, _, _) = import(&host, device.bus_id());
    enable(&mut stream);
    let mut wire = submit(7, DIRECTION_IN, 2, [0; 8], 200 * 6, 200);
    for index in 0..200 {
        for field in [index * 6u32, 6, 0, 0] {
            wire.extend_from_slice(&field.to_be_bytes());
        }
    }
    for field in [CMD_UNLINK, 8, 0x10001, 0, 0, 7] {
        wire.extend_from_slice(&field.to_be_bytes());
    }
    wire.extend_from_slice(&[0; 24]);
    stream.write_all(&wire).unwrap();
    let mut response = [0; 48];
    stream.read_exact(&mut response).unwrap();
    assert_eq!(&response[..4], &RET_UNLINK.to_be_bytes());
    assert_eq!(&response[20..24], &STATUS_CONN_RESET.to_be_bytes());
    assert_eq!(iso(&mut stream, None), [0; 6]);
}

#[test]
fn ring_overrun_preserves_recent_stereo_and_saturates_pcm() {
    let mut audio = audio::Duplex::default();
    let mut output = vec![0.; 512 * 8];
    output.extend([2.0, -3.0]);
    audio.exchange(None, Some(&output));
    let mut bytes = vec![1; 512 * 4 * 6];
    audio.pop_capture(&mut bytes, 1.0);
    assert!(bytes[..bytes.len() - 6].iter().all(|b| *b == 0));
    assert_eq!(&bytes[bytes.len() - 6..], &[255, 255, 127, 0, 0, 128]);
}
