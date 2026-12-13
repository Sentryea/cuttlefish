# Windows USB Audio 2.0 实验后端

这个实验后端在用户态提供 USB 音频设备，无需加载自编内核代码。Windows 仍需要 [usbip-win2 0.9.8.1 x64](https://github.com/vadimgrn/usbip-win2/releases/tag/v.0.9.8.1) 提供虚拟 USB 总线，再用[系统自带的 usbaudio2.sys](https://learn.microsoft.com/windows-hardware/drivers/audio/usb-2-0-audio-drivers) 提供 WASAPI 端点。总线签名只属于上游原版驱动；[cuttlefish 自有 PortCls 驱动](../../../driver/windows/README.md)需单独取得微软签名。

预览桌面和 CLI 通过 `windows-uac2-preview` 构建特性默认选择 UAC2，沿用旧预览启动脚本的 `%LOCALAPPDATA%\cuttlefish-uac2-preview\Boards.ron`。常规构建默认选 PortCls。开发测试也可用 `CUTTLEFISH_WINDOWS_BACKEND=uac2` 启动新的引擎，或用 `--config` 指定备用存档。`--no-virtual-devices` 适合只测试界面和实体声卡。

## 使用预览包

运行 `build/windows/build.ps1 -Uac2Installer <原版安装器路径>` 组装预览包。默认替换 `dist/<版本>/windows/` 中的上一份 Windows 包（也包括普通包），存档目录不变。在 Windows x64 测试环境中解压整个目录，双击 **cuttlefish.exe**，进入 **虚拟设备 → USB 音频实验后端**。如果旧版正在运行，先从旧窗口正常退出，再打开更新后的预览版。`-OutputDirectory` 可指定新的打包目录，兼容旧参数名 `-PreviewOutputDirectory`。两种 Windows 包默认包含 KS／MME；需要测试 ASIO 时加 `-WithAsio`，工具链和 SDK 许可见[高级音频接口](../README.md#高级音频接口)。

- **安装共享总线**：桌面核对包内原版安装器的长度、固定 SHA-256 及 Windows 签名信任，然后打开系统授权。可取消；如果提示重启，请重启后再检测。应用不安装根证书，也不改变签名策略。已有其他版本或安装不完整时，不覆盖它。
- **停用发布／启用发布**：只改变当前用户的发布开关。停用撤下 cuttlefish 的全部 USB 音频端点，保留逐设备开关、接线、其他应用的导入及共享总线；重新启用后按原 ID 发布。单独停用某台设备仍用该行的开关。日常操作不需要管理员令牌。
- **共享总线不是本应用的私有驱动**。确实要删除它时，先确认没有其他软件使用，再从 Windows 的「已安装的应用」运行上游卸载器。普通 PortCls 包不包含该组件。

## 信号与身份

- 每个已启用的逻辑设备导出一台 UAC2 USB 设备，播放和录音各有一个同步等时端点。USB 格式为 48 kHz、24-bit 小端 PCM。双声道用全速 USB，4、8 通道用高速 USB。桥接缓冲可选 128、256、512 或 1024 帧，默认双声道和 512 帧。这项设置控制引擎的交换块大小。Windows 和 DAW 各自管理客户端缓冲。
- 只调整桥接帧数时，已发布的 USB 设备及 WASAPI ID 保持有效。通道数变化会撤回该设备，待旧端点消失并确认新端点格式后恢复桥接。应用通道设置后，请在 DAW 中重新打开端点。
- 在保留过双声道设置的 Windows 10 来宾中，Windows 的共享混音仍为双声道。多通道回读使用 DAW 可选的 WASAPI 独占模式，格式为 48 kHz、24-bit PCM。
- 两个独立的队列分别处理「应用播放 → 画布输入」和「画布输出 → 应用录音」，各保留至多 2048 帧。缺数据时填零，溢出时丢最旧的整帧。画布接线控制播放到录音的路由，音量和静音按方向应用。
- TCP 只监听 IPv4 环回的临时端口。设备列表不公开导出；每次发布使用随机导入地址，只接受一个客户端。撤回或关闭仅中断该实例的连接，不按显示名或数字端口解绑，也不卸载总线。
- 画布继续使用原逻辑 ID。USB 序列号为 `CF-UAC2-<16 位十六进制 ID>`，不使用临时端口或名称做持久身份。实验 VID/PID `FFFF:C7F0` **未获分配，不得作为公开产品标识**。从 PortCls 切到 USB 属于不同系统设备，旧 WASAPI 绑定不能据此迁移。

## 在隔离 Windows 中复测

1. 使用可还原的 x64 来宾，保持 Secure Boot、正常内核签名策略；不要在宿主机安装。上游版本锁定为 0.9.8.1，其原始 x64 安装器 SHA-256 为 `38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a`。核对两套 CAT 和 INF/SYS 的 `signtool verify /kp`，在来宾中以管理员权限安装**未修改**的上游包。检查 PnP 控制器工作状态，不能仅凭安装器退出码判断。
2. 在来宾的 PowerShell 进程设置 `$env:CUTTLEFISH_WINDOWS_BACKEND = 'uac2'`；使用独立的 `--config` 启动新引擎。引擎调用指定版本的客户端，不请求提升整台引擎的权限。只有本机 IMPORT 连接和同一 USB 设备祖先下的播放、录音端点均就绪，设备才可接入画布。导入权限错误或系统枚举失败应显示原因，不能回退到成对同名的其他设备。
3. 普通 CI 运行 `cargo test --locked --manifest-path native/windows/uac2/Cargo.toml` 和根 `cargo test --locked`。前者走真实环回协议但不安装驱动，不代表 WASAPI 系统验收。生成来宾用的引擎测试程序：`cargo test --locked --release --no-default-features --bin cuttlefish --no-run`。
4. 将该测试程序和 [来宾验收脚本](../../../build/windows/test-uac2-guest.ps1) 放入专用 Q35 来宾（测试机名 `CF-UAC2-QA`）。安装阶段接受管理员授权；日常发布验收从**非提升的 PowerShell** 运行脚本，`-TestBinary` 指向程序。脚本记录当前令牌并核对 Secure Boot、内核签名策略与控制器状态。`-Phase Audio` 检查两台设备的交叉路由、串音、丢帧、回调往返延迟及生命周期；`-Phase Before -Run <新名字>` 保存配置和原始 WASAPI ID。重启**来宾 Windows**，在同一 Windows 用户下用同一名字运行 `-Phase After`；同一次开机或只重启引擎不算通过。加 `-Serial` 会把结果同时发往 COM1，输出保存在 `%LOCALAPPDATA%\CuttlefishUAC2QA`。
5. 桌面安装管理测试用 `cargo test --locked --release --features windows-desktop --bin cuttlefish --no-run` 构建测试程序。用已有 Before 记录运行 `-Phase Publishing`：以非提升令牌切换设备页的真实管理后端，检查两对 WASAPI ID、原存档及同一总线上独立导入的一台设备。测完退出实验实例，不删除共享总线。

在来宾的普通 PowerShell 中运行以下测试。它检查 4、8 通道的 WASAPI 独占回读、逐声道路由、四种桥接帧数，以及调整桥接帧数时的现有音频流和端点 ID。

```powershell
$env:CUTTLEFISH_WINDOWS_BACKEND = 'uac2'
$env:XDG_CONFIG_HOME = Join-Path $env:LOCALAPPDATA "CuttlefishUAC2QA\formats-$PID\prefs"
.\cuttlefish-tests.exe windows_uac2_multichannel_wasapi --ignored --nocapture --test-threads=1
```

## 来源与发布条件

UAC2 描述符、类控制、USB/IP 编解码、帧时钟与定时事件适配自 [Virtual Cables 的固定版本](https://github.com/Tom56785/virtual-cables/tree/2e95bfc1e59d31d9d6942b0db7ac2f05627ae008)，见 [MIT 许可证](LICENSE-Virtual-Cables.txt)。本实现没有引入上游应用、下载器、后台服务或它的音频直通。普通 Windows 包不附 USB/IP；独立预览包附原版二进制及 [BSD 许可证](LICENSE-usbip-win2.txt)，见[随包说明](UAC2-PREVIEW.md)。

面向普通用户发布之前，需要合法的 USB 产品标识，并在受支持的 Windows 实机上验证首次安装、权限取消和实际负载下的延迟与掉音。来宾验证的范围及数据见[验收记录](../../../docs/VERIFICATION.md)。
