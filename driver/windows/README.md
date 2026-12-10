# Windows 虚拟端点

cuttlefish 的 PortCls 驱动为每台逻辑设备提供一对播放／录音端点，不更改系统默认设备。普通 WASAPI 输入输出与驱动安装无关。单独分发驱动时，使用 Windows 发行目录的 `cuttlefish-virtual-audio-0.1.0000-x64.zip`，完整解压后运行安装器。

本页适用于 **PortCls 普通包**。`windows-uac2-preview` 目录内的桌面使用已签名的上游共享总线，具体操作见[USB 音频预览指南](../../native/windows/uac2/README.md#使用预览包)。

## cuttlefish 自有驱动

适用于 Windows 10 build 19041 起的 x64 系统。安装一个根设备后，最多可同时发布 16 台独立双向逻辑设备。ABI 1 以 48 kHz 双声道工作，应用内的桥接缓冲可选 128、256 和 512 帧，默认 512 帧。要调整 Windows 播放或录音客户端的缓冲，请使用对应应用的设置。

### 安装已正式签名的包

以下步骤用于包含匹配的 `CuttlefishVirtualAudio.inf`、`.cat` 和 `.sys` 的**微软签名包**，不适用于仓库生成的未签名开发包。不要改动这三个文件。安装或更新需要管理员权限；之后桌面和 CLI 均以普通用户运行，不会自动安装或提权。

1. **首次安装**：保留发行目录中的 `Driver/`，打开桌面 **虚拟设备 → 安装驱动**。只有点击后，独立的安装器才会请求 Windows 管理员授权。它暂存本包，按硬件 ID 查找或创建唯一根设备并绑定；无需 WDK、DevCon、联网或手动添加过时硬件。也可以直接双击 `Driver/CuttlefishDriverSetup.exe`。
2. **更新驱动**：先让 cuttlefish 停止并退出，保留根设备，在管理员终端运行 `pnputil /add-driver .\CuttlefishVirtualAudio.inf /install`。Windows 按驱动排名选择包；检查设备属性中的实际驱动版本，按安装程序要求重启。不要重复运行 DevCon 的 `install`，也不要为改名而卸载根设备。
3. **发布与接线**：在 **虚拟设备 → 新建虚拟设备** 中命名，开启 **发布到系统** 并应用。播放应用选它的播放端点，画布的 **音频输入** 选这台设备；要送给录音应用，把信号接到这台设备的 **音频输出**，在录音应用选择它的录音端点。编辑、停用与删除都在设备页操作，不需要再安装驱动。[操作与名称规则](../../docs/guide.md#给其他应用一个专用端点)
4. **卸载**：结束使用虚拟端点的通话或录音，在 **虚拟设备 → 卸载驱动** 确认。仅移除本驱动的根设备和对应 OEM 包，不删除方案或改动其他音频设备。若 Windows 提示重启，重启后再检查。

### 构建与开发验证

在仓库根目录的 **x64 Visual Studio Developer PowerShell** 运行：

```powershell
./build/windows/build-driver.ps1
```

需要 MSVC x64 C++ 工具、Windows SDK 10.0.26100.0 和对应 WDK（已验证 10.0.26100.6584）。不在默认目录时用 `-MsvcRoot`、`-SdkRoot` 和 `-WdkRoot` 指定；支持解压的 x64 WDK NuGet 包。脚本下载固定 revision 的微软 SysVAD，也可用 `-SysvadRoot` 指向同一 revision 的 `audio/sysvad`。完成编译、InfVerif、Inf2Cat 后，未签名的 SYS、INF、CAT 和上游许可证位于 `dist/driver/windows/x64/`。然后运行 `./build/windows/build.ps1` 打包桌面、CLI 和 `Driver/` 安装器。该开发包不能用于普通用户安装。

开发时只在可回滚的隔离 x64 来宾内按[微软测试签名流程](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/test-signing-driver-packages)签署 CAT、信任来宾测试证书并启用测试签名。重启来宾后，用安装器和匹配的来宾测试签名 CAT 创建一个根设备，再运行[双设备 WASAPI 验收](../../native/windows/README.md#验证)。根设备应已启动、无问题代码；引擎通过独占控制接口核对 ABI 1。同一天重编可能产生相同的 INF 日期和版本；安装工具报告成功不代表已经换用新 SYS，可对照 DriverStore 中实际使用的 SYS 与开发包的 SHA-256。不要在用户机导入开发证书、打开测试签名或关闭 Secure Boot。

### 申请微软正式签名

给普通用户分发时走 Windows 硬件兼容性计划（WHCP）。[微软的签名选项](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/driver-signing-offerings)将无需 HLK 的 Attestation Signing 定位为测试用途。给安装器 EXE 签名也不能替代驱动签名。

个人项目需要由符合微软注册要求的发布者在 Partner Center 提交 PortCls 驱动。暂无发布者时，用户仍可使用 WASAPI、应用混音和兼容音频接口。USB 预览复用上游已签名的原版总线包。改动驱动包文件后，需要对新内容重新签名。Windows 在内核加载时执行签名校验，服务注册方式同样受此约束。[注册要求](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/hardware-program-register) · [驱动签名策略](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/kernel-mode-code-signing-requirements--windows-vista-and-later-)

1. **注册发布者**。用组织的 Microsoft Entra 全局管理员账号[注册 Windows Hardware Developer Program](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/hardware-program-register)，由获授权的法律联系人确认协议。先确认组织有无现成证书；没有再按[微软认可的 CA 名单及 EV 要求](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-reqs)申请。在 Partner Center 的 **Manage Certificates** 下载 `Signablefile.bin`，用组织证书签署后上传签过的文件，不上传私钥。提交时账号必须关联有效的 EV 证书。[证书绑定步骤](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-cert-manage)
2. **测试实际要发布的驱动**。为目标 Windows x64 版本选用[对应 HLK 和官方测试列表](https://learn.microsoft.com/en-us/windows-hardware/test/hlk/)。在独立测试机安装这一版驱动，确认 `ROOT\CuttlefishVirtualAudio` 已启动，用 cuttlefish 发布一台非默认虚拟设备，确认可见播放和录音端点。运行 HLK Studio 为该目标要求的测试。本地 `InfVerif /h`、`Inf2Cat /nocat` 和已有的音频回读都不产生认证结果。
3. **提交并取回签名**。测试通过后，在 HLK Studio 的 **Package → Add Driver Folder** 选择已测试的驱动文件夹，不要选包含桌面和安装器的发行目录。[生成并签署 `.hlkx`](https://learn.microsoft.com/en-us/windows-hardware/test/hlk/getstarted/step-8-create-a-submission-package)，使用已关联的提交证书；在 Partner Center 的 [Hardware → Submit new hardware](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/hardware-submission-create) 提交，选择实际验证过的系统和架构，不勾选测试签名。处理成功后下载 **Signed files**。普通 ZIP 和未签名 CAT 都不是正式提交包。
4. **验收发行包**。用下述命令重新打包，在保持正常驱动签名策略并开启 Secure Boot 的干净目标机上，从虚拟设备页验证首次安装和卸载，按上文的更新步骤另验原地更新。取得微软签名与推送到 Windows Update 是两项不同的操作。[实际验收记录](../../docs/VERIFICATION.md)

使用微软返回的完整包构建发行目录：`./build/windows/build.ps1 -DriverPackage <包目录> -RequireSignedDriver`。它按内核签名策略验证 INF、SYS 的目录签名，安装器内嵌固定 INF/SYS 并核对 CAT 的签名与内容。保留包中的 `LICENSE.sysvad.txt`。签署安装器本身时，在构建前设置 `CUTTLEFISH_SETUP_SIGNING_THUMBPRINT`，可用 `CUTTLEFISH_TIMESTAMP_URL` 指定时间戳服务。桌面只启动与本次构建匹配的安装器，不能在打包完成后再替换或重签它。
