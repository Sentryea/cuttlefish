# 从终端控制正在播放的方案

在 Windows 的发布目录中运行 `./cuttlefish-cli.exe status`，即可看到引擎 PID、存档路径和各方案的运行状态。直接运行 `./cuttlefish-cli.exe` 会显示命令帮助。也可从桌面的 **关于 → 命令行** 复制带配置路径的命令。macOS 和 Linux 使用 `cuttlefish status`，macOS 安装包里的命令位于 `cuttlefish.app/Contents/MacOS/`。

```sh
cuttlefish profile start 1
cuttlefish watch
```

`profile start` 在需要时启动引擎；`watch` 持续输出 JSON 快照，按 Ctrl-C 只断开这次订阅。`profile stop 1` 只停一个方案。`engine stop` 会保存所有方案的停止状态、等待音频设备释放，然后结束引擎。

| 命令 | 用途 |
| --- | --- |
| `engine serve` / `engine start` | 前台运行 / 后台启动或连接 |
| `status --json` | 读取快照；引擎未运行时报告未连接，不开启设备 |
| `io list` / `plugins list` | 读取输入输出与应用 / 插件目录索引 |
| `request '<JSON>'` | 提交一个[协议请求](../../web/src/protocol.ts)，输出结果或以非零状态返回错误 |

### 存档决定连接到哪个引擎

桌面和 CLI 使用同一份 `--config` 即连接同一引擎。Unix 使用用户私有目录内的 socket，Windows 使用本地命名管道。启动器在持有启动锁后再次尝试连接，多个同时打开的客户端共用一个存档写入者；Windows 的后台启动器只把公告管道和 NUL 标准句柄传给引擎，CLI 的重定向输出会在命令完成时正常收到 EOF。引擎先锁定存档对应的运行位置，再读取存档或打开音频。

存档锁与系统端点的发布权是两件事。macOS 和 Linux 按用户限制发布；Windows 默认由 PortCls 驱动授予独占租约，USB 预览则用独立的发布者互斥锁和专用存档。只测试界面或实体设备时，使用独立 `--config` 并指定 `--no-virtual-devices`。

从 SoundRouter 换到 cuttlefish 时，先用旧版的 ⌘Q 或 `engine stop` 停止旧引擎，然后打开新版。二者沿用同一个本地连接和锁命名空间；单纯关窗不会换掉正在工作的音频引擎。

[`ipc.rs`](../../src/ipc.rs) 管理本机命名、锁、请求应答和订阅。[`Controller`](../../src/control/mod.rs) 对图和设备操作执行验证，先原子保存，再把新配置交给运行时。编辑应附上生成此编辑时的 `expected_revision`；冲突时读取新状态，重新判断操作。外部改写不被静默覆盖。协议端口的声道从 0 开始。

`source.add`（`device` 或 `application`）和 `monitor.add` 可以省略 `uid`，先放置待选节点。用 `device.select` 传入 `id`、`node` 和 `uid` 更换设备。系统设备使用 `io.list` 的 `inputs[].id` 或 `outputs[].id`。cuttlefish 虚拟设备使用 `virtual_devices[].io_uid`，同一 UID 可用于输入和输出。Windows 上，这个 UID 随存档保留，系统为对应的播放和录音端点各分配一个 WASAPI ID。变更后从返回状态读取节点 ID。`bus.add` 添加可选混音总线。创建节点时可带 `position: {x, y}`，一次撤销即可移除拖入的节点。

`io.list.application_capture_error` 返回已确认的平台限制，否则为 `null`。Windows build 低于 19041 时，桌面用这个字段在节点库、方案模板和应用选择器显示版本要求。`applications: []` 表示当前没有列出的应用。

Windows 应用混音使用 `io.applications` 刷新活动应用。`application.route` 接受 `id`、`node`、`output` 和 `expected_revision`，按同编号通道补齐接线，重复请求对已有接线无影响。`application.volume` 用稳定应用 `uid` 查询系统播放会话，并接受可选 `volume`（0–1）和 `muted` 两个写入字段。响应包含 `sessions`、`writable`、`volume`、`muted`。各会话值不一致时相应字段为 `null`。这是系统会话操作，方案增益仍使用 `node.update`。

`io.list` 返回 Windows 的 WASAPI 端点、可跟随默认设备的 UID 和高级接口能力。客户端按需轮询 `io.legacy` 或 `io.asio`，取得两方向的格式后再使用 `device.select`。`busy: true` 表示探测线程尚未完成。`io.legacy` 可传 `refresh: true`，`io.asio` 需要传已注册驱动的 `uid`。[音频接口](../../native/windows/README.md#高级音频接口)

`io.asio` 完成时附带 `channel_names: {input: string[], output: string[]}`，数组索引与零起始的驱动通道一致，各方向最多 32 项。空字符串表示没有名称，不删除或合并空名、重名通道。名称通过同版 SDK 的 `ASIOGetChannelInfo` 在 CPAL 保有当前驱动时读取；所有读取沿用 ASIO 设备锁，不在音频回调或状态轮询中调用驱动，也不另外创建驱动管理器。

探测和开流按驱动 UID 缓存名称；遥测 `streams[].asio_channels` 仅在当前节点绑定匹配时附带相同结构，停止或禁用节点后仍可用于接线。重新加载时保留已有标签，取得新快照后一次替换，避免开流期间闪回编号；驱动加载或名称查询失败时清空该驱动缓存并省略字段。缓存属于引擎进程，名称变化不写接线存档、不改变通道索引或修订号；重新启动引擎后由下一次探测或开流填充。

ASIO 流打开后先报告 `starting`，收到第一批音频帧后切换为 `running`。方案运行中，设备错误或停止交付帧将触发自动重试：间隔为 1、2、4、8、16 秒，之后保持 16 秒，稳定交付五秒后恢复默认间隔。已打开的 ASIO 流失效时，同一驱动的输入和输出一起释放再打开，以重新取得通道布局；其他驱动不受影响。等待期间保留错误和原有接线，暂停方案会停止重试。

订阅首帧带完整 `state`；其后配置未变时 `state` 为 `null`，`telemetry` 仍包含当前方案的波形包络、电平与流信息。`telemetry.node_levels` 按画布节点 ID 返回逐通道数字峰值。客户端掉线不停止音频。重连的第一帧重新提供状态和 PID。截图使用只读模型，不连接运行中的引擎，不打开流或写存档。

方案采样率通过 `profile.rate` 保存，运行中须先停止。媒体、网络、效果预设和插件参数同样走修订号协议；字段以 [protocol.ts](../../web/src/protocol.ts) 为准，使用例见[媒体](media.md)、[网络](network.md)和[插件](plugins.md)。`effect.parameters` 和插件扫描是异步读取，返回 `busy` 时继续轮询对应读取操作。`device.volume` 读写系统设备音量，独立于存档中的节点增益；只有显式带 `volume` 才写入系统。

`plugins.list` 还返回 `kind: "node"` 的五类声明式节点。用 `plugin.add` 加入方案，以返回的 `plugin:<实例 ID>` 进行接线、`plugin.parameter` 编辑、设备选择及节点移动或删除。参数绑定实际增益或效果字段，保存后才应用到音频；节点定义随方案保存，恢复不依赖扫描目录。协议和清单示例见[节点扩展](plugins.md#在五类节点库中注册节点)。

画布批量操作使用 `nodes.move`、`nodes.update` 和 `selection.remove`，在同一 `expected_revision` 下完成原子保存并记为单步撤销历史。RVC 实时变声节点通过 `effect.add`（`plugin_id: "builtin:rvc-voice-changer"`）添加，使用 `node.update` 的 `patch.voice_changer` 更新配置并支持 `effect.preset.*` 预设管理。本机引擎目录与内置模块开关保存在与 `Boards.ron` 相邻的 `engine-settings.json`，通过 `settings.status`、`settings.configure`（配置 `extensions_dir`／`recordings_dir`，传 `null` 恢复默认）和 `modules.configure` 读写，不改变 `Boards.ron` 修订号。

### 方案运行时间与延迟预算

`sync.telemetry.runtime` 在方案运行时返回 `{started_at_ms, elapsed_ms}`，停止时为 `null`。起点为 Unix epoch 毫秒，时长来自单调时钟。生命周期按方案 ID 与 `enabled` 维护：空图也计时，图编辑、增益变化和设备重开保留起点；停止再启动或引擎重启创建新起点。计时属于运行进程，不写入接线存档。

`sync.telemetry.latency` 的 `method` 固定为 `buffer-estimate`。它沿实际声道的输入→处理节点→输出计算软件缓冲预算，并行路径取最长，侧链不计入主信号路径。设备回调预算遇到更大块时立即上调，每满约 5 秒的音频帧按该窗口最大块更新，避免一次突发永久推高预算；ring 使用实时目标深度，其中已含 sinc 前瞻，不重复相加。处理节点使用固定算法样本延迟或原生插件当前声明，网络节点加入已知 jitter 缓冲和编码前瞻。只给采用定时调度的支路计入调度预算。图、协商格式、支路调度或效果延迟发生变化时，在读取快照的一侧重算预算，不在回调内遍历路径。

| 字段 | 含义 |
| --- | --- |
| `status` | `idle` 停止；`no-path` 没有输入到输出的通路；`warming-up` 等待流或回调；`partial` 存在缺失项；`estimated` 已取得全部软件预算。 |
| `total_ms` | 仅 `estimated` 时提供完整软件预算，其他状态为 `null`。 |
| `known_ms` | 已知小计最长路径的预算。`idle`／`no-path` 为 `null`。 |
| `input_ms / nodes_ms / output_ms / scheduling_ms` | 同一条路径的输入、节点、输出和调度分项，和为 `known_ms`。 |
| `path` | 该路径的稳定节点 ID；声明式节点映射为 `plugin:<ID>`，旧方案隐含虚拟输出为 `virtual-output:<设备ID>`。 |
| `unknowns` | 所有连通输出路径缺失的 `{node, reason}`，包括较短支路，防止漏报潜在更长的通路。 |
| `exclusions` | 此估算以外的硬件及系统队列、网络传输及远端设备、文件编解码及磁盘、效果尾音及频率相关相位。 |

`partial` 时界面显示「已知小计 + ?」，不将它当作整链路读数。真实设备内部延迟与实际往返时间仍用回环测量。图编辑的中间帧会校验报告对应的图与采样率，避免把旧的流索引映射到新节点。实现和覆盖见 [`audio/latency.rs`](../../src/audio/latency.rs) 与 [`runtime.rs`](../../src/runtime.rs)。

### 音频中断与恢复

- `sync.telemetry.clock`：主支路的 `mode`（`timer`、`capture`、`output`、`coasting`、`fallback`）、已混帧数和模式切换次数，另有支路数、混音线程最大间隔、耗时、迟到次数和跳过帧数。线程间隔达到两个调度周期算一次迟到，不能直接等同于可闻爆音。
- `streams[].diagnostics`：开流次数、可恢复的 `xruns`、警告、缓冲缺帧／覆盖／主动丢弃、水位、回调间隔和耗时。计数随同一端点的重开保留。`drift_ppm` 是当前重采样修正量，不是硬件晶振实测偏差。`callback_p999_us` 和 `clock.mix_p999_us` 取最近 1024 次回调或混音耗时的 P99.9，未满一个窗口为 `null`。
- 物理设备偶发 `Xrun` 且继续送帧时只计数；致命错误或持续无回调才进入恢复流程。同一 ASIO 驱动重开后，如果原先已知的已接输入通道名称不再匹配，相关通道先静音。核对设备和接线后停止并重新启动方案。空名或重名不证明物理设备身份，也不会自动合并声道。
- `streams[].usb` 单列 [Windows USB 桥接](virtual-devices.md#windowsusb-音频预览) 的队列与补零统计。停止后 `last_run` 保留最近一次的时钟、重开、异常和削波摘要，便于暂停后检查；不保存音频，不写进接线存档。旧引擎可能没有这些字段。

### 配置备份与文件夹交换

设置页和 CLI 通过 [`control/backup.rs`](../../src/control/backup.rs) 创建本地单文件 JSON 备份。默认目录为当前存档旁的 `Backups/`；用户可选绝对目录，包括 iCloud、Syncthing 管理的文件夹。目录中的文件只供列出和手动预览、恢复，引擎不会自动载入或应用外部文件。

JSON envelope 使用 `format: "cuttlefish.config-backup"`、`version: 1`，包含 UTC ISO 8601 `created_at`、构建时产品编号 `product_version`、`kind`（`manual`、`automatic`、`safety`）、完整的 `boards_ron` 和 `checksum`。校验值是 UTF-8 RON 内容的 `crc32:xxxxxxxx`。`excluded` 明示不包含插件二进制、音频文件、外观及系统快捷键；方案、虚拟设备、方案预设、效果预设、插件路径和媒体路径均保留。跨机复制后，缺失的设备、插件或音频文件仍需在目标机器重新选择。

| 请求 | 返回与行为 |
| --- | --- |
| `{"op":"backup.status"}` | `{directory,default_directory,automatic,keep,items,error}`。`items` 为 `{name,path,created_at,bytes}` 数组，按创建时间从新到旧，仅列出文件名、格式和内容校验均匹配本模块的普通备份文件。`error` 正常时为 `null`。 |
| `{"op":"backup.configure","directory":null,"automatic":true,"keep":20}` | 返回同一备份状态。`directory` 为绝对路径或 `null`（默认目录），`keep` 为 5–100。先通过实际写入探针，再原子保存旁置的 `backup-settings.json`；验证或保存失败则保留原设置。 |
| `{"op":"backup.create"}` | `{path,status}`；通过排他新建和唯一文件名保存当前已提交配置，保留已有文件。 |
| `{"op":"backup.inspect","path":"/absolute/path/backup.json"}` | `{token,created_at,product_version,profiles:[{name,nodes}],devices,presets,effect_presets,plugin_paths}`。完整校验 16 MiB 以内的 UTF-8 JSON envelope 或旧版 `Boards.ron`，沿用设备、图和 V1 迁移规则。原始 RON 的时间和产品编号为 `null`。`nodes` 包含总线（如有）、输入、输出、效果及声明式节点扩展。 |
| `{"op":"backup.restore","token":1,"expected_revision":42}` | 返回普通 `Status`，顶层增加 `safety_backup` 路径。先校验修订号和存档写锁，成功备份当前配置后保存候选，再更新模型、运行时与插件索引并清空撤销历史。修订号使用当前值加一。 |

除 `backup.restore` 外，这些操作均不改变 Boards 修订号。只读截图实例可查询状态和预览文件，不能修改设置、创建或恢复备份。每次成功预览只保留一个解析后的内存候选，更新预览会替换旧 token，失败预览也会使旧 token 失效。恢复读取该候选，源文件在预览后被修改、移走或删除不影响恢复；成功恢复会消耗 token。恢复失败可沿用该 token 重试。恢复后的全部方案停止，方案及预设内的录音输出节点关闭；虚拟设备 ID、设备 UID 和图结构保留。安全备份不受自动开关影响，失败会阻止恢复；保存失败保留原配置与音频运行状态。

自动备份默认为开启、保留 20 份。引擎按操作系统本地日历日，在每日首次有效配置更改前备份当时的已提交配置；备份的创建时间与文件名仍使用 UTC。首次建立存档、无效请求、无变化编辑及修订冲突不产生自动备份。成功日期随设置持久化，重启或更换备份目录不会在同日重复创建；备份已写入而设置保存失败时，也会从本模块生成的备份按本地日期找回标记。失败在当前进程当日不重复尝试，编辑仍按原保存契约继续，原因由 `backup.status.error` 返回；编辑本身保存失败时仍返回该编辑错误。自动保留策略仅删除超过 `keep` 的有效自动备份，手动和恢复前安全备份长期保留，其他文件与符号链接不参与清理。

业务回归使用独立 Sandbox，不发布系统端点：`cargo test --locked --no-default-features control::tests::backup`。保存事务与历史回归使用 `cargo test --locked --no-default-features control::tests`。

### 主输出时钟

默认「自动」保留原有的输入或定时调度。停止方案后可在「方案设置 → 主输出时钟」中选择本方案的播放设备（包括 WASAPI 或 ASIO；不含应用自有虚拟端点、录音文件及网络发送）。设备的实际回调驱动混音器补足这个输出队列；方案采样率不变，其他输入、输出仍用独立缓冲与自适应重采样。选定输出未开始回调或掉线时，其他路径自动恢复原调度；回调恢复后自动接回，丢弃暂停期间的旧输出。没有必要为了启用这个功能而改变 Windows 默认端点，也不会让两个独立音频设备共享硬件时钟。

协议：`profile.clock` 使用 `uid: string | null`，空值回到自动；状态报告 `output_clock`、`clock_outputs` 和 `sync.telemetry.output_clock_active`。选择按播放设备 UID 保存；临时不可用时保留选择。
