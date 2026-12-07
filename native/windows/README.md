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

共享入口接好后，在仓库根目录运行 `cargo check --locked --no-default-features --target x86_64-pc-windows-msvc --tests`。`layout.rs` 的测试覆盖线对方向、单边和重复匹配、单声道复制和跨块声道次序。

在 build 20348 或更新的 Windows 上，如果已经有一对空闲的原版 VB-CABLE，可单独运行以下实测。它启动两个独立的测试进程，各自在同一个指定的 CABLE Input 播放单边音，检查进程源中另一声道的峰值小于 0.001，同时检查过期 PID 的创建时间和进程退出。只有现有默认播放端点恰好就是这条线时，才会额外测系统混音中的两个声道。测试会输出实际采样率和峰值。

```powershell
cargo test --locked --no-default-features windows_cable_process_isolation -- --ignored --nocapture
```
