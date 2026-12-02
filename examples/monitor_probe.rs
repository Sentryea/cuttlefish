//! Measure a running patchbay on an idle, non-default stereo loopback endpoint.
//! The probe never opens the default device, edits a profile, or stores audio.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{
    error::Error,
    sync::{Arc, Mutex},
    time::Duration,
};

const USAGE: &str = "用法：cargo run --locked --no-default-features --example monitor_probe -- --loopback <设备 ID>\n在空闲的虚拟端点上运行从左声道到右声道监听的方案。";

#[derive(Default)]
struct Markers {
    frames: u64,
    last: [u64; 2],
    onset: [Vec<u64>; 2],
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let [flag, uid] = args.as_slice() else {
        return Err(USAGE.into());
    };
    if flag != "--loopback" {
        return Err(USAGE.into());
    }
    let host = cpal::default_host();
    let id = uid.parse::<cpal::DeviceId>()?;
    let device = host.device_by_id(&id).ok_or("找不到指定端点。")?;
    for default in [host.default_input_device(), host.default_output_device()]
        .into_iter()
        .flatten()
    {
        if default.id()? == id {
            return Err("不能用系统默认端点测量。".into());
        }
    }
    let input = device.default_input_config()?;
    let output = device.default_output_config()?;
    let rate = input.sample_rate();
    if input.channels() != 2
        || output.channels() != 2
        || output.sample_rate() != rate
        || [input.sample_format(), output.sample_format()] != [cpal::SampleFormat::F32; 2]
    {
        return Err("需要采样率一致的双向、立体声 Float32 端点。".into());
    }
    let period = u64::from(rate) / 4;
    let marks = Arc::new(Mutex::new(Markers::default()));
    let capture = marks.clone();
    let (errors, failures) = std::sync::mpsc::channel();
    let input_errors = errors.clone();
    let reader = device.build_input_stream(
        input.config(),
        move |data: &[f32], _| {
            let mut m = capture.lock().unwrap();
            for pair in data.chunks_exact(2) {
                let frame = m.frames;
                for (ch, sample) in pair.iter().enumerate() {
                    if sample.abs() > 0.0007 {
                        if frame - m.last[ch] > period / 2 {
                            m.onset[ch].push(frame)
                        }
                        m.last[ch] = frame;
                    }
                }
                m.frames += 1;
            }
        },
        move |e| {
            let _ = input_errors.send(e);
        },
        None,
    )?;
    let mut time = 0u64;
    let writer = device.build_output_stream(
        output.config(),
        move |data: &mut [f32], _| {
            for pair in data.chunks_exact_mut(2) {
                let phase = time % period;
                pair[0] = if time >= u64::from(rate) && phase < 48 {
                    0.045 * (std::f32::consts::TAU * phase as f32 / 16.).sin()
                } else {
                    0.
                };
                pair[1] = 0.;
                time += 1;
            }
        },
        move |e| {
            let _ = errors.send(e);
        },
        None,
    )?;
    reader.play()?;
    writer.play()?;
    println!(
        "{} · {rate} Hz · 输入 / 输出缓冲 {} / {} 帧",
        device.description()?.name(),
        reader.buffer_size()?,
        writer.buffer_size()?
    );
    std::thread::sleep(Duration::from_millis(5250));
    drop(writer);
    drop(reader);
    if let Ok(error) = failures.try_recv() {
        return Err(error.into());
    }
    let m = marks.lock().unwrap();
    // Both channels are timestamped by the same input callback; omit the last partial period.
    let dry = m.onset[0]
        .iter()
        .take_while(|&&at| at + period / 2 < m.frames);
    let mut delays = Vec::new();
    for (i, &at) in dry.enumerate() {
        let wet = m.onset[1]
            .get(i)
            .ok_or("右声道没有收到对应脉冲，请检查接线和监听增益。")?;
        if *wet <= at || *wet - at >= period / 2 {
            return Err("脉冲不能在 125 ms 窗口内一一配对。".into());
        }
        delays.push(*wet - at);
    }
    if delays.len() < 15 {
        return Err("有效脉冲不足，请确认端点空闲、输入和监听均已接通。".into());
    }
    delays.sort_unstable();
    let ms = |f: u64| f as f64 * 1000. / f64::from(rate);
    let mid = delays.len() / 2;
    let median = (ms(delays[(delays.len() - 1) / 2]) + ms(delays[mid])) / 2.;
    println!(
        "{} 个脉冲 · 最短 / 中位 / 最长 {:.2} / {:.2} / {:.2} ms",
        delays.len(),
        ms(delays[0]),
        median,
        ms(*delays.last().unwrap())
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}
