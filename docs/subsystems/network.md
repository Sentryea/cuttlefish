# UDP 网络音频

## 在一台机器上配对

在接收方案添加**网络接收**，把它接到监听。在发送方案添加**网络发送**，把输入接到它。两端使用 `127.0.0.1:5004`、2 声道、48000 Hz，先启动接收方案，再启动发送方案。一个接收端口对应一个发送端。

发送端默认使用 32 位浮点 PCM，也可选 16 位整数 PCM。需要节省带宽时选 **Opus**。每声道默认 96 kbit/s，双声道的目标音频码率合计 192 kbit/s，另有封包开销。音乐使用「音乐 / 通用音频」，通话可选「语音」，要减少编解码器的前瞻延迟可选「低延迟」。三个用途都使用 48 kHz，每声道每 20 ms 发一包。

与 Splitwave 的直连 UDP 节点配对时，接收端会自动识别 Opus 和两种 PCM。接收 Opus 时将采样率设为 48000 Hz，接收 PCM 时使用发送端采样率。接收通道数决定可用输出，额外的发送通道会被忽略。Splitwave 的 WebRTC 协作节点使用独立协议。

在局域网配对时，接收端绑定自己的网卡 IP，发送端把该 IP 填为目标，两端使用相同端口。绑定 `0.0.0.0` 或 `::` 会监听对应地址族的所有网卡。直连 UDP 使用明文传输，适合受信任的本机与局域网。

## 设置与接入

`network::Settings` 同时用于存档、创建和编辑。`address` 在接收端表示绑定 IP，在发送端表示目标 IP。两端接受 IPv4/IPv6 字面值、端口 1–65535 和 1–32 声道。PCM 的采样率范围为 8000–192000 Hz。每个方案可独立设置 44.1–192 kHz 引擎采样率；共享 `open_callback_stream` 根据 `engine_rate` 和网络端点返回的采样率设置重采样比例。Opus 的网络采样率及回调始终为 48 kHz。[设置与端点线程](../../src/audio/network.rs)

以下请求创建一个双声道 Opus 发送节点。

```json
{"op":"network.add","expected_revision":12,"id":1,"direction":"send","settings":{"address":"127.0.0.1","port":5004,"channels":2,"sample_rate":48000,"codec":"opus","opus_bitrate_kbps":96,"opus_application":"audio"}}
```

`opus_bitrate_kbps` 是每声道的目标码率，范围为 6–510。`opus_application` 接受 `audio`、`voip` 和 `low-delay`。这两个可选字段只配置 Opus 发送器，省略时使用 `96` 和 `audio`。编辑用 `network.update`，传 `id`、`node`、`expected_revision` 和完整 `settings`，方向由已有节点决定。[节点库表单与画布内设置](../../web/src/NetworkNodes.tsx)

运行节点时调用 `network::try_open(&settings, direction, on_frames)`，成功返回 `(Stream, channels, sample_rate)`。接收回调得到 `Some(&[f32]), None`，发送回调得到 `None, Some(&mut [f32])`，均为交错声道。工作线程持有非阻塞 UDP socket，在回调外完成编解码。绑定失败和配置错误由 `try_open` 返回，运行时错误由 `Stream::error()` 提供。释放 `Stream` 会回收线程并释放端口。编解码器使用纯 Rust 依赖 `opus1`，当前锁定版本 0.3.0，构建需要 Rust 1.98 或更新版本。

网络线程按绝对截止时间推进。在 Windows 使用 Rust 的高分辨率 `thread::sleep`，避免 `park_timeout` 的系统粗粒度计时拉长接收回调；其他平台保留 `park_timeout`。调度落后超过一个周期时重新定拍，不突发补发延迟数据。这项改动不改变封包时长、起播余量或设备缓冲，也不构成端到端低延迟保证。

## 封包与播放

- 发送使用 Splitwave direct-IP v2。前 9 字节依次是 `0x82`、格式、零基声道、16 位大端序号和 32 位大端采样率。格式 `0` 和 `1` 的负载分别为单声道小端 float32、int16 PCM，每包最多 1200 字节。
- 格式 `2` 表示 Opus。v2 还使用 2 字节大端每声道码率（kbit/s）和 1 字节用途（`1` 语音、`2` 通用音频、`3` 低延迟）。12 字节头之后是一个标准单声道 Opus packet。接收也支持 v1 的 4 字节头，即格式、声道、大端序号，后面直接接音频负载。v1 隐含 48 kHz。解码时即使码率和用途未指定也能播放。
- 同一序号的所有声道属于同一段音频，65535 之后回到 0。发送器每次编码 960 个样本。接收按 Opus 负载中的时长播放，接受 48 kHz 下最长 20 ms 的单声道包。接收器在入队前校验包长、格式、采样率和声道，按序号在有界窗口中重排并去重。
- 起播余量约为 20 ms，至少两个包周期。播放到缺失位置时，PCM 对应声道补零，Opus 使用该声道自己的解码器历史进行丢包补偿。队列耗尽后仍拒绝已播放序号的迟到包；连续下一段音频沿用解码历史。更换格式、改变每包时长或超出窗口时重新缓冲。首个有效发送地址停发一秒后，其他来源可以接替。无数据时仍按配置速率提供静音。

[Splitwave 协议源](https://github.com/Horuse/Splitwave/blob/v1.5.1/src-tauri/src/audio/netaudio/packet.rs) · [Splitwave MIT 许可](../../src/audio/network/LICENSE.splitwave) · [opus1 许可](../../src/audio/network/LICENSE.opus1) · [封包](../../src/audio/network/packet.rs) · [单声道编解码](../../src/audio/network/opus.rs) · [按序播放](../../src/audio/network/playout.rs)

## 复验本机回环

```sh
cargo test --locked --no-default-features --bin cuttlefish audio::network::tests
```

常规测试使用 `127.0.0.1` 临时端口。PCM 回环在 44.1 kHz float32 和 48 kHz int16 下各检查至少 1400 帧连续信号。Opus 回环分别在三个声道送入 400、1000、1850 Hz，检查每个输出中本声道的音调及另外两道的串音。乱序、重复、序号回绕、单声道缺包和整包丢失另用按顺序解码的样本作逐点对照。队列耗尽测试检查迟到包拒收、连续段解码状态保留和显式重置后的重新起播。[信号测试](../../src/audio/network/tests.rs)

异常 UDP 测试向接收端发送空负载、截断扩展头、立体声负载、40 ms 超长帧、零帧、错误采样率、越界声道及超长数据报。要求回调继续交付静音、随后另一来源的合法 Opus 能立即播放，并在释放流后重新绑定同一端口。

本机已有 Python 3 和 libopus 时，可运行独立对端验收。如果 Python 无法按名称找到 libopus，先将 `OPUS_LIBRARY` 设为该动态库的绝对路径。

```sh
cargo test --locked --no-default-features --bin cuttlefish native_libopus_peer -- --ignored --nocapture
```

独立对端从真实 UDP socket 读取 v2，检查 12 字节包头，用原生 libopus 检查单声道、每包 960 个样本并解码验音。随后由 libopus 重新编码，倒序发送同一序号的三个声道，跨过序号回绕点，由 cuttlefish 接收端再次核对三个音调。所有轮次的 cuttlefish 发送帧长均为 20 ms；对端回送覆盖下列组合。[libopus 对端](../../src/audio/network/libopus_peer.py)

| 回送版本 | 编码用途 | 每声道码率 | 回送帧长 / 样本数 |
| --- | --- | --- | --- |
| v1 | 语音 | 16 kbit/s | 20 ms / 960 |
| v2 | 通用音频 | 64 kbit/s | 20 ms / 960 |
| v1 | 低延迟 | 64 kbit/s | 2.5 ms / 120 |
| v2 | 低延迟 | 64 kbit/s | 5 ms / 240 |
| v2 | 语音 | 24 kbit/s | 10 ms / 480 |

2026-12-06 在 macOS 上使用已有的 libopus 1.6.1 完成上述五组互通及网络异常测试。以下命令显式包含独立对端测试，结果为 14 项通过：

```sh
OPUS_LIBRARY=/opt/homebrew/opt/opus/lib/libopus.dylib \
  cargo test --locked --no-default-features --bin cuttlefish audio::network::tests -- --include-ignored --nocapture
```
