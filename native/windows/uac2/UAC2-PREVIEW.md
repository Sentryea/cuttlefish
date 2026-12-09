# Windows x64 UAC2 预览包

此包供隔离测试使用，实验 USB VID/PID 未获分配。Windows 用第三方 USB/IP 总线连接虚拟设备，再由系统的 USB Audio 2.0 驱动提供音频端点。包内不含 cuttlefish PortCls 安装器。

双击 `Start-UAC2-Preview.cmd` 打开预览桌面。在同一发行目录可用 `.\Start-UAC2-Preview.cmd status --json` 查看预览引擎，用 `.\Start-UAC2-Preview.cmd engine stop` 停止它。启动器仅为子进程选择 UAC2，桌面与 CLI 共用 `%LOCALAPPDATA%\cuttlefish-uac2-preview\Boards.ron`，不读写默认接线存档。请使用这个入口，而不是直接双击 `cuttlefish.exe`。

## 第三方组件

- [usbip-win2 0.9.8.1](https://github.com/vadimgrn/usbip-win2/releases/tag/v.0.9.8.1)：`Driver/USBip-0.9.8.1-x64.exe` 是上游未修改的 x64 安装器，SHA-256 为 `38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a`。上游版权声明、BSD-2-Clause 条款及免责声明见 [LICENSE-usbip-win2.txt](LICENSE-usbip-win2.txt)。驱动签名属于上游原包，不是 cuttlefish 的驱动签名。
- [Virtual Cables](https://github.com/Tom56785/virtual-cables/tree/2e95bfc1e59d31d9d6942b0db7ac2f05627ae008)：cuttlefish 的 UAC2 实现使用了该版本的部分代码，MIT 条款见 [LICENSE-Virtual-Cables.txt](LICENSE-Virtual-Cables.txt)。

首次使用时，进入 **虚拟设备 → USB 音频实验后端 → 安装共享总线**，按系统安装器提示授权或重启。请保留同目录的 `Driver/`；安装器缺失、内容被替换或系统不信任签名时不会启动安装。日常使用无需管理员权限。**停用发布**只撤下自己的虚拟端点，保留接线与共享总线；**启用发布**按原 ID 恢复。设备行的开关只控制那一台设备。不要为了结束预览而卸载其他应用也在使用的总线。
