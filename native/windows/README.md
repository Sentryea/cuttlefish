# Windows 音频输入

**系统混音**读取 Windows 默认播放端点。CPAL 0.18.2 对 WASAPI 播放设备调用 `build_input_stream` 会开启 loopback。输入沿用端点的实际采样率，向画布送双声道。单声道复制到左右，多声道取端点的前两路。

**应用音频**列出活动播放端点上的进程会话，按 PID 去重。选择器显示可执行文件名和 PID。节点保存 PID 与进程创建时间。进程重新启动后，重新选择新实例即可。系统声音会话、跨多个进程的共享会话以及引擎自身不列入选择器。

Windows build 20348 起提供进程回环。`Stream::application` 使用 `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`，只采集选中进程及其子进程。Windows 将音频转为 44.1 kHz 双声道 PCM，采集线程将每包转为 `f32`。应用播放到其他设备时也能采集。独立停止事件负责唤醒线程，`Drop` 等待线程释放音频客户端。实现对应微软的[应用回环示例](https://github.com/microsoft/Windows-classic-samples/tree/main/Samples/ApplicationLoopback)。

## 共享引擎接口

`virtual_audio.rs` 导出以下调用。根模块可通过 `#[path = "../native/windows/virtual_audio.rs"]` 引用。

- `system_capture_available() -> bool` 查询默认播放端点是否存在。`Stream::system(callback)` 和 `Stream::application(id, callback)` 均返回 `Result<(Stream, u32), String>`。数字是实际发送给引擎的采样率。回调参数为 `Some(&[f32])` 和 `None`，每帧按 L、R 交错排列。
- `applications() -> Vec<crate::virtual_audio::Application>` 中的 `id` 可直接传给 `source.add` 的 `uid`。`Stream::error()` 可在已有设备管理线程上查询进程退出和端点错误。WASAPI 系统回环在没有播放时可能暂停送包，健康检查应允许这种空闲状态。
- `device_volume(uid, input, request)` 按 CPAL UID 和端点方向定位 `IAudioEndpointVolume`。`None` 仅读取，`Some(0.0..=1.0)` 设置后回读实际值。查询不可用时返回 `Ok(None)`，设置失败返回 Windows 诊断。
- `cable_pair() -> Result<Option<CablePair>, String>` 只枚举已启用的端点。`render_uid` 对应播放设备 **CABLE Input**，往里送音频。`capture_uid` 对应录音设备 **CABLE Output**，从这里取音频。两者同时具有原版 `VB-Audio Virtual Cable` 标识且方向正确才返回。缺少一端返回 `None`，名称有歧义则提示手动选择。两端可以作为已有设备接线。

Windows target 使用现有 CPAL、`windows-core 0.62.2`、`windows 0.62.2` 和 `windows-version 0.1.7`。`windows` features 为 `Win32_Foundation`、`Win32_Media_Audio_Endpoints`、`Win32_Security`、`Win32_System_Com_StructuredStorage`、`Win32_System_Threading` 和 `Win32_System_Variant`。

## 验证

在仓库根目录运行 `cargo check --locked --no-default-features --target x86_64-pc-windows-msvc --tests`。普通单元测试覆盖单声道复制、跨块声道次序，以及越界或非有限音量值的拒绝。

从仓库根目录运行 `./build/windows/check.ps1`，执行引擎、命令行、媒体、CLAP 和 VST3 回归。让 `cargo`、`ffmpeg`、`ffprobe` 在 PATH 中可见。加 `-DriverPackage` 会调用 WDK 构建脚本并检查 unsigned x64 包的 SYS、INF、CAT；它不会安装驱动。加 `-Devices` 会枚举端点方向与音量，检查方向错误的写入请求被拒绝，并两次打开与释放默认播放端点的系统回环。空闲时回环可交付零帧。

```powershell
./build/windows/check.ps1 -Devices
```

在已加载 cuttlefish 自有驱动的隔离 Windows x64 来宾中，关闭其他 cuttlefish 引擎，再运行双设备验收。测试用临时存档发布两台设备，通过四个 WASAPI 端点发出和接收测试音，检查两路交叉接线、串音、改名、引擎重开、停用和移除。重开测试比较同一存档的接线和系统端点 ID。

```powershell
./build/windows/check.ps1 -VirtualDevices
```

来宾没有 Rust 工具链时，在构建机运行 `cargo test --locked --release --no-default-features --bin cuttlefish --no-run`，复制 Cargo 输出的测试可执行文件到装有 x64 VC++ 运行库的来宾。传入 `windows_virtual_devices_crossed_wasapi_and_lifecycle --ignored --nocapture --test-threads=1`，分别在首次发布、立即重开和重新启用后测量两条交叉线路，并在停用一台时用同伴原来的 WASAPI 流回读。目标音幅度须超过 0.025 FS，非目标频率和另一声道均须低于目标音幅度的 5%，每个 1 秒测量窗不得报告 WASAPI discontinuity。需要区分驱动与画布问题时，改用 `windows_virtual_devices_bridge_probe` 测试两台设备的独立 WASAPI ↔ 驱动 PCM 通路。

在 `./cuttlefish-cli.exe io list` 找到空闲、非默认的 WASAPI 播放端点后，传入完整设备 ID 复验双声道信号。探针在左、右声道播放 997、1301 Hz 的低电平音，报告协商格式、缓冲和串音。在已有接线从相同输出播放这组测试音时，改用 `--listen-loopback` 只回读混音，并以 20 ms 加窗测量幅度，容许引擎的时钟校正。

```powershell
cargo run --locked --no-default-features --example windows_probe -- --render-loopback '<设备 ID>'
```

在 build 20348 或更新的 Windows 上，从 `./cuttlefish-cli.exe io list` 取一个空闲、非默认的播放端点 ID。测试让两个进程各播放一个单边测试音，按 PID 分别读取 44.1 kHz 音频，检查另一声道峰值小于 0.001 FS，并检查过期进程身份和进程退出。

```powershell
./build/windows/check.ps1 -ProcessIsolation '<播放端点 ID>'
```
