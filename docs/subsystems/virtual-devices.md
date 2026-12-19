# 虚拟设备

**播放应用 → 虚拟设备 → 画布输入**；**画布输出 → 虚拟设备 → 录音应用**。两个方向独立，创建端点并不会自动把播放声送进录音端。画布通过 `cuttlefish:virtual:<ID>` 保存逻辑设备；运行时只打开已发布且格式匹配的 `Target::Virtual`。普通系统设备通过 CPAL 打开。[设备页的操作步骤](../guide.md#给其他应用一个专用端点)

同一后端只用一个引擎发布端点。需要隔离界面或实体音频测试时，在备用 `--config` 存档上使用 `--no-virtual-devices`。回读应选择非系统默认、没有外部客户端占用的端点。

## macOS：Core Audio HAL

[`hal.cpp`](../../driver/macos/hal.cpp) 在系统中注册 **cuttlefish Virtual Audio**。公开端点用 `io.soundrouter.device.<ID>`，隐藏的引擎端点用 `io.soundrouter.engine.<ID>`。两端使用同一采样时基，各设备的双向环形缓冲独立。传输偏移是缓冲设置的两倍，只代表桥接的一段，不是应用监听的端到端延迟。

[`native/macos/core_audio.m`](../../native/macos/core_audio.m) 发布端点清单，同时核对名义采样率、双向流格式、输入延迟和 HAL 实际缓冲区大小。[`virtual_audio.rs`](../../native/macos/virtual_audio.rs) 回报每个端点的状态。不支持格式协商的早期 HAL 可以继续使用 48 kHz／512 帧；这项能力由驱动属性决定，不按文件名判断。修改格式会保留 UID 并重建 Core Audio 对象。已有客户端若持有旧对象，需要重新连接。无法应用的设置在设备页显示 Core Audio 诊断。

桌面从应用资源中打开系统安装器。不通过引擎协议提权，也不按端点显示名判断是否已安装。新版 `cuttlefish.driver` 保留旧 HAL 和端点的身份；旧版位置的检测、更新和卸载见 [macOS 驱动说明](../../driver/macos/README.md)。

## Linux：PipeWire

Linux 通过 [`native/linux/pipewire`](../../native/linux/pipewire.rs) 持有可命名的双向端点和桥接流。设备页切换用户配置目录中的 `pipewire-publishing.disabled`。默认启用；引擎在下次清单同步时释放或重建自己的端点客户端，不改系统服务、单个设备的发布设置或接线。会话要求和生命周期见 [PipeWire 参考](pipewire.md)。

## Windows：PortCls

默认的 PortCls 驱动通过控制设备发布多台双向端点。设备页先保存停用的新设备，用户可在首次发布前确定名称。驱动为两方向的拓扑引脚提供同一稳定名称 GUID，Windows 首次创建端点时读取对应名称。改名更新逻辑设备及 KS 引脚名称，保留画布绑定和 WASAPI ID。Windows 声音列表保留其已保存的显示名，可通过声音控制面板修改。构建与安装要求见 [Windows 驱动说明](../../driver/windows/README.md)。

Windows 发布器按根设备硬件 ID 和含逻辑 ID／方向的拓扑接口识别端点，不按显示名配对。确认归属后跟踪实际 WASAPI ID：即使旧拓扑已拆除，只要原端点仍为 ACTIVE，就不重复登记。正常关闭时先撤下本租约登记的设备，在独占句柄上等待系统确认端点离开 ACTIVE（最多等五秒后释放）。重开后，同一播放、录音端点对持续 ACTIVE 至少一秒才允许画布打开桥接。后续若一端消失，只将该设备退回检查状态，不中断其他设备。

每台设备的播放、录音环形缓冲与桥接线程独立。停用会撤下这对端点、保留绑定；删除使节点离线而保留原接线。进程异常终止时，驱动在独占句柄清理时撤下全部登记。

PortCls ABI 1 接受 48 kHz 双声道，桥接线程以 128、256 或 512 帧交换 PCM。修改桥接缓冲时重开对应设备的桥接流，保留系统端点。导入不兼容的格式时，设备页显示原因，可用 **使用 Windows 格式 → 应用设置** 调整。

Windows 方案的实时输入若全部来自自有虚拟设备，选一台已打开的设备提供混音时钟；没有播放应用时，桥接线程仍按块交付静音。该设备的输出由同一线程按相同帧数读取，沿用名义速率比，不再根据队列深度调整音高。另一台设备即使也报告 48 kHz，仍使用独立缓冲和漂移校正。停用定拍设备后，由仍在运行的同伴接替。

## Windows：USB 音频预览

非默认的 [USB Audio 2.0 实验后端](../../native/windows/uac2/README.md) 复用已签名的 USB/IP 总线与系统音频类驱动，播放与录音分别通过画布。设备页读取所连接引擎的 `status.windows_virtual_backend`，操作前重新核对状态。总线未安装时只启动内容匹配且 Authenticode 验证通过的原版安装器；已安装时切换用户配置目录中的 `uac2-publishing.disabled`，不改存档、不操作 PortCls，也不卸载共享总线。旧引擎未报告后端时需要先重启更新。

USB 预览支持 48 kHz 的 2／4／8 通道和 128／256／512／1024 帧桥接缓冲。改变宽度会撤下并重发对应 USB 设备，画布沿用逻辑 ID，并裁去变成越界的接线。单独改缓冲时保留设备的系统端点，重开引擎端的桥接流。

[`audio.rs`](../../native/windows/uac2/src/audio.rs) 为播放与录音方向分别维护 2048 帧队列。订阅变化、停流及传输过期时清理旧内容，上一代迟到的传输不得重新填入队列。[`driver_bridge.rs`](../../native/windows/driver_bridge.rs) 追赶前检查活动方向的可读帧和可写空位；不能整块交换时跳过多余追赶。

统计页的 USB 数据按方向显示。先核对引擎是否订阅、USB 客户端是否活动、是否完成预填，再看排队帧、迟到、追赶、补零和覆盖。首次预填记在 `prefill_frames`，不计入正常传输的 `zero_filled_frames`。没有客户端消费的空闲时间不能当作持续掉音；设备级 USB 计数也不能和各接线的掉帧数直接相加。
