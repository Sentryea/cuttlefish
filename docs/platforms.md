# 三平台路线

三个平台共用 Rust 引擎、V2 存档、命令协议及 React Flow 画布。Tauri 2 在 macOS 使用 WKWebView，Windows 使用 WebView2，Linux 使用 WebKitGTK 4.1。CLI 与引擎可以单独构建。CPAL 枚举并打开实体设备；系统虚拟端点、应用捕获和原生插件宿主由各平台实现。跨系统打开方案时，需要重新选择在目标系统找不到的实体设备。

| 平台 | 当前范围 | 下一步和发布门槛 |
| --- | --- | --- |
| macOS | Core Audio 实体 I/O、14.4+ 系统与应用 CATap、应用图标、HAL 虚拟端点和系统设备音量。VST3、CLAP、AUv2 DSP 与参数保存。 | 本机 arm64 已验收；Intel、睡眠唤醒和系统权限仍需对应实机覆盖。公开分发需 Developer ID 签名与公证。 |
| Linux | PipeWire 系统／应用捕获、可命名虚拟双向端点、热重连；CLAP 与 VST3 原生宿主。实体 I/O 由 CPAL 提供。 | PipeWire 适配层通过命令替身测试，VST3 在 Linux arm64 容器加载 ELF 并处理真实样本。仍需 PipeWire/WirePlumber 桌面会话验证实际量子、串音、系统音量和图标。 |
| Windows | WASAPI 系统混音、build 20348+ 进程树回环、设备音量、已安装固定 VB-CABLE 检测；CLAP 与 VST3 宿主。 | x64 MSVC target check 通过；需 Windows 实机验证捕获隔离、插件 DLL 运行和设备恢复。应用不安装 VB-CABLE，不创建任意名称的 Windows 虚拟设备。 |

## 实施顺序

1. CI 配置覆盖三平台桌面构建、共用引擎、媒体与原生插件 fixture；本轮本机通过项见[验收记录](VERIFICATION.md)。
2. 在 Linux 桌面会话完成 [PipeWire 验收](subsystems/pipewire.md#复验)，核对双向、串音、有效格式和延迟；不能用容器中的插件 DSP 验证替代系统音频验收。
3. 在 Windows 实机执行[捕获隔离测试](../native/windows/README.md#验证)。固定 VB-CABLE 由用户依照供应商许可安装，应用使用现有端点。
4. 原生插件编辑器、私有状态、延迟补偿和崩溃隔离分别推进；当前宿主保存公开参数，原生插件进程崩溃会影响同一引擎的方案。

## 在目标系统上构建

三个平台共享 `src/` 和 `web/`。系统目录、原生调用和相应的测试归 `native/<平台>/`；系统端点归 `driver/<平台>/`；发布入口归 `build/<平台>/`。在目标系统执行对应命令，产物位于 `dist/0.1.0000/<平台>/`。

| 平台 | 从仓库根目录运行 | 输出和运行环境 |
| --- | --- | --- |
| macOS | `bash build/macos/build.sh` | `cuttlefish.app`、`cuttlefish Virtual Audio.pkg`，构建机原生架构 |
| Linux | `bash build/linux/build.sh` | 含前端资源的 `cuttlefish`；需要 WebKitGTK 4.1、ALSA 等系统库，构建依赖见 [CI](../.github/workflows/checks.yml) |
| Windows | `./build/windows/build.ps1`（PowerShell） | 含前端资源的 `cuttlefish.exe`；需要 WebView2 Runtime，构建使用 MSVC |

无界面环境可直接运行 `cargo build --release --locked --no-default-features`。Windows、Linux 的构建入口生产本机可执行文件；虚拟驱动安装和平台签名分别在各自的发布门槛验收。

`node build/release-version.mjs` 核对 npm 包和锁文件的版本，并输出产品编号 `0.1.0000`。Cargo、Tauri 的包元数据和 npm 使用等价的 SemVer `0.1.0`。Linux、Windows 打包时还核对 CLI 的 `--version`，Windows 额外核对可执行文件的 `ProductVersion`。

`tauri.conf.json` 不写 `version`：Tauri 会用它覆盖 Windows 资源里的产品编号，四位补丁号只能来自 `ProductVersion`。

macOS 打包后，运行 `bash build/macos/verify.sh` 对照 CLI、应用、安装收据与驱动的产品编号，并检查应用和驱动各自的构建号、签名及 HAL 安装路径。校验直接读取安装包载荷。
