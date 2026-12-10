# 与 Splitwave 1.5.1 的功能对照

对照固定在 [Splitwave 1.5.1，9964b826](https://github.com/Horuse/Splitwave/tree/9964b8267a93946d60adbd935558952078fd2c5a)，以其 README、模板目录、原生宿主和音频实现为依据。cuttlefish 保留独立引擎、共享 CLI、可选虚拟端点绑定和 Magpie 风格的工作区。下表区分相同用途、实现差异及仍缺少的能力。

本轮交付核心音频工作流。WebRTC 远程协作、插件原生编辑器和私有状态保存按已确认的范围留到后续版本；平台实机发布门槛分别记录。

| 能力 | cuttlefish 0.1.0000 | 差异与验收范围 |
| --- | --- | --- |
| 节点接线、混音与分流 | 按通道接线，任意支路，循环检查；64 步撤销／重做按方案独立保存于会话 | 空白画布从零节点、零接线开始。多个独立方案可并行运行 |
| 模板与预设 | 人声均衡、清理、默认静音、应用限幅、侧链避让、直播混音、立体声交换；命名方案和效果预设 | 应用效果预设保留接线、位置和旁通。模板新建后停止且不绑定端点 |
| 内置音频效果 | 增益、静音、左右平衡、图示 EQ、压缩、限幅、门、延迟、混响、饱和、去齿音、去点击、降噪；另有高通和参数 EQ | 降噪为自适应分频抑制，混响为算法混响；不等同于上游 DeepFilterNet 和 Freeverb 的算法及音色 |
| 分析节点 | 电平、峰值、RMS、EBU R128 LUFS、波形、2048 点 FFT | 每个节点显示处理后峰值与削波预警。分析器也可在无输出的支路工作；已用已知频率和幅度验证 |
| 文件播放 | WAV、FLAC、AIFF、MP3、Opus、AAC；暂停、跳转、循环 | 使用本机 ffmpeg/ffprobe；不捆绑工具链 |
| 录音 | 六类格式，WAV PCM16／24／float32，可选输出采样率 | WAV 与 AIFF24 支持显式追加；保留旧版及冲突时的新片段。[容器、追加与复验](subsystems/media.md) |
| 方案采样率 | 44,100–192,000 Hz，旧方案默认 44.1 kHz | 停止后修改；边界重采样。滤波频率、延迟及限幅前瞻按实际时钟验证 |
| VST3、CLAP、Audio Unit | VST3／CLAP 三平台宿主，macOS AUv2 `aufx`；单／双声道效果、公开参数编辑与重启恢复 | macOS 有原生样本与图内验证；Linux 加载过 VST3 ELF，Windows x64 已运行 CLAP／VST3 原生测试插件。尚不支持插件原生窗口、私有二进制状态、多总线和 MIDI |
| 系统与应用捕获 | macOS CATap，Linux PipeWire，Windows WASAPI／进程回环 | macOS 14.4+。Windows 应用捕获兼容门槛为 build 19041，实机结果见[验收记录](VERIFICATION.md)。Linux 系统音频需 PipeWire 桌面实机验收 |
| 虚拟设备 | macOS HAL、Linux PipeWire、Windows x64 PortCls 均提供可命名的双向端点 | Windows 和 macOS 从设备页安装、卸载自有驱动；Linux 直接启停当前用户的发布。端点配置独立于方案 |
| 系统设备音量／应用图标 | macOS 支持系统设备音量和应用图标。Windows 支持设备和应用会话音量 | Windows 应用列表使用通用图标。软件节点增益与系统音量分别控制 |
| 直连网络 | IPv4/IPv6 单播 UDP，PCM float32／int16、Opus | 支持 Splitwave direct-IP v1/v2；原生 libopus 独立对端互通及图内本地环回通过。WebRTC 房间、信令和远程协作仍缺少 |
| 延迟 | 单输入回调唤醒混音、独立设备漂移校正、按已连接声道估算最长路径的软件缓冲预算 | [预算](subsystems/engine.md#方案运行时间与延迟预算)不含硬件隐含队列，不是实际往返时间；实测值要对应具体设备和接线。插件延迟尚无自动补偿 |
| 桌面与运行模型 | Magpie 风格深色壳、白底黑图标、可拖侧栏、顶部导航、五类常驻节点库、Windows 应用混音、画布内参数编辑 | macOS 红钮隐藏窗口不停音，⌘Q 停音并退出；Windows 关闭窗口进入退出确认。CLI 与桌面连接同一引擎 |

原生插件崩溃仍可能终止同一引擎中的方案。当前参数快照可恢复宿主编辑的数值；需要插件私有状态的采样器或原生预设不能据此视为完整恢复。

复验入口和实际结果见[验收记录](VERIFICATION.md)、[平台支持](platforms.md)、[原生插件](subsystems/plugins.md)、[录音](subsystems/media.md)和[UDP 网络](subsystems/network.md)。
