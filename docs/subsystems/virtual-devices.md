# 虚拟设备

[`driver/macos/hal.cpp`](../../driver/macos/hal.cpp) 是 Core Audio HAL 插件。公开端点用 `io.soundrouter.device.<ID>`，引擎端点用 `io.soundrouter.engine.<ID>`。每端点拥有独立的双向环形缓冲，两端使用同一采样时基。驱动以采样帧标记数据，传输偏移为缓冲设置的两倍。该偏移只代表桥接的一段，应用监听延迟还经过系统回调与混音缓冲。

画布在普通输入、输出节点中列出两种设备来源。系统设备通过 CPAL 打开。cuttlefish 虚拟设备在图中使用 `cuttlefish:virtual:<ID>`，由运行时解析成已发布且格式匹配的 `Target::Virtual`。输入读取应用的播放，输出将信号送给录音客户端。两个方向都复用原有驱动回调及缓冲设置。

[`native/macos/core_audio.m`](../../native/macos/core_audio.m) 发布端点清单，同时核对名义采样率、双向流格式、输入延迟和 HAL 实际缓冲区大小。[`virtual_audio.rs`](../../native/macos/virtual_audio.rs) 回报每个端点的状态。旧驱动可继续使用 48 kHz／512 帧。使用新版驱动时，格式修改保留 UID 并重建 Core Audio 对象。已有客户端若持有旧对象，需要重新连接。无法应用的设置在设备页显示 Core Audio 诊断。

同一时间只运行一个发布虚拟端点的实例。备用 `--config` 也连接同一个系统清单。需要隔离界面或实体音频测试时，在备用存档上使用 `--no-virtual-devices`。测试端点应为非系统默认并且没有外部客户端使用。

`cuttlefish Virtual Audio.pkg` 将驱动安装到 `/Library/Audio/Plug-Ins/HAL/SoundRouter.driver`，沿用 `io.soundrouter.driver`、安装收据 `io.soundrouter.virtualaudio` 和端点 UID。这样录音应用的设备绑定、旧驱动保存的清单和用户自定义的设备名都能保留。驱动和安装包使用产品编号 `0.1.0000`。HAL 独立维护单调递增的 `CFBundleVersion`，当前构建号为 `4`。

`bash driver/macos/test.sh` 验证桥接、并发设备、格式变化和旧清单。`bash native/macos/check.sh` 验证 Core Audio 属性、格式拒绝和缓冲回滚。安装后还需要核对公开和隐藏端点的实际缓冲、原生客户端重连、回读和控制中心设备列表。

Linux 通过 [`native/linux/pipewire`](../../native/linux/pipewire.rs) 持有可命名的双向端点和桥接流，具体工具、会话要求及生命周期见 [PipeWire 参考](pipewire.md)。Windows 仅[检测已有固定 VB-CABLE](../../native/windows/README.md)，设备页不会提供任意新建、重命名或安装操作。
