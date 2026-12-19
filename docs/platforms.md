# 三平台路线

三个平台共用 Rust 引擎、V2 存档、命令协议及 React Flow 画布。Tauri 2 在 macOS 使用 WKWebView，Windows 使用 WebView2，Linux 使用 WebKitGTK 4.1。CLI 与引擎可以单独构建。CPAL 枚举并打开实体设备；系统虚拟端点、应用捕获和原生插件宿主由各平台实现。跨系统打开方案时，需要重新选择在目标系统找不到的实体设备。

| 平台 | 当前范围 | 下一步和发布门槛 |
| --- | --- | --- |
| macOS | Core Audio 实体 I/O、14.4+ 系统与应用 CATap、应用图标、系统设备音量；VST3、CLAP、AUv2。虚拟设备页安装、更新或卸载 `cuttlefish.driver`，保留旧端点 UID。 | Apple Silicon 已有音频和桌面[实测记录](VERIFICATION.md)。改名后的包单独做升级验收；Intel、睡眠唤醒和系统权限需对应实机覆盖。公开分发需 Developer ID 签名与公证。 |
| Linux | PipeWire 系统／应用捕获、可命名虚拟双向端点、用户级发布开关、热重连；CLAP 与 VST3 原生宿主。实体 I/O 由 CPAL 提供。 | PipeWire 适配层通过命令替身测试，VST3 在 Linux arm64 容器加载 ELF 并处理真实样本。仍需 PipeWire/WirePlumber 桌面会话验证实际量子、串音、系统音量和图标。 |
| Windows x64 | WASAPI 设备 I/O、系统混音与端点音量。方案支持逐应用采集、系统会话音量和重连；发行脚本默认包含 KS／MME，可选 ASIO。设备页管理自有 PortCls 双向端点，桌面支持 CLAP 与 VST3。 | Windows 10 build 19045 已实测应用隔离、共享采集、MME 回调和 Voicemeeter ASIO；KS 为稳定枚举，ASIO4ALL 已探测和建流但本机未交付帧。PortCls 对外发行需微软签名，并在正常安全策略下验证安装、更新、卸载。[验收数据](VERIFICATION.md) |
| Windows USB 音频预览 | 双击 EXE 默认打开旧预览存档，用原版 USB/IP 共享总线及系统音频类驱动代替 PortCls。支持 2／4／8 通道和 128／256／512／1024 帧桥接，只撤回本应用发布的设备。 | Secure Boot 来宾的多声道 WASAPI 独占双向回读通过；已保留双声道配置的共享混音仍为双声道。签名属于上游原包，实验 USB 标识不用于公开产品；实机首次安装和负载下的延迟、掉音另验。[预览条件与步骤](../native/windows/uac2/README.md) |

## 实施顺序

1. CI 配置覆盖三平台桌面构建、共用引擎、媒体与原生插件 fixture；本轮本机通过项见[验收记录](VERIFICATION.md)。
2. 在 Linux 桌面会话完成 [PipeWire 验收](subsystems/pipewire.md#复验)，核对双向、串音、有效格式和延迟；不能用容器中的插件 DSP 验证替代系统音频验收。
3. Windows 10 的[捕获隔离测试](../native/windows/README.md#验证)已通过，继续覆盖 Windows 11、目标 KS／ASIO4ALL 声卡及实机负载。内核驱动需使用微软签名包；USB 预览还需合法产品标识。
4. 原生插件编辑器、私有状态、延迟补偿和崩溃隔离分别推进；当前宿主保存公开参数，原生插件进程崩溃会影响同一引擎的方案。

## 在目标系统上构建

三个平台共享 `src/` 和 `web/`。系统目录、原生调用和相应的测试归 `native/<平台>/`；系统端点归 `driver/<平台>/`；发布入口归 `build/<平台>/`。在目标系统执行对应命令，产物位于 `dist/<产品编号>/<平台>/`。

| 平台 | 从仓库根目录运行 | 输出和运行环境 |
| --- | --- | --- |
| macOS | `bash build/macos/build.sh` | 构建机原生架构的 `cuttlefish.app` 内含 HAL 安装包和卸载包，另输出独立安装包 `cuttlefish Virtual Audio.pkg`。[载荷与兼容标识](../driver/macos/README.md) |
| Linux | `bash build/linux/build.sh` | 含前端资源的 `cuttlefish`；需要 WebKitGTK 4.1、ALSA 等系统库，构建依赖见 [CI](../.github/workflows/checks.yml) |
| Windows | `./build/windows/build.ps1`（PowerShell），回归用 `./build/windows/check.ps1` | `cuttlefish.exe` 需要 WebView2，`cuttlefish-cli.exe` 不需要。缺少 `VCRUNTIME140.dll` 时安装[微软 x64 Visual C++ 运行库](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist)。保留 `Driver/`。默认驱动目录不存在时开发构建会调用 WDK；正式包传 `-DriverPackage` 和 `-RequireSignedDriver`。[驱动构建与签名](../driver/windows/README.md) |
| Windows x64 USB 音频预览 | `./build/windows/build.ps1 -Uac2Installer <原版安装器路径>` | 与普通包共用 `windows/`，双击 `cuttlefish.exe`。复用原版 USB/IP 总线和 Windows 自带的 USB 音频驱动。包用于内部测试，实验 USB 标识还未取得公开分配。[安装与发布条件](../native/windows/uac2/README.md) |

Windows 两套打包命令默认发布到同一目录 `dist/<版本>/windows/`，新包校验后整体替换旧包。先正常退出旧版，勿将个人文件放入发布目录；如需隔离测试，显式指定 `-OutputDirectory`。两种包默认编译 KS／MME。加入 `-WithAsio` 可构建带 ASIO 的本地包，需要 ASIO SDK 和 libclang。[工具链和 SDK 许可](../native/windows/README.md#高级音频接口)

Windows 包内的 `build-manifest.json` 记录产品号、Git 提交与工作区是否有改动（无法读取时为 null）、驱动后端、桌面和 CLI 的 Cargo 功能开关、其余文件的 SHA-256 及打包检查项。构建前后提交号或修改状态不一致时停止发布。要复现源码，请从干净提交构建；有改动时清单不保存差异。打包检查不代表已实测设备或长时间播放。

无界面环境可直接运行 `cargo build --release --locked --no-default-features`。Windows、Linux 的构建入口生产本机可执行文件；虚拟驱动安装和平台签名分别在各自的发布门槛验收。

`node build/release-version.mjs` 核对 Cargo、npm 和锁文件的版本，并输出产品编号。比如产品编号 `0.1.0003` 对应的 Cargo、Tauri 和 npm 包版本为 `0.1.3`。Linux、Windows 打包时还核对 CLI 的 `--version`，Windows 额外核对可执行文件的 `ProductVersion`。

`tauri.conf.json` 不写 `version`：Tauri 会用它覆盖 Windows 资源里的产品编号，四位补丁号只能来自 `ProductVersion`。

macOS 打包后，运行 `bash build/macos/verify.sh` 检查应用、CLI、驱动、包标识及脚本。该命令只读取产物，不安装系统驱动。实际安装、旧收据升级、重复安装和卸载由[临时 macOS runner](../build/macos/test-driver-packages.sh)复验；包检查不能替代音频回读。
