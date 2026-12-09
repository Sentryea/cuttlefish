//! Check channel identity on a dedicated, non-default WASAPI render endpoint.
//! Measure two low-level tones from this probe or from a running cuttlefish route.
#[cfg(windows)]
mod probe {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::{
        error::Error,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        },
        time::Duration,
    };

    const HZ: [f64; 2] = [997., 1301.];
    const LEVEL: f32 = 0.04;
    const USAGE: &str = "用法：windows_probe --render-loopback|--listen-loopback <设备 ID>\n从 io list 选择空闲、非默认的 WASAPI 播放端点。render 自行播放测试音，listen 检查接线中的左 997 Hz、右 1301 Hz 测试音。";

    fn tone_amplitudes(samples: &[f32], channels: usize, rate: u32, render: bool) -> [[f64; 2]; 2] {
        // A single exact-frequency projection works for our own oscillator. The
        // engine steers independent device clocks, so compare short, tapered
        // windows for a routed signal without requiring phase coherence for 1 s.
        let window = if render {
            rate as usize
        } else {
            rate as usize / 50
        };
        let weight = |n| {
            if render {
                1.0
            } else {
                0.5 - 0.5 * (std::f64::consts::TAU * n as f64 / window as f64).cos()
            }
        };
        let scale = 2.0 / (0..window).map(weight).sum::<f64>();
        let mut total = [[0.0; 2]; 2];
        let mut blocks = 0;
        for block in samples.chunks_exact(window * channels) {
            blocks += 1;
            for (tone, hz) in HZ.iter().enumerate() {
                let mut re = [0.0; 2];
                let mut im = [0.0; 2];
                for (n, frame) in block.chunks_exact(channels).enumerate() {
                    let phase = std::f64::consts::TAU * hz * n as f64 / f64::from(rate);
                    let (sin, cos) = phase.sin_cos();
                    let w = weight(n);
                    for ch in 0..2 {
                        re[ch] += f64::from(frame[ch]) * w * cos;
                        im[ch] += f64::from(frame[ch]) * w * sin;
                    }
                }
                for ch in 0..2 {
                    total[ch][tone] += (re[ch].hypot(im[ch]) * scale).powi(2);
                }
            }
        }
        total.map(|row| row.map(|power| (power / f64::from(blocks)).sqrt()))
    }

    pub fn run() -> Result<(), Box<dyn Error>> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
            println!("{USAGE}");
            return Ok(());
        }
        let [flag, uid] = args.as_slice() else {
            return Err(USAGE.into());
        };
        let render = match flag.as_str() {
            "--render-loopback" => true,
            "--listen-loopback" => false,
            _ => return Err(USAGE.into()),
        };
        let host = cpal::default_host();
        let id: cpal::DeviceId = uid.parse()?;
        if id.host() != cpal::HostId::Wasapi {
            return Err("需要 WASAPI 端点 ID。".into());
        }
        if host
            .default_output_device()
            .and_then(|d| d.id().ok())
            .as_ref()
            == Some(&id)
        {
            return Err("请选择非系统默认的播放端点。".into());
        }
        let device = host.device_by_id(&id).ok_or("指定端点已离线。")?;
        let description = device.description()?;
        if description.direction() != cpal::DeviceDirection::Output {
            return Err("需要播放端点；输入通过该端点的 WASAPI loopback 读取。".into());
        }
        let supported = device.default_output_config()?;
        if supported.channels() < 2 || supported.sample_format() != cpal::SampleFormat::F32 {
            return Err("探针需要至少双声道的 Float32 共享播放格式。".into());
        }
        let rate = supported.sample_rate();
        let channels = usize::from(supported.channels());
        let config = supported.config();
        let limit = rate as usize * channels;
        let samples = Arc::new(Mutex::new(Vec::<f32>::with_capacity(limit)));
        let capture = Arc::clone(&samples);
        let collecting = Arc::new(AtomicBool::new(false));
        let enabled = Arc::clone(&collecting);
        let (done, ready) = std::sync::mpsc::sync_channel(1);
        let (fail, failures) = std::sync::mpsc::channel();
        let input_fail = fail.clone();
        let mut reported = false;
        let reader = device.build_input_stream(
            config.clone(),
            move |data: &[f32], _| {
                if !enabled.load(Ordering::Acquire) || reported {
                    return;
                }
                let mut captured = capture.lock().unwrap();
                let count = data.len().min(limit - captured.len());
                captured.extend_from_slice(&data[..count]);
                if captured.len() == limit {
                    reported = true;
                    let _ = done.try_send(());
                }
            },
            move |e| {
                let _ = input_fail.send(e);
            },
            Some(Duration::from_secs(5)),
        )?;
        let writer = if render {
            let mut frame = 0u64;
            Some(device.build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    for output in data.chunks_exact_mut(channels) {
                        output.fill(0.);
                        for (ch, hz) in HZ.iter().enumerate() {
                            let phase = std::f64::consts::TAU * hz * frame as f64 / f64::from(rate);
                            output[ch] = phase.sin() as f32 * LEVEL;
                        }
                        frame = (frame + 1) % u64::from(rate);
                    }
                },
                move |e| {
                    let _ = fail.send(e);
                },
                Some(Duration::from_secs(5)),
            )?)
        } else {
            None
        };
        let input_buffer = reader.buffer_size()?;
        let output_buffer = writer
            .as_ref()
            .map(|stream| stream.buffer_size())
            .transpose()?;
        reader.play()?;
        if let Some(writer) = &writer {
            writer.play()?;
            std::thread::sleep(Duration::from_millis(300));
        }
        collecting.store(true, Ordering::Release);
        let result = ready.recv_timeout(Duration::from_secs(5));
        drop(writer);
        drop(reader);
        if let Ok(error) = failures.try_recv() {
            return Err(error.into());
        }
        result.map_err(|_| "WASAPI loopback 未在五秒内交付一秒音频。")?;
        let captured = samples.lock().unwrap();
        let amplitudes = tone_amplitudes(&captured, channels, rate, render);
        let extra_peak = captured
            .chunks_exact(channels)
            .flat_map(|f| f[2..].iter())
            .fold(0f32, |peak, sample| peak.max(sample.abs()));
        println!(
            "{}",
            serde_json::json!({
                "name":description.name(), "uid":uid, "sample_rate":rate, "channels":channels,
                "input_buffer_frames":input_buffer, "output_buffer_frames":output_buffer,
                "frames":rate, "tone_hz":HZ, "render_level":render.then_some(LEVEL),
                "amplitude_by_channel_and_tone":amplitudes, "other_channels_peak":extra_peak
            })
        );
        for ch in 0..2 {
            if amplitudes[ch][ch] < 0.001 || amplitudes[ch][1 - ch] > amplitudes[ch][ch] * 0.01 {
                return Err(format!(
                    "声道 {ch} 的测试音缺失或串音超过目标音的 1%。请检查端点静音、音量和已有路由。"
                )
                .into());
            }
        }
        if extra_peak > 0.001 {
            return Err("未使用的声道存在音频，请确认此端点空闲。".into());
        }
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    return probe::run();
    #[cfg(not(windows))]
    Err("此探针仅用于 Windows WASAPI。".into())
}
