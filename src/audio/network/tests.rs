use super::*;
use packet::MAX_PAYLOAD;
use std::sync::mpsc;

fn pcm_packet(
    codec: Codec,
    channel: u8,
    seq: u16,
    rate: u32,
    samples: impl Iterator<Item = f32>,
    out: &mut Vec<u8>,
) {
    Encoder::new(&Settings {
        codec,
        ..Settings::default()
    })
    .unwrap()
    .write(channel, seq, rate, samples, out)
    .unwrap();
}

#[test]
fn latency_uses_negotiated_packet_frames_and_the_actual_opus_encoder_lookahead() {
    let mut queue = Playout::new(2,960);
    assert!(queue.buffering().is_none());
    let mut packet = Vec::new();
    pcm_packet(Codec::PcmF32,0,0,48_000,[0.;300].into_iter(),&mut packet);
    assert!(queue.push(decode(&packet).unwrap()));
    assert_eq!(queue.buffering(),Some((1200,Codec::PcmF32))); // ceil(960/300), not a guessed 20 ms
    queue.reset();
    assert!(queue.buffering().is_none());
    let pcm = Encoder::new(&Settings::default()).unwrap();
    assert_eq!(pcm.latency_frames(),0);
    for (application,wanted) in [(OpusApplication::Audio,312),(OpusApplication::Voip,312),(OpusApplication::LowDelay,120)] {
        let encoder = Encoder::new(&Settings {codec:Codec::Opus,opus_application:application,..Settings::default()}).unwrap();
        assert_eq!(encoder.latency_frames(),wanted);
    }
}

#[test]
fn known_splitwave_bytes_cover_v2_v1_endianness_quantization_and_invalid_frames() {
    let mut datagram = vec![];
    pcm_packet(
        Codec::PcmF32,
        1,
        0x1234,
        44100,
        [-0.25].into_iter(),
        &mut datagram,
    );
    assert_eq!(
        datagram,
        [0x82, 0, 1, 0x12, 0x34, 0, 0, 0xac, 0x44, 0, 0, 0x80, 0xbe]
    );
    pcm_packet(
        Codec::PcmI16,
        0,
        65535,
        48000,
        [-2.0, 0.5, 2.0].into_iter(),
        &mut datagram,
    );
    assert_eq!(
        datagram,
        [0x82, 1, 0, 0xff, 0xff, 0, 0, 0xbb, 0x80, 1, 0x80, 0xff, 0x3f, 0xff, 0x7f]
    );
    let legacy = decode(&[1, 2, 0x42, 0x34, 0xff, 0x7f]).unwrap();
    assert_eq!(
        (legacy.rate, legacy.channel, legacy.seq),
        (48000, 2, 0x4234)
    );
    assert_eq!(
        (legacy.codec, legacy.frames, legacy.body),
        (Codec::PcmI16, 1, &[0xff, 0x7f][..])
    );
    let mut queue = Playout::new(1, 1);
    for seq in 0..3 {
        assert!(queue.push(decode(&[0, 0, 0, seq, 0, 0, 0xc0, 0x7f]).unwrap()));
    }
    let mut pcm = [1.; 3];
    queue.read(&mut pcm).unwrap();
    assert_eq!(pcm, [0.; 3]);
    for bytes in [
        &[0x82, 1][..],
        &[1, 0, 0, 0, 0],
        &[0x82, 2, 0, 0, 0, 0, 0, 0xbb, 0x80, 0, 96, 2, 0xff],
        &[1, 0, 0, 0],
    ] {
        assert!(decode(bytes).is_none());
    }
    datagram.resize(MAX_PAYLOAD + 10, 0);
    assert!(decode(&datagram).is_none());
}

#[test]
fn jitter_window_wraps_reorders_conceals_missing_channel_and_re_primes_after_gap() {
    let mut queue = Playout::new(2, 4);
    let push = |q: &mut Playout, seq, ch, value| {
        let mut packet = vec![];
        pcm_packet(
            Codec::PcmF32,
            ch,
            seq,
            48000,
            [value; 2].into_iter(),
            &mut packet,
        );
        q.push(decode(&packet).unwrap())
    };
    assert!(push(&mut queue, 65535, 1, -1.0));
    assert!(push(&mut queue, 65535, 0, 1.0));
    assert!(push(&mut queue, 1, 1, -0.3));
    assert!(push(&mut queue, 0, 0, 0.6));
    assert!(push(&mut queue, 1, 0, 0.3));
    assert!(!push(&mut queue, 0, 0, 0.9));
    let mut out = [0.; 12];
    queue.read(&mut out[..6]).unwrap();
    assert!(!push(&mut queue, 65535, 1, 0.8));
    queue.read(&mut out[6..]).unwrap();
    assert_eq!(
        out,
        [1., -1., 1., -1., 0.6, 0., 0.6, 0., 0.3, -0.3, 0.3, -0.3]
    );
    push(&mut queue, 10, 0, 0.1);
    push(&mut queue, 3000, 0, 0.2);
    queue.read(&mut out).unwrap();
    assert_eq!(out, [0.; 12]);
    push(&mut queue, 3002, 0, 0.4);
    queue.read(&mut out).unwrap();
    assert_eq!(out, [0.2, 0., 0.2, 0., 0., 0., 0., 0., 0.4, 0., 0.4, 0.]);
}

fn endpoint(codec: Codec, rate: u32) -> Settings {
    let port = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    Settings {
        port,
        codec,
        sample_rate: rate,
        ..Settings::default()
    }
}

fn assert_port_released(port: u16) {
    // Concurrent media tests spawn ffmpeg. Between fork and exec, a child can
    // briefly retain the socket even after our worker has closed its FD_CLOEXEC
    // descriptor (observed on macOS). A leaked worker still fails this check.
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match UdpSocket::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(_) => return,
            Err(e) if e.kind() == ErrorKind::AddrInUse && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) => panic!("UDP receive port {port} after stream drop: {e}"),
        }
    }
}

#[test]
fn accommodates_the_reference_senders_twenty_ms_packet_bursts_at_192_khz() {
    let mut queue = Playout::new(1, 3840);
    let mut sequence = 65530_u16;
    let mut datagram = Vec::new();
    let mut out = vec![0.; 3840 * 2];
    for _ in 0..2 {
        for _ in 0..13 {
            pcm_packet(
                Codec::PcmF32,
                0,
                sequence,
                192000,
                (0..300).map(|_| 0.25),
                &mut datagram,
            );
            assert!(queue.push(decode(&datagram).unwrap()));
            sequence = sequence.wrapping_add(1);
        }
    }
    queue.read(&mut out).unwrap();
    assert!(out.iter().all(|&x| x == 0.25));
}

#[test]
fn udp_loopback_delivers_both_pcm_formats_in_order_and_releases_the_port() {
    for (codec, rate) in [(Codec::PcmF32, 44100), (Codec::PcmI16, 48000)] {
        let settings = endpoint(codec, rate);
        let (tx, rx) = mpsc::sync_channel(128);
        let (receiver, count, hz) =
            try_open(&settings, Direction::Receive, move |input, output| {
                assert!(output.is_none());
                let _ = tx.try_send(input.unwrap().to_vec());
            })
            .unwrap();
        assert_eq!((count, hz), (2, rate));
        assert!(try_open(&settings, Direction::Receive, |_, _| {}).is_err());
        let mut next = 0;
        let (sender, _, _) = try_open(&settings, Direction::Send, move |input, output| {
            assert!(input.is_none());
            for f in output.unwrap().chunks_exact_mut(2) {
                f[0] = (1 + next) as f32 / 512.0;
                f[1] = -0.5 * f[0];
                next = (next + 1) % 251;
            }
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut longest = 0;
        let mut run = 0;
        let mut prev = 0;
        while longest < 1400 && Instant::now() < deadline {
            let Ok(samples) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            else {
                break;
            };
            for f in samples.chunks_exact(2) {
                let n = (f[0] * 512.0).round() as i32;
                if n == 0 {
                    run = 0;
                    continue;
                }
                assert!((1..=251).contains(&n));
                assert!((f[1] + f[0] * 0.5).abs() <= 1.0 / 32767.0);
                assert!((f[0] - n as f32 / 512.0).abs() <= 1.0 / 32767.0);
                run = if n == prev % 251 + 1 { run + 1 } else { 1 };
                prev = n;
                longest = longest.max(run);
            }
        }
        assert!(longest >= 1400, "{codec:?}: {longest} consecutive frames");
        assert!(sender.error().is_none() && receiver.error().is_none());
        let observer = receiver.buffer_observer();
        drop(sender);
        drop(receiver);
        // Drop must join the worker and release its callback synchronously,
        // even while telemetry retains the independent buffering observer.
        rx.try_iter().for_each(drop);
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
        assert_port_released(settings.port);
        drop(observer);
    }
}

#[test]
fn raw_legacy_sender_wrong_rate_and_unsupported_format_do_not_contaminate_playback() {
    let settings = endpoint(Codec::PcmF32, 48000);
    let (tx, rx) = mpsc::channel();
    let (receiver, _, _) = try_open(&settings, Direction::Receive, move |input, _| {
        let x = input.unwrap();
        if x.iter().any(|v| *v != 0.) {
            let _ = tx.send(x.to_vec());
        }
    })
    .unwrap();
    let raw = UdpSocket::bind("127.0.0.1:0").unwrap();
    let dest = (Ipv4Addr::LOCALHOST, settings.port);
    for seq in 0u16..12 {
        // Both would be audible if mistakenly accepted as 48 kHz PCM.
        for (fmt, rate) in [(0, 44100_u32), (3, 48000_u32)] {
            let mut p = vec![0x82, fmt, 0];
            p.extend(seq.to_be_bytes());
            p.extend(rate.to_be_bytes());
            p.extend([0, 0, 0x80, 0x3f].repeat(96));
            raw.send_to(&p, dest).unwrap();
        }
    }
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    for seq in 0u16..12 {
        let mut packet = vec![1, 1];
        packet.extend(seq.to_be_bytes());
        packet.extend([0xff, 0x7f].repeat(96));
        raw.send_to(&packet, dest).unwrap();
    }
    let captured = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(captured.chunks_exact(2).all(|f| f == [0., 1.]));
    drop(receiver);
}

#[test]
fn config_rejects_invalid_direction_addresses_ports_rates_and_channel_counts() {
    let mut s = Settings::default();
    s.address = "0.0.0.0".into();
    assert!(s.validate(Direction::Receive).is_ok() && s.validate(Direction::Send).is_err());
    s.address = "::1".into();
    assert!(s.validate(Direction::Send).is_ok());
    for bad in [
        Settings {
            address: "127.0.0.300".into(),
            ..s.clone()
        },
        Settings {
            port: 0,
            ..s.clone()
        },
        Settings {
            sample_rate: 7999,
            ..s.clone()
        },
        Settings {
            channels: 33,
            ..s.clone()
        },
        Settings { channels: 0, ..s },
    ] {
        assert!(bad.validate(Direction::Receive).is_err());
    }
}

#[test]
fn opus_settings_preserve_pcm_profiles_and_validate_only_the_sender() {
    let mut s: Settings = serde_json::from_str(
        r#"{"address":"127.0.0.1","port":5004,"channels":2,"sample_rate":44100,"codec":"pcm-i16"}"#,
    )
    .unwrap();
    assert_eq!(
        (s.opus_application, s.opus_bitrate_kbps),
        (OpusApplication::Audio, 96)
    );
    assert!(s.validate(Direction::Send).is_ok());
    s.codec = Codec::Opus;
    assert!(s.validate(Direction::Receive).is_ok());
    assert!(s.validate(Direction::Send).is_err());
    s.sample_rate = 48000;
    for (kbps, ok) in [(5, false), (6, true), (96, true), (510, true), (511, false)] {
        s.opus_bitrate_kbps = kbps;
        assert_eq!(s.validate(Direction::Send).is_ok(), ok);
    }
    s.codec = Codec::PcmI16;
    assert!(s.validate(Direction::Send).is_ok());
}

#[test]
fn opus_headers_bound_the_payload_and_measure_its_duration_at_48k() {
    let head = [0x82, 2, 1, 0x12, 0x34, 0, 0, 0xbb, 0x80, 0, 0, 0];
    let v1 = [2, 1, 0x12, 0x34];
    for header in [&head[..], &v1[..]] {
        for (toc, frames) in [(0xe0, 120), (0xe8, 240), (0xf0, 480), (0xf8, 960)] {
            let bytes = [header, &[toc, 0xff, 0xfe]].concat();
            let p = decode(&bytes).unwrap();
            assert_eq!(
                (p.codec, p.seq, p.channel, p.rate, p.frames),
                (Codec::Opus, 0x1234, 1, 48000, frames)
            );
            assert_eq!(p.body, [toc, 0xff, 0xfe]);
        }
        for invalid in [
            &[][..],
            &[0xfc, 0xff, 0xfe],
            &[0x10],
            &[0xfb],
            &[0xfb, 0],
            &[0xf9, 7],
        ] {
            // Empty, stereo, 40 ms, and malformed Opus packets respectively.
            assert!(decode(&[header, invalid].concat()).is_none());
        }
        let mut oversized = header.to_vec();
        oversized.resize(2049, 0xf8);
        assert!(decode(&oversized).is_none());
    }
    for len in 4..12 {
        assert!(decode(&head[..len]).is_none());
    }
    let mut wrong_rate = [head.as_slice(), &[0xf8, 0xff, 0xfe]].concat();
    wrong_rate[5..9].copy_from_slice(&44100_u32.to_be_bytes());
    assert!(decode(&wrong_rate).is_none());
}

const TONES: [f64; 3] = [400., 1000., 1850.]; // integer cycles in a 20 ms window

#[test]
fn opus_bitrate_sets_the_encoder_as_well_as_the_v2_header() {
    let bytes_sent = |kbps: u16| {
        let settings = Settings {
            channels: 1,
            codec: Codec::Opus,
            opus_bitrate_kbps: kbps,
            ..Settings::default()
        };
        let mut encoder = Encoder::new(&settings).unwrap();
        let mut seed = 7u32;
        let mut datagram = vec![];
        let mut total = 0;
        for seq in 0..8 {
            let noise = (0..960).map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as i32) as f32 / i32::MAX as f32 * 0.4
            });
            encoder.write(0, seq, 48000, noise, &mut datagram).unwrap();
            assert_eq!(datagram[9..11], kbps.to_be_bytes());
            assert_eq!(datagram[11], 2);
            let p = decode(&datagram).unwrap();
            assert_eq!(p.frames, 960);
            total += p.body.len();
        }
        total
    };
    assert!(bytes_sent(510) > 4 * bytes_sent(6));
}

fn tone(frame: usize, ch: usize) -> f32 {
    (0.4 * (std::f64::consts::TAU * TONES[ch] * frame as f64 / 48000.).sin()) as f32
}

#[test]
fn opus_decode_follows_sequence_across_wrap_and_conceals_only_missing_channels() {
    use opus1::{Channels, OpusDecoder, SampleRate};
    let mut encoder = Encoder::new(&Settings {
        codec: Codec::Opus,
        ..Settings::default()
    })
    .unwrap();
    let start = u16::MAX - 2;
    let mut wire = vec![];
    let mut reference =
        [0, 1].map(|_| OpusDecoder::new(SampleRate::Hz48000, Channels::Mono).unwrap());
    let mut expected = vec![];
    for n in 0..7 {
        let mut packets = [vec![], vec![]];
        let mut mono = [[0.; 960]; 2];
        for ch in 0..2 {
            encoder
                .write(
                    ch as u8,
                    start.wrapping_add(n as u16),
                    48000,
                    (0..960).map(|i| tone(n * 960 + i, ch)),
                    &mut packets[ch],
                )
                .unwrap();
            let missing = n == 4 || (n == 3 && ch == 1);
            let payload = if missing { &[] } else { &packets[ch][12..] };
            assert_eq!(
                reference[ch].decode(payload, 960, &mut mono[ch]).unwrap(),
                960
            );
            if missing {
                packets[ch].clear();
                assert!(
                    mono[ch].iter().any(|x| x.abs() > 0.01),
                    "concealment must use this channel's history"
                );
            }
        }
        for i in 0..960 {
            expected.extend([mono[0][i], mono[1][i]]);
        }
        wire.push(packets);
    }
    let mut queue = Playout::new(2, 960);
    for n in [0, 2, 1, 5, 3, 6] {
        for bytes in wire[n].iter().rev().filter(|b| !b.is_empty()) {
            assert!(queue.push(decode(bytes).unwrap()));
            assert!(!queue.push(decode(bytes).unwrap()));
        }
    }
    let mut out = vec![0.; expected.len()];
    for part in out.chunks_mut(238) {
        queue.read(part).unwrap();
    }
    assert!(
        out == expected,
        "arrival order changed Opus history or channel placement"
    );
}

#[test]
fn opus_exhausted_queue_rejects_retired_packets_and_preserves_contiguous_history() {
    let mut encoder = Encoder::new(&Settings {
        channels: 1,
        codec: Codec::Opus,
        ..Settings::default()
    })
    .unwrap();
    let mut wire = vec![vec![]; 6];
    for (seq, packet) in wire.iter_mut().enumerate() {
        encoder
            .write(
                0,
                seq as u16,
                48000,
                (0..960).map(|i| tone(seq * 960 + i, 0)),
                packet,
            )
            .unwrap();
    }
    let mut uninterrupted = Playout::new(1, 960);
    for packet in &wire {
        assert!(uninterrupted.push(decode(packet).unwrap()));
    }
    let mut expected = vec![0.; 6 * 960];
    uninterrupted.read(&mut expected).unwrap();

    let mut queue = Playout::new(1, 960);
    for packet in &wire[..3] {
        assert!(queue.push(decode(packet).unwrap()));
    }
    let mut played = vec![0.; 6 * 960];
    queue.read(&mut played[..3 * 960]).unwrap();
    assert!(
        !queue.push(decode(&wire[1]).unwrap()),
        "an empty queue must not replay a retired sequence"
    );
    let mut idle = [1.; 96];
    queue.read(&mut idle).unwrap();
    assert_eq!(idle, [0.; 96]);
    for packet in &wire[3..] {
        assert!(queue.push(decode(packet).unwrap()));
    }
    queue.read(&mut played[3 * 960..]).unwrap();
    assert_eq!(
        played, expected,
        "a contiguous burst must retain its decoder history"
    );

    // A peer timeout explicitly resets the stream and permits a restarted sender.
    queue.reset();
    for packet in &wire[..3] {
        assert!(queue.push(decode(packet).unwrap()));
    }
    queue.read(&mut played[..3 * 960]).unwrap();
    assert_eq!(&played[..3 * 960], &expected[..3 * 960]);
}

fn tone_receiver() -> (Stream, u16, mpsc::Receiver<Vec<f32>>) {
    // The receive format is automatic, including for an existing PCM profile.
    let s = Settings {
        channels: TONES.len(),
        ..endpoint(Codec::PcmF32, 48000)
    };
    let (tx, rx) = mpsc::channel();
    let (stream, channels, rate) = try_open(&s, Direction::Receive, move |input, _| {
        let block = input.unwrap();
        assert_eq!(block.len(), 96 * TONES.len());
        let _ = tx.send(block.to_vec());
    })
    .unwrap();
    assert_eq!((channels, rate), (3, 48000));
    (stream, s.port, rx)
}
fn tone_sender(port: u16, application: OpusApplication, kbps: u16) -> Stream {
    let s = Settings {
        codec: Codec::Opus,
        opus_application: application,
        opus_bitrate_kbps: kbps,
        channels: TONES.len(),
        port,
        ..Settings::default()
    };
    let mut frame = 0;
    try_open(&s, Direction::Send, move |_, output| {
        let block = output.unwrap();
        assert_eq!(block.len(), 960 * TONES.len());
        for samples in block.chunks_exact_mut(TONES.len()) {
            for (ch, x) in samples.iter_mut().enumerate() {
                *x = tone(frame, ch);
            }
            frame += 1;
        }
    })
    .unwrap()
    .0
}
fn assert_received_tones(rx: &mpsc::Receiver<Vec<f32>>) {
    let mut received = vec![];
    let deadline = Instant::now() + Duration::from_secs(4);
    while received.len() < 5 * 960 * TONES.len() {
        let block = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("five Opus packet durations after the first audio");
        // Discard initial prebuffering only. Silence after the first audio is
        // part of the signal under test, including underruns or lost channels.
        if received.is_empty() && block.iter().all(|x| x.abs() < 0.01) {
            continue;
        }
        assert!(block.iter().all(|x| x.is_finite()));
        received.extend(block);
    }
    // Skip codec lookahead. Measure the amplitude at all three test frequencies on each lane.
    let last = &received[received.len() - 3 * 960..];
    for ch in 0..TONES.len() {
        for (which, &hz) in TONES.iter().enumerate() {
            let (mut re, mut im) = (0., 0.);
            for (n, &x) in last[ch..].iter().step_by(TONES.len()).enumerate() {
                let (s, c) = (std::f64::consts::TAU * hz * n as f64 / 48000.).sin_cos();
                re += c * f64::from(x);
                im += s * f64::from(x);
            }
            let amplitude = 2. * re.hypot(im) / 960.;
            assert!(
                if ch == which {
                    amplitude > 0.22
                } else {
                    amplitude < 0.04
                },
                "ch {ch}, {hz} Hz amplitude {amplitude}"
            );
        }
    }
}

#[test]
fn opus_udp_loopback_keeps_three_mono_channels_in_order() {
    let (receiver, port, rx) = tone_receiver();
    let sender = tone_sender(port, OpusApplication::Audio, 64);
    assert_received_tones(&rx);
    assert!(sender.error().is_none() && receiver.error().is_none());
}

#[test]
fn opus_udp_rejects_invalid_datagrams_without_claiming_peer_and_releases_port() {
    let (receiver, port, rx) = tone_receiver();
    let raw = UdpSocket::bind("127.0.0.1:0").unwrap();
    let head = [0x82, 2, 0, 0, 0, 0, 0, 0xbb, 0x80, 0, 64, 2];
    let valid = [&head[..], &[0xf8, 0xff, 0xfe]].concat();
    let mut wrong_rate = valid.clone();
    wrong_rate[5..9].copy_from_slice(&96000_u32.to_be_bytes());
    let mut wrong_channel = valid.clone();
    wrong_channel[2] = 255;
    let mut oversized = head.to_vec();
    oversized.resize(4096, 0xf8);
    let bad = [
        head.to_vec(),                             // no payload
        head[..11].to_vec(),                       // truncated extension
        [&head[..], &[0xfc, 0xff, 0xfe]].concat(), // stereo in a mono lane
        [&head[..], &[0x10]].concat(),             // 40 ms exceeds the receive frame limit
        [&head[..], &[0xfb, 0]].concat(),          // zero Opus frames
        wrong_rate,
        wrong_channel,
        oversized,
    ];
    for bytes in &bad {
        raw.send_to(bytes, (Ipv4Addr::LOCALHOST, port)).unwrap();
    }
    for _ in 0..30 {
        let block = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(block.iter().all(|&x| x == 0.));
    }
    // A different source port must be able to become the first valid peer.
    let sender = tone_sender(port, OpusApplication::Audio, 64);
    assert_received_tones(&rx);
    assert!(sender.error().is_none() && receiver.error().is_none());
    drop(sender);
    drop(receiver);
    rx.try_iter().for_each(drop);
    assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    assert_port_released(port);
}

#[test]
#[ignore = "independent peer requires python3 and a system libopus; see docs/subsystems/network.md"]
fn native_libopus_peer_decodes_v2_and_returns_v1_and_v2_over_udp() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    struct Peer(std::process::Child);
    impl Drop for Peer {
        fn drop(&mut self) {
            if matches!(self.0.try_wait(), Ok(None)) {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }
    for (version, application, tag, frames, kbps) in [
        (1, OpusApplication::Voip, 1, 960, 16),
        (2, OpusApplication::Audio, 2, 960, 64),
        (1, OpusApplication::LowDelay, 3, 120, 64),
        (2, OpusApplication::LowDelay, 3, 240, 64),
        (2, OpusApplication::Voip, 1, 480, 24),
    ] {
        let (receiver, port, rx) = tone_receiver();
        let mut peer = Peer(
            Command::new("python3")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/src/audio/network/libopus_peer.py"
                ))
                .args([
                    version.to_string(),
                    port.to_string(),
                    tag.to_string(),
                    frames.to_string(),
                    kbps.to_string(),
                ])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut address = String::new();
        BufReader::new(peer.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let sender = tone_sender(
            address.trim().parse().expect("libopus peer's UDP port"),
            application,
            kbps,
        );
        assert!(
            peer.0.wait().unwrap().success(),
            "libopus peer failed for v{version}, {frames} samples, {kbps} kbit/s"
        );
        assert_received_tones(&rx);
        assert!(sender.error().is_none() && receiver.error().is_none());
    }
}
