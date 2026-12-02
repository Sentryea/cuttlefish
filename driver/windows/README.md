# Windows 虚拟端点

桌面和引擎通过 CPAL 使用 WASAPI 设备。cuttlefish 0.1.0 不安装 Windows 音频驱动；WebView2 桌面和 CLI 使用[同一个可执行文件](../../build/windows/build.ps1)。

这里用于将来的系统端点、驱动部署及恢复测试。驱动签名、更新原有端点时保留默认设备，以及卸载后的恢复是 Windows 端点交付条件，见[平台路线](../../docs/platforms.md)。
