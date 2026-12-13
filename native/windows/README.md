# Windows 音频输入

**系统混音**读取 Windows 默认播放端点。CPAL 0.18.2 对 WASAPI 播放设备调用 `build_input_stream` 会开启 loopback；格式从 `default_output_config` 读取，`default_input_config` 会拒绝播放端点。输入沿用端点的实际采样率，向画布送双声道。单声道复制到左右，多声道取端点的前两路。对应逻辑见 CPAL 0.18.2 的 [WASAPI 设备实现](https://github.com/RustAudio/cpal/blob/v0.18.2/src/host/wasapi/device.rs)。

默认播放端点改变时，CPAL 的 [WASAPI 流实现](https://github.com/RustAudio/cpal/blob/v0.18.2/src/host/wasapi/stream.rs) 报告 `StreamInvalidated`；没有可用替代端点时报告 `DeviceNotAvailable`。`Stream::error()` 将这类错误交给已有设备管理线程，关闭并重开流以读取新端点的格式。短暂无数据和 `Xrun` 不会触发重开。

**应用音频**通过 `IAudioSessionManager2` 枚举播放端点上的活动会话。打包应用用 AUMID，其他进程用大小写折叠后的完整可执行路径，各自生成 `wasapi-app:v1:<sha256>`。重启应用后，引擎按同一 UID 等待并接回新会话。旧 PID 节点和预设仅在能验证 PID 和创建时间且没有冲突时升级标识。原进程退出又缺少可验证记录时，在节点重选应用。[Windows 会话 API](https://learn.microsoft.com/en-us/windows/win32/api/audiopolicy/nn-audiopolicy-iaudiosessioncontrol2)

**系统播放音量**对所选应用的活跃 `ISimpleAudioVolume` 会话读写音量和静音。多会话音量或静音状态不一致时，UI 分别提示。方案增益经 `node.update` 写入配置，只调整图中的节点。Windows 的应用声音设置也可将应用送到 cuttlefish 的虚拟播放端点，再由画布读取。[逐应用混音](../../docs/guide.md#在-windows-接入一个应用的声音)

`Stream::application` 使用 `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK` 采集应用的进程树。同一树的后代由其祖先进程覆盖，多个独立根按时间位置混合。多个方案使用同一应用 UID 时，共用采集并各自接收 44.1 kHz 双声道 PCM。捕获根集合变化时流报告失效，由引擎按原 UID 重开。[微软应用回环示例](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/)

cuttlefish 沿用 OBS 的 **Windows 10 2004（build 19041）** 兼容门槛，实机验证版本为 **19045.7807**。微软 API 文档列出的最低 build 为 **20348**。[OBS 版本判断](https://github.com/obsproject/obs-studio/blob/master/plugins/win-wasapi/plugin-main.cpp) · [微软 API 文档](https://learn.microsoft.com/en-us/windows/win32/api/audioclientactivationparams/ns-audioclientactivationparams-audioclient_activation_params)

## 高级音频接口

| 界面 | 后端和用途 |
| --- | --- |
| WASAPI | Windows 普通播放和录音。跟随默认设备的节点会在默认端点变化时重开，固定节点继续绑定原端点。系统或应用回环也使用 WASAPI。 |
| KS | PortAudio WDM-KS 直接开流到内核流媒体接口，适合确实需要 KS 的外设。驱动可能只允许单一客户端。 |
| MME | PortAudio WinMM WaveIn／WaveOut，供旧设备兼容使用。 |
| ASIO | CPAL 使用系统已安装的 64 位 ASIO 驱动。一台引擎同时使用同一个 ASIO 驱动的输入和输出。驱动自行决定声道和缓冲，ASIO4ALL 可在自己的控制面板启用可用的 WDM 设备。 |

`build/windows/build.ps1` 为 Windows 包静态链接 PortAudio 19.7.0 的两个兼容后端。Cargo 开发构建按需添加 `windows-legacy-io`，离线时可将 `CUTTLEFISH_PORTAUDIO_ARCHIVE` 指向经脚本校验的源代码压缩包。设备标识基于端点或 KS 引脚身份。同名设备的枚举顺序变化时，存档仍按身份重新绑定。

本地测试 ASIO 时给打包脚本加 `-WithAsio`，设置 `CPAL_ASIO_DIR` 为解压的 Steinberg `ASIOSDK`，`LIBCLANG_PATH` 为 LLVM 的 `libclang.dll` 所在目录。脚本将这一版 SDK 的 `LICENSE.txt` 原样附为 `LICENSE-ASIO-SDK.txt`。用户已安装的驱动由程序读取，包内包含的是宿主支持，不捆绑 ASIO4ALL。公开分发含 ASIO SDK 的二进制前，按 Steinberg ASIO 协议或 GPLv3 确定许可及对应源码交付义务；附上许可文件不代表已取得发布授权。[SDK 与许可](https://www.steinberg.net/developers/) · [ASIO4ALL 设置](https://asio4all.org/)

ASIO4ALL 在用户态连接 ASIO 与 WDM 设备。某些设备只允许一个客户端，其他播放器或音频软件可能占用它。cuttlefish 等待首帧后显示已连接，只过滤 ASIO4ALL 开流后两秒内的第一次驱动重置通知。设备错误或无回调时自动重新连接，按 1 至 16 秒退避；同一驱动的输入和输出会共同释放，再从新流取得通道。等待期间显示错误、保留接线。驱动面板只启用需要的端点；若修改未触发重置或断流通知，再手动重启方案。ASIO4ALL 按宿主 EXE 路径保存设置。[设备设置步骤](../../docs/guide.md#在-windows-选择声卡接口)

[`asio_channels.cpp`](asio_channels.cpp) 只向已由 CPAL 加载的驱动查询 `ASIOGetChannelInfo`，与 asio-sys 链接同一份 SDK。探测时保有 CPAL 的枚举迭代器，开流时沿用现有租约和锁，避免为读取名称重复加载或卸载驱动。ANSI 名称转换为 UTF-8，空名保留其通道位置。节点显示的是驱动报告的名称，不从名称推断物理设备、可用状态或声道配对。名称缓存、方向及遥测契约见[引擎参考](../../docs/subsystems/engine.md)。构建这段适配使用 C++17，不增加运行时安装组件。

## 自有虚拟设备桥接

Windows 自有驱动的控制面是 `\\.\CuttlefishVirtualAudio`，ABI v1 负责发布、改名、停用、移除和每设备 PCM 交换。独占租约由 `native/windows/driver.rs` 持有。每个逻辑设备的 `driver_bridge` worker 以 48 kHz 双声道交换 PCM，可选 128、256 或 512 帧。实体设备列表根据硬件 ID 过滤自有端点，画布通过单独的虚拟设备分组接入。驱动开发包及可公开分发的签名要求见 [PortCls 驱动说明](../../driver/windows/README.md)。

## 共享引擎接口

`virtual_audio.rs` 导出以下调用。根模块可通过 `#[path = "../native/windows/virtual_audio.rs"]` 引用。

- `system_capture_available() -> bool` 查询默认播放端点是否存在。`Stream::system(callback)` 和 `Stream::application(id, callback)` 均返回 `Result<(Stream, u32), String>`。数字是实际发送给引擎的采样率。回调参数为 `Some(&[f32])` 和 `None`，每帧按 L、R 交错排列。
- `applications() -> Vec<crate::virtual_audio::Application>` 中的 `id` 可直接传给 `source.add` 的 `uid`。`Stream::error()` 可在已有设备管理线程上查询进程退出和端点错误。WASAPI 系统回环在没有播放时可能暂停送包，健康检查应允许这种空闲状态。
- `device_volume(uid, input, request)` 按 CPAL UID 和端点方向定位 `IAudioEndpointVolume`。`None` 仅读取，`Some(0.0..=1.0)` 设置后回读实际值。查询不可用时返回 `Ok(None)`，设置失败返回 Windows 诊断。

Windows target 使用 CPAL、`windows-core 0.62.2`、`windows 0.62.2` 和 `windows-version 0.1.7`。Windows API 的 features 见根目录 [Cargo.toml](../../Cargo.toml)。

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

在 build 19041 或更新的 Windows 上，从 `./cuttlefish-cli.exe io list` 取一个空闲、非默认的播放端点 ID。测试让两个独立应用各播放一个单边测试音，按应用 UID 读取 44.1 kHz 音频，检查另一声道峰值小于 0.001 FS。用例还会核对会话音量和静音的写入隔离、两个订阅共享同一采集、退出重开、同一进程树去重以及独立播放进程加入后的重连。

```powershell
./build/windows/check.ps1 -ProcessIsolation '<播放端点 ID>'
```
