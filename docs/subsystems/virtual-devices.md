# 虚拟设备

[`driver/macos/hal.cpp`](../../driver/macos/hal.cpp) 是 Core Audio HAL 插件。公开端点用 `io.soundrouter.device.<ID>`，引擎端点用 `io.soundrouter.engine.<ID>`。每端点拥有独立的双向环形缓冲，两端使用同一采样时基。驱动以采样帧标记数据，传输偏移为缓冲设置的两倍。该偏移只代表桥接的一段，应用监听延迟还经过系统回调与混音缓冲。

画布在普通输入、输出节点中列出两种设备来源。系统设备通过 CPAL 打开。cuttlefish 虚拟设备在图中使用 `cuttlefish:virtual:<ID>`，由运行时解析成已发布且格式匹配的 `Target::Virtual`。输入读取应用的播放，输出将信号送给录音客户端。两个方向都复用原有驱动回调及缓冲设置。

[`native/macos/core_audio.m`](../../native/macos/core_audio.m) 发布端点清单，同时核对名义采样率、双向流格式、输入延迟和 HAL 实际缓冲区大小。[`virtual_audio.rs`](../../native/macos/virtual_audio.rs) 回报每个端点的状态。旧驱动可继续使用 48 kHz／512 帧。使用新版驱动时，格式修改保留 UID 并重建 Core Audio 对象。已有客户端若持有旧对象，需要重新连接。无法应用的设置在设备页显示 Core Audio 诊断。

同一时间只运行一个发布虚拟端点的实例。备用 `--config` 也连接同一个系统清单。需要隔离界面或实体音频测试时，在备用存档上使用 `--no-virtual-devices`。测试端点应为非系统默认并且没有外部客户端使用。

`cuttlefish Virtual Audio.pkg` 将驱动安装到 `/Library/Audio/Plug-Ins/HAL/SoundRouter.driver`，沿用 `io.soundrouter.driver`、安装收据 `io.soundrouter.virtualaudio` 和端点 UID。这样录音应用的设备绑定、旧驱动保存的清单和用户自定义的设备名都能保留。桌面从应用资源目录打开安装或卸载包；系统安装器负责授权。卸载包只处理启动卷上的这个 HAL，核对包标识后清理驱动与安装收据，保留用户配置。

驱动和安装包使用产品编号 `0.1.0000`。HAL 独立维护单调递增的 `CFBundleVersion`，当前构建号为 `4`。

`bash driver/macos/test.sh` 验证桥接、并发设备、格式变化和旧清单。`bash native/macos/check.sh` 验证 Core Audio 属性、格式拒绝和缓冲回滚。安装后还需要核对公开和隐藏端点的实际缓冲、原生客户端重连、回读和控制中心设备列表。

Linux 通过 [`native/linux/pipewire`](../../native/linux/pipewire.rs) 持有可命名的双向端点和桥接流。设备页切换用户配置目录中的 `pipewire-publishing.disabled`。默认启用；引擎在下次清单同步时释放或重建自己的端点客户端，不改系统服务、单个设备的发布设置或接线。会话要求和生命周期见 [PipeWire 参考](pipewire.md)。

Windows 的 PortCls 驱动通过控制设备发布多台双向端点。设备页先保存停用的新设备，用户可在首次发布前确定名称。驱动为两方向的拓扑引脚提供同一稳定名称 GUID，Windows 首次创建端点时读取对应名称。改名更新逻辑设备及 KS 引脚名称，保留画布绑定和 WASAPI ID。Windows 声音列表保留其已保存的显示名，可通过声音控制面板修改。构建与安装要求见 [Windows 驱动说明](../../driver/windows/README.md)。

Windows 发布器按根设备硬件 ID 和含逻辑 ID／方向的拓扑接口识别端点，不按显示名配对。确认归属后跟踪实际 WASAPI ID：即使旧拓扑已拆除，只要原端点仍为 ACTIVE，就不重复登记。正常关闭时先撤下本租约登记的设备，在独占句柄上等待系统确认端点离开 ACTIVE（最多等五秒后释放）。重开后，同一播放、录音端点对持续 ACTIVE 至少一秒才允许画布打开桥接。后续若一端消失，只将该设备退回检查状态，不中断其他设备。

每台设备的播放、录音环形缓冲与桥接线程独立。停用会撤下这对端点、保留绑定；删除使节点离线而保留原接线。进程异常终止时，驱动在独占句柄清理时撤下全部登记。

Windows 的 ABI 1 仅接受双声道、48 kHz、512 帧。导入或编辑不兼容的设备格式时，旧端点撤下，设备页报告错误；存档不会被自动改写。点击 **使用 Windows 格式 → 应用设置** 后才按同一逻辑 ID 重新发布。

Windows 另有非默认的 [USB Audio 2.0 实验后端](../../native/windows/uac2/README.md)：复用签名的 USB/IP 总线与系统音频类驱动，播放与录音分别通过画布，不在设备内部互连。设备页从实际连接引擎的 `status.windows_virtual_backend` 判断使用哪个后端，并在操作前重新核对预期安装状态。实验模式只允许启动预览包中内容匹配且 Authenticode 验证通过的原版总线安装器；已安装时，设备页改为切换用户配置目录中的 `uac2-publishing.disabled`。该开关不改变存档，不操作 PortCls 安装器，也不卸载共享总线；旧引擎未报告后端时需要先重启更新。macOS 和 Linux 的发布方式不变。

Windows 方案的实时输入若全部来自自有虚拟设备，选一台已打开的设备提供混音时钟；没有播放应用时，桥接线程仍按块交付静音。该设备的输出由同一线程按相同帧数读取，沿用名义速率比，不再根据队列深度调整音高。另一台设备即使也报告 48 kHz，仍使用独立缓冲和漂移校正。停用定拍设备后，由仍在运行的同伴接替。
