# Linux 虚拟端点

桌面和引擎可通过 CPAL 使用 ALSA 提供的设备。cuttlefish 0.1.0 不安装 Linux 驱动，虚拟设备页会报告当前平台不支持发布。

这里用于 PipeWire 的 source/sink 实现和端点测试。验收需要核对实际 channel map、graph quantum、重连和双向回读，见[平台路线](../../docs/platforms.md)。桌面二进制由 [build/linux](../../build/linux/build.sh) 构建。
