# Linux 上的 PipeWire 音频

在 PipeWire 桌面会话中，系统混音输入监听默认播放设备，应用输入监听所选应用的播放流。虚拟设备在其他应用中提供一个播放设备和一个录音设备。引擎以桌面用户身份持有这些端点和音频流。

**虚拟设备 → 停用发布** 只撤下引擎持有的虚拟端点，不停止 PipeWire、系统混音或应用捕获。再次启用时按原清单重建端点，不更改接线。开关保存在用户配置目录中；启用发布不代表系统已经安装下列工具或启动了会话。

## 会话与工具

引擎需要能连接当前用户的 PipeWire 服务。系统混音还需要会话管理器（如 WirePlumber）发布 `default.audio.sink`，以及该输出设备的监听端口。后端从引擎的 `PATH` 查找命令。

| 工具 | 用途 |
| --- | --- |
| `pw-dump` | 读取默认设备、播放流、声道端口和现有连线 |
| `pw-cat` | 在标准输入或输出传送按帧交错的本机字节序 `f32` 样本 |
| `pw-link` | 按端口 ID 建立和调整引擎的音频连线 |
| `pw-loopback` | 加载 `libpipewire-module-loopback`，发布虚拟设备的两个方向 |

PipeWire 1.0.7 的 `pw-cat` 遇到文件名 `-` 时直接使用原始样本。提供 `--raw` 的版本显式选择该参数。运行时只需表中工具和对应的 PipeWire 模块，Python 3 用于命令替身测试。[pw-cat 1.0.7](https://github.com/PipeWire/pipewire/blob/1.0.7/src/tools/pw-cat.c) · [pw-cat 手册](https://docs.pipewire.org/page_man_pw-cat_1.html)

## 捕获哪个信号

- **系统混音**读取默认 `Audio/Sink` 的输出端口。切换默认播放设备后，下一次检查将监听线移到新设备。缺少默认输出或监听端口时返回诊断。
- **应用音频**按 `Stream/Output/Audio` 枚举有播放流的应用。存档使用 `application.id`，缺失时依次使用可执行文件名、应用名、节点名。每次打开都重新解析端口，同一应用的多个流并入同一录音节点。应用到扬声器的连线继续工作。
- 两种捕获都以 48 kHz 立体声交给引擎。单声道送两侧，FL/FR 保持原级别。对于常用环绕布局，中置以 −3 dB 送两侧，侧方与后方各以 −3 dB 送对应侧，LFE 从立体声折叠中省略。没有位置标记的多声道流取前两路。

`pw-cat --target 0` 关闭自动接线。图控制线程每两秒重新匹配端口，跟随应用新建的流、默认输出切换以及重新发布的端点。采样线程只在专属管道上收发 PCM。发生进程退出、管道中断或接线失败时，`Stream::error()` 提供诊断，供引擎的流重开逻辑使用。

## 一个虚拟设备，两条独立方向

| 外部应用的操作 | 经过的 PipeWire 节点 | 引擎入口 |
| --- | --- | --- |
| 向该设备播放 | `io.soundrouter.device.<id>.sink` → `io.soundrouter.engine.<id>.read` | `Stream::bridge(id, true, …)` 收到输入样本 |
| 从该设备录音 | `io.soundrouter.engine.<id>.write` → `io.soundrouter.device.<id>.source` | `Stream::bridge(id, false, …)` 填充输出样本 |

每一行由一个 `pw-loopback` 进程持有。公开节点使用设备名称和 `Audio/Sink`、`Audio/Source` 类别。引擎侧使用关闭自动接线的流节点。外部应用可按稳定的 `node.name` 选择设备。删除设备或释放 `Publisher` 时，子进程随即退出，PipeWire 回收其节点和连线。Linux 上的子进程还注册了父进程死亡信号。

虚拟设备支持 1–32 声道，采样率可选 44.1、48、96 kHz，缓冲请求可选 128、256、512、1024 帧。单声道为 MONO，双声道为 FL/FR，四声道为 FL/FR/RL/RR。八声道顺序为 FL/FR/FC/LFE/RL/RR/SL/SR，更多声道在其后使用 AUX0 起的编号。桥接严格按标签一一接线。`node.latency` 传递帧数与采样率之比，最终 graph quantum 由 PipeWire 调度。

共享入口由一个长驻驱动工作线程持有 `Publisher::default()`，每次清单变化或刷新调用 `sync_report(&[Device])`。只有四个节点、所属进程及对应声道端口都就绪才将设备报告为可用。重复同步保留健康进程。重配失败时回收半套端点，并尝试恢复旧配置。另一个发布者占用稳定名称时，报告名称冲突。[后端入口](../../native/linux/pipewire.rs) · [端点发布器](../../native/linux/pipewire/publisher.rs)

## 复验

```sh
cargo test --locked --no-default-features --test linux_pipewire pipewire_
```

这组测试把四条命令放在隔离的 `PATH` 中。在 macOS 上即可检查默认输出切换、应用旁路与多流相加、环绕声折叠、被切分的 PCM 帧以及四声道虚拟设备的双向回读。发布测试还检查进程复用、名称冲突、子进程故障、重配失败后的恢复和退出清理。[测试入口](../../tests/linux_pipewire.rs) · [命令替身](../../native/linux/tests/mock-pipewire.py)

Linux 实机验收需要同一 PipeWire/WirePlumber 会话。在非默认测试端点的两个方向分别播放带声道标记的脉冲，核对声道顺序、实际回读及串音。在 `pw-top` 记录运行中的 RATE、QUANT，再测端到端回读延迟。切换输出、重启播放应用和引擎，核对会话管理器的重连、音频恢复与进程退出后的节点回收。这些运行指标及硬件行为留待 Linux 主机测定。
