use super::*;
use std::f32::consts::TAU;

#[test]
fn frequency_and_time_settings_keep_their_units_at_each_graph_rate() {
    for rate in [44100, 48000, 96000, 192000] {
        let mut signal: Vec<_> = (0..rate).map(|i| (TAU * 1000.0 * i as f32 / rate as f32).sin()).collect();
        let mut filter = StageProcessor::at_rate(&Stage::HighPass { hz: 1000.0 }, 1, rate);
        for block in signal.chunks_mut(127) { filter.process(block, 1, None); }
        let power = signal[rate as usize / 2..].iter().map(|x| x*x).sum::<f32>() / (rate / 2) as f32;
        // A Butterworth high-pass attenuates the cutoff by 3 dB, independent of rate.
        assert!((power.sqrt() - 0.5).abs() < 0.003, "rate={rate}, rms={}",power.sqrt());
        for (ms, stage) in [
            (10.0, Stage::Delay { time_ms:10.0, feedback:0.0, mix:1.0 }),
            (5.0, Stage::Limiter { ceiling_db:0.0, lookahead_ms:5.0, release_ms:50.0 }),
            (3.0, Stage::Declick { sensitivity:0.5, max_width_ms:3.0 }),
        ] {
            let delay = frames_at(rate as f32, ms);
            let mut impulse = vec![0.0; delay+64];
            impulse[0] = 0.25;
            let mut processor = StageProcessor::at_rate(&stage,1,rate);
            assert_eq!(processor.latency_frames(1),Some(delay as u64));
            for block in impulse.chunks_mut(53) { processor.process(block,1,None); }
            assert_eq!(impulse.iter().position(|x| x.abs()>1e-6), Some(delay));
            assert!((impulse[delay]-0.25).abs()<1e-6);
        }
    }
}

// Nonuniform, frame-aligned slices exercise state on both sides of a block seam.
fn render(stage: Stage, samples: &mut [f32], width: usize) {
    assert!(stage.valid());
    let mut p = StageProcessor::new(&stage, width);
    let mut pos = 0;
    for block in [1, 23, 61, 7, 259, 11].into_iter().cycle() {
        let end = (pos + block * width).min(samples.len());
        p.process(&mut samples[pos..end], width, None);
        pos = end;
        if end == samples.len() {
            break;
        }
    }
    assert!(samples.iter().all(|x| x.is_finite()));
}
fn near(actual: f32, expected: f32, tolerance: f32) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "got {actual}, expected {expected} ± {tolerance}"
    );
}
fn rms(xs: &[f32]) -> f32 {
    (xs.iter().map(|x| x * x).sum::<f32>() / xs.len() as f32).sqrt()
}
fn sine(hz: f32, i: usize) -> f32 {
    (TAU * hz * (i as f32 / RATE)).sin()
}
fn tone_level(samples: &[f32], hz: f32) -> f32 {
    let mut re = 0.0;
    let mut im = 0.0;
    for (i, x) in samples.iter().enumerate() {
        let (s, c) = (TAU * hz * (i as f32 / RATE)).sin_cos();
        re += x * c;
        im += x * s;
    }
    2.0 * re.hypot(im) / samples.len() as f32
}

#[test]
fn mute_and_balance_preserve_channel_order_including_the_unpaired_channel() {
    let dry = [1.0, -0.5, 0.25, 0.1, -0.2];
    let mut s = dry;
    render(Stage::Mute { muted: false }, &mut s, 5);
    assert_eq!(s, dry);
    render(
        Stage::ChannelBalance {
            left_gain_db: -6.0,
            right_gain_db: 12.0,
        },
        &mut s,
        5,
    );
    for (i, x) in s.into_iter().enumerate() {
        near(
            x / dry[i],
            if i % 2 == 0 { 0.501187 } else { 3.981072 },
            1e-5,
        );
    }
    render(Stage::Mute { muted: true }, &mut s, 5);
    assert_eq!(s, [0.0; 5]);
}

#[test]
fn graphic_eq_each_band_selectively_shapes_its_octave_and_flat_is_exact() {
    let dry: Vec<_> = (0..4410).map(|i| sine(233., i) * 0.4).collect();
    let mut flat = dry.clone();
    render(Stage::GraphicEq { gains_db: [0.; 10] }, &mut flat, 1);
    assert_eq!(flat, dry);
    for (i, &hz) in filters::BANDS.iter().enumerate() {
        let far = if i < 5 { 8000.0 } else { 125.0 };
        let mut gains_db = [0.0; 10];
        gains_db[i] = if i % 2 == 0 { 12.0 } else { -12.0 };
        let mut s: Vec<_> = (0..(RATE as usize * 2))
            .map(|j| 0.2 * (sine(hz, j) + sine(far, j)))
            .collect();
        render(Stage::GraphicEq { gains_db }, &mut s, 1);
        let tail = &s[RATE as usize..];
        let moved = db(tone_level(tail, hz) / 0.2);
        assert!(moved * gains_db[i].signum() > 5.0, "{hz} Hz: {moved} dB");
        near(db(tone_level(tail, far) / 0.2), 0.0, 0.15);
    }
}

#[test]
fn compressor_static_curve_knee_makeup_and_envelope() {
    let stage = |knee_db, makeup_db| Stage::Compressor {
        threshold_db: -24.,
        ratio: 4.,
        attack_ms: 10.,
        release_ms: 50.,
        knee_db,
        makeup_db,
    };
    let mut stereo = [1.0, -0.1].repeat(12_000);
    for f in stereo.chunks_exact_mut(2).skip(4_410) {
        f[0] = 0.01;
        f[1] = -0.001;
    }
    render(stage(0., 0.), &mut stereo, 2);
    near(db(stereo[2 * 440]), -18.0 * (1.0 - (-1.0_f32).exp()), 0.02);
    near(db(stereo[2 * 4409]), -18.0, 0.02);
    near(stereo[8819] / stereo[8818], -0.1, 1e-6);
    near(
        db(stereo[2 * (4410 + 2204)] / 0.01),
        -18.0 * (-1.0_f32).exp(),
        0.03,
    );
    let mut at_knee = vec![amp(-24.0); 4000];
    render(stage(8., 3.), &mut at_knee, 1);
    near(db(at_knee[3999]), -21.75, 0.01);
}

#[test]
fn limiter_anticipates_then_recovers_keeps_exact_latency_and_stereo_ratio() {
    let delay = frames(2.0);
    let impulse = 701;
    let mut s = [0.1, -0.025].repeat(3000);
    s[2 * impulse..2 * impulse + 2].copy_from_slice(&[1.0, -0.25]);
    render(
        Stage::Limiter {
            ceiling_db: -6.0,
            lookahead_ms: 2.0,
            release_ms: 10.0,
        },
        &mut s,
        2,
    );
    assert!(s[..2 * delay].iter().all(|&x| x == 0.0));
    near(s[2 * delay], 0.1, 1e-7);
    assert!(s.iter().all(|x| x.abs() <= amp(-6.) + 1e-6));
    near(s[(impulse + delay) * 2], 0.501187, 1e-5);
    near(s[(impulse + delay) * 2 + 1], -0.125297, 1e-5);
    assert!(s[2 * (impulse + delay / 2)] < 0.08 && s[2 * (impulse + delay / 2)] > 0.07);
    assert!(s[2 * (impulse + delay + 1)] < 0.051 && s[2 * 2999] > 0.099);
}

#[test]
fn gate_attack_hold_then_release_to_configured_floor() {
    let stage = Stage::NoiseGate {
        threshold_db: -20.0,
        range_db: -40.,
        attack_ms: 1.,
        hold_ms: 5.,
        release_ms: 10.,
    };
    let mut s = vec![0.01; 6500];
    s[700..1400].fill(0.5);
    render(stage, &mut s, 1);
    near(s[699], 0.0001, 1e-7);
    near(s[743] / 0.5, 0.636, 0.01);
    near(s[1399] / 0.5, 1.0, 1e-5);
    let last_held = 1399 + frames(5.);
    near(s[last_held], 0.01, 1e-7);
    near(
        s[last_held + 441] / 0.01,
        0.01 + 0.99 * (-1.0_f32).exp(),
        0.001,
    );
    near(s[6499], 0.0001, 1e-6);
}

#[test]
fn delay_impulse_repeats_exactly_with_negative_polarity_and_no_bleed() {
    let gap = frames(10.);
    let mut s = vec![0.; 2 * (3 * gap + 1)];
    s[1] = -1.0;
    render(
        Stage::Delay {
            time_ms: 10.,
            feedback: 0.5,
            mix: 0.25,
        },
        &mut s,
        2,
    );
    for (t, frame) in s.chunks_exact(2).enumerate() {
        assert_eq!(frame[0], 0.0);
        let expected = if t % gap != 0 {
            0.0
        } else {
            [-0.75, -0.25, -0.125, -0.0625][t / gap]
        };
        assert_eq!(frame[1], expected);
    }
}

#[test]
fn reverb_tail_respects_stereo_width_pair_isolation_room_and_damping() {
    let stage = |room_size, damping, width, mix| Stage::Reverb {
        room_size,
        damping,
        width,
        mix,
    };
    let mut impulse = vec![0.; 22050 * 4];
    impulse[0] = 1.0;
    let mut dry = impulse.clone();
    render(stage(0.8, 1., 0.3, 0.), &mut dry, 4);
    assert_eq!(dry, impulse);
    for w in [0., 1.] {
        let mut s = impulse.clone();
        render(stage(0.8, 0.2, w, 1.), &mut s, 4);
        let mut side = 0.0;
        let mut right_energy = 0.0;
        for f in s.chunks_exact(4) {
            assert_eq!(&f[2..], &[0., 0.]);
            side += (f[0] - f[1]).abs();
            right_energy += f[1] * f[1];
        }
        assert!(right_energy > 0.005);
        if w == 0.0 {
            assert_eq!(side, 0.0);
        } else {
            assert!(side > 1.0);
        }
    }
    let tail = |size, damping| {
        let mut s = vec![0.; 44100];
        s[0] = 1.;
        render(stage(size, damping, 1., 1.), &mut s, 1);
        s
    };
    let small = tail(0.0, 0.1);
    let large = tail(1.0, 0.1);
    let dark = tail(1.0, 1.0);
    assert!(rms(&large[16_000..]) > 15.0 * rms(&small[16_000..]));
    let bright = |s: &[f32]| {
        s[8000..]
            .windows(2)
            .map(|w| (w[0] - w[1]).powi(2))
            .sum::<f32>()
    };
    assert!(bright(&dark) < 0.2 * bright(&large) && rms(&dark[16_000..]) > 1e-5);
}

#[test]
fn saturator_is_odd_soft_and_respects_ceiling_even_at_unity_drive() {
    for drive_db in [0., 12., 24.] {
        let mut s = [-3.0, -0.5, -0.02, 0.0, 0.02, 0.5, 3.0];
        render(
            Stage::Saturator {
                threshold_db: -6.0,
                drive_db,
            },
            &mut s,
            1,
        );
        for i in 0..3 {
            near(s[i], -s[6 - i], 1e-6);
        }
        assert!(s[6] <= amp(-6.) && s[6] > 0.49 && s[5] <= s[6]);
        if drive_db == 0.0 {
            near(s[4], 0.02, 0.0001);
            assert!(s[5] < 0.4 && s[5] > 0.36);
        }
        if drive_db == 12.0 {
            assert!(s[4] > 0.075);
        }
    }
}

#[test]
fn deesser_on_simultaneous_voice_and_sibilants_preserves_the_low_band() {
    let n = RATE as usize;
    let dry: Vec<_> = (0..n)
        .map(|i| 0.25 * sine(250., i) + 0.4 * sine(9000., i))
        .collect();
    let stage = |frequency, ratio| Stage::DeEsser {
        frequency,
        threshold_db: -35.,
        ratio,
    };
    let mut s = dry.clone();
    render(stage(3500., 1.), &mut s, 1);
    assert_eq!(s, dry);
    let process = |freq| {
        let mut s = dry.clone();
        render(stage(freq, 8.), &mut s, 1);
        s
    };
    let low_split = process(3500.);
    let high_split = process(15000.);
    near(tone_level(&low_split[n / 2..], 250.), 0.25, 0.005);
    let sibilants = tone_level(&low_split[n / 2..], 9000.);
    assert!(sibilants < 0.17 && tone_level(&high_split[n / 2..], 9000.) > 1.8 * sibilants);
}

#[test]
fn declick_repairs_bounded_excursions_across_blocks_and_keeps_tones_and_steps() {
    let stage = |sensitivity, max_width_ms| Stage::Declick {
        sensitivity,
        max_width_ms,
    };
    let length = frames(2.);
    let dry: Vec<_> = (0..6000)
        .flat_map(|i| [0.16 * sine(180., i) + 0.1, 0.4 * sine(6000., i)])
        .collect();
    let mut damaged = dry.clone();
    for i in 82..87 {
        damaged[2 * i] += 0.8;
    }
    damaged[2 * 1001] -= 0.9;
    render(stage(0.8, 2.), &mut damaged, 2);
    assert!(damaged[..length * 2].iter().all(|&x| x == 0.0));
    for (t, (was, now)) in dry
        .chunks_exact(2)
        .zip(damaged[2 * length..].chunks_exact(2))
        .enumerate()
    {
        near(
            now[0],
            was[0],
            if (82..87).contains(&t) || t == 1001 {
                0.0008
            } else {
                0.
            },
        );
        assert_eq!(now[1], was[1]);
    }
    let mut src = vec![0.1; 1300];
    src[80] += 0.08;
    src[200..240].fill(-0.9);
    src[600..].fill(0.7);
    for (sens, width, small, plateau) in [
        (1., 2., 0.1, 0.1),
        (0., 2., 0.18, 0.1),
        (1., 0.3, 0.1, -0.9),
    ] {
        let mut s = src.clone();
        render(stage(sens, width), &mut s, 1);
        let d = frames(width);
        near(s[d + 80], small, 1e-6);
        near(s[d + 235], plateau, 1e-6);
        near(s[d + 600], 0.7, 0.);
    }
}

#[test]
fn suppressor_tracks_stationary_noise_and_passes_new_foreground_with_a_gain_limit() {
    let rate = RATE as usize;
    let mut seed = 0x1234_5678_u32;
    let dry: Vec<_> = (0..rate * 4)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = 0.035 * ((seed >> 8) as f32 / 8388608.0 - 1.0);
            noise
                + if i >= rate * 3 {
                    0.22 * sine(700., i)
                } else {
                    0.0
                }
        })
        .collect();
    for limit in [0., 6., 35.] {
        let mut s = dry.clone();
        render(
            Stage::NoiseSuppressor {
                attenuation_limit_db: limit,
            },
            &mut s,
            1,
        );
        if limit == 0. {
            assert_eq!(s, dry);
            continue;
        }
        let bed = 2 * rate..3 * rate;
        let change = db(rms(&s[bed.clone()]) / rms(&dry[bed]));
        if limit == 6.0 {
            near(change, -6.0, 0.7);
        } else {
            assert!(change < -12.0, "noise attenuation {change} dB");
        }
        near(
            tone_level(&s[rate * 3 + 2205..rate * 3 + 11025], 700.),
            0.22,
            0.012,
        );
    }
}
