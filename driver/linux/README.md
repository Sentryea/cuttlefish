# Linux 虚拟端点

cuttlefish 通过用户会话里的 `pw-loopback` 发布播放与录音设备。引擎持有进程，在设备停用或引擎退出时释放端点。系统混音和按应用捕获使用同一 PipeWire 图。

工具要求、双向信号路径和实机验收步骤见 [PipeWire 子系统](../../docs/subsystems/pipewire.md)。桌面二进制由 [Linux 构建脚本](../../build/linux/build.sh) 生成。
