# Windows 虚拟端点

桌面和引擎通过 CPAL 使用 WASAPI 设备。cuttlefish 检测已经安装且方向完整的原版 VB-CABLE：向 **CABLE Input** 播放，再由目标应用选择 **CABLE Output** 录音。应用不安装 Windows 音频驱动。WebView2 桌面和 CLI 使用[同一个可执行文件](../../build/windows/build.ps1)。

这是一对固定端点，不能在此创建任意名称、通道与格式的 Windows 设备。[检测和方向规则](../../native/windows/README.md)位于平台适配层。今后若加入安装管理，驱动签名、供应商许可、原默认设备和卸载恢复需单独验收，见[平台路线](../../docs/platforms.md)。
