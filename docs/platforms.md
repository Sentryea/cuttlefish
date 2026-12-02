# 三平台路线

三个平台共用 Rust 引擎、V2 存档、命令协议及 React Flow 画布。Tauri 2 在 macOS 使用 WKWebView，Windows 使用 WebView2，Linux 使用 WebKitGTK 4.1。CLI 与引擎可以单独构建。CPAL 枚举并打开实体设备；系统虚拟端点、应用捕获和原生插件宿主由各平台实现。跨系统打开方案时，需要重新选择在目标系统找不到的实体设备。

| 平台 | 当前范围 | 下一步和发布门槛 |
| --- | --- | --- |
| macOS | Core Audio 输入、监听和应用捕获。HAL 虚拟输入输出。原生 VST3 DSP。 | 在 Apple 芯片和 Intel 上完成系统驱动兼容、端点格式和重连、控制中心、睡眠唤醒与权限验收。分发包需签名和公证。 |
| Linux | 共用界面、路由、统计、扩展与 VST3 扫描纳入构建矩阵。 | 优先验证 PipeWire。通过原生音频图创建带稳定应用属性的 source/sink，对接 channel map 与 graph quantum，检测实际生效格式。用 WirePlumber 验证重连与自动切换，再支持原生架构对应的 VST3 主机。 |
| Windows | 共用界面、路由、统计、扩展与 VST3 扫描纳入构建矩阵。 | 先完成 WASAPI 端点和明确的环回来源，再选有签名与恢复路径的系统虚拟音频设备方案。验证更新、卸载、设备默认值与应用重连，再分别交付 x64 和 arm64。 |

## 实施顺序

1. 用三平台构建矩阵护住存档、效果与路由的共用部分。系统设备各自进行可选择的实机试验。
2. 先落地 Linux PipeWire 虚拟设备，对照 macOS 同一组双向、串音、有效格式和延迟条件。
3. 确定 Windows 驱动签名与安装渠道后再交付系统端点。应用捕获和插件宿主分别验证，避免将不同系统的限制写成统一的设置值。
4. 完善宿主的状态保存、参数/编辑器、延迟补偿和运行隔离，每项能力以实际可用的音频布局和代表性插件作为发布条件。

## 在目标系统上构建

三个平台共享 `src/` 和 `web/`。系统目录、原生调用和相应的测试归 `native/<平台>/`；系统端点归 `driver/<平台>/`；发布入口归 `build/<平台>/`。命令在目标系统执行，产物放在 `dist/<版本>/<平台>/`。

| 平台 | 从仓库根目录运行 | 输出和运行环境 |
| --- | --- | --- |
| macOS | `bash build/macos/build.sh` | `cuttlefish.app`、`cuttlefish Virtual Audio.pkg`，构建机原生架构 |
| Linux | `bash build/linux/build.sh` | 含前端资源的 `cuttlefish`；需要 WebKitGTK 4.1、ALSA 等系统库，构建依赖见 [CI](../.github/workflows/checks.yml) |
| Windows | `./build/windows/build.ps1`（PowerShell） | 含前端资源的 `cuttlefish.exe`；需要 WebView2 Runtime，构建使用 MSVC |

无界面环境可直接运行 `cargo build --release --locked --no-default-features`。Windows、Linux 的构建入口生产本机可执行文件；虚拟驱动安装和平台签名分别在各自的发布门槛验收。

macOS 打包后，运行 `bash build/macos/verify.sh` 对照 CLI、应用、安装收据与驱动的版本，检查实际载荷的签名和安装路径。该检查不安装驱动。
