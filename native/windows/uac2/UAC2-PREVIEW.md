# Windows x64 UAC2 预览包

此包供隔离测试使用，实验 USB VID/PID 未获分配。Windows 用第三方 USB/IP 总线连接虚拟设备，再由系统的 USB Audio 2.0 驱动提供音频端点。包内不含 cuttlefish PortCls 安装器。

双击 `cuttlefish.exe` 打开预览桌面。用同目录的 `.\cuttlefish-cli.exe status --json` 查看引擎，用 `.\cuttlefish-cli.exe engine stop` 停止它。两个程序默认选择 USB 后端，并共用旧版预览启动脚本所用的 `%LOCALAPPDATA%\cuttlefish-uac2-preview\Boards.ron`。

在虚拟设备编辑区可选 2、4 或 8 通道，以及 128、256、512 或 1024 帧的桥接缓冲。设备以 48 kHz、24-bit PCM 发布。需要访问全部 4 或 8 个声道时，请在 DAW 中选择 WASAPI 独占。改变声道后，重新打开录音和播放应用选中的端点。

方案右侧的 **应用混音** 可以添加正在播放的应用、查看左右电平、调整方案增益和 Windows 会话音量。音频节点的常用设备列表使用 WASAPI。展开 **高级音频设备** 可选 KS 或 MME。带 `-WithAsio` 构建的本地包也可选择已安装的 64 位 ASIO 驱动，包括 ASIO4ALL。

ASIO4ALL 不提供新的系统虚拟端点，也不替代 USB/IP 总线或 PortCls。驱动控制面板需要启用空闲的设备；若节点报告驱动没有交付音频，检查设备是否被其他程序占用，再重启方案。KS 同样可能需要独占设备。桥接帧数不等于 Windows 客户端缓冲或实际往返延迟。

## 第三方组件

带 ASIO 支持的本地包附 `LICENSE-ASIO-SDK.txt`，保留构建时 SDK 的原始许可。公开分发前须确定适用的 Steinberg ASIO 协议或 GPLv3 及源码交付义务。包内不包含 ASIO4ALL 安装器。

- [usbip-win2 0.9.8.1](https://github.com/vadimgrn/usbip-win2/releases/tag/v.0.9.8.1)：`Driver/USBip-0.9.8.1-x64.exe` 是上游未修改的 x64 安装器，SHA-256 为 `38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a`。上游版权声明、BSD-2-Clause 条款及免责声明见 [LICENSE-usbip-win2.txt](LICENSE-usbip-win2.txt)。驱动签名属于上游原包，不是 cuttlefish 的驱动签名。
- [Virtual Cables](https://github.com/Tom56785/virtual-cables/tree/2e95bfc1e59d31d9d6942b0db7ac2f05627ae008)：cuttlefish 的 UAC2 实现使用了该版本的部分代码，MIT 条款见 [LICENSE-Virtual-Cables.txt](LICENSE-Virtual-Cables.txt)。
- KS 和 MME 通过 PortAudio 19.7.0 提供。版权声明、条款及免责声明见 [LICENSE-PortAudio.txt](LICENSE-PortAudio.txt)。
- 对外分发带 ASIO 宿主的构建须采用适用的 Steinberg ASIO 协议或 GPLv3 条款。[Steinberg 开发者资源](https://www.steinberg.net/developers/)

首次使用时，进入 **虚拟设备 → USB 音频实验后端 → 安装共享总线**，按系统安装器提示授权或重启。请保留同目录的 `Driver/`；安装器缺失、内容被替换或系统不信任签名时不会启动安装。日常使用无需管理员权限。**停用发布**只撤下自己的虚拟端点，保留接线与共享总线；**启用发布**按原 ID 恢复。设备行的开关只控制那一台设备。不要为了结束预览而卸载其他应用也在使用的总线。
