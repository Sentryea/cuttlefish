# SoundRouter 的机制说明

这份文件保存 Loopback 的路由规则、参考图测量和 SoundRouter 初版的实现。下文的源码名和实现状态对应原型；当前画布、效果与设备格式见 [子系统参考](../subsystems/README.md)。函数和地址来自当时对本机 Loopback 二进制的静态分析。§8 保存初版的截图对照。当前用法和测量条件见 [README](../../README.md) 和 [验收记录](soundrouter-verification.md)。估计值见 [mechanics.json](../mechanics.json)。

---

## 1. 通道自动映射（来自原版二进制）

三个函数都在 `LBDevice` 上，签名都是"给我一个设备，我替你把线接好"。

### 1.1 采集设备 → 输出通道组

`-[LBDevice _autoMapChannelsForSource:]` @ `0x100020480`
调用者：`-[LBDevice addNewSource:]` @ `0x1000200c4`（把一个采集设备加进设备时）。

接收者是输出通道组，参数是采集设备，所以线的方向是**采集通道 → 总线通道**。

- **单通道设备是唯一的特例**：它同时接到总线的**第 1、2 两个通道**（左、右），
  也就是一台单声道麦克风会把同样的信号喂给立体声总线的两侧。
  证据：`0x10002055c` 处 `cmp x27, #1` 走特殊分支，随后分别对
  `self.channels[0]` 与 `self.channels[1]` 建线，两条线的 `sourceUID` 都是同一个采集通道。
- **多通道设备按序号一一对应**：总线通道 `i` ← 采集通道 `i`，接到两个通道数中较小的
  那个为止，多出来的采集通道不接线。
  证据：总线通道数 ≥ 3 时按通道的 `number` 减一当下标
  （`0x10002035c`：`sub x27, x0, #1`，`cmp x27, x23` / `b.hs` 跳过越界的）；
  总线通道数 < 3 时是固定两条线，总线 0 ← 采集 0、总线 1 ← 采集 1（`0x1000207fc` 起）。
- 两条路径都**不循环**：早先按"取模回绕"理解是错的，通道多了不会被折叠。

### 1.2 输出通道组 → 监视设备

`-[LBDevice _autoMapChannelsForMonitor:]` @ `0x10002010c`
调用者：`-[LBDevice makeNewMonitor:]` @ `0x100020b08`。

接收者是输出通道组，参数是监视设备，所以线的方向是**总线通道 → 监视通道**。

- 监视通道 `i` ← 总线通道 `i`，接到 `min(总线通道数, 监视设备通道数)` 为止。
  证据：`0x10002016c` 处 `cmp x23, x0` 之后 `csel x27, x23, x0, lo` 取小的那个。
- 这一侧**没有单通道特例**：单声道的播放设备也只接到总线第 1 个通道。

### 1.3 输出设备自带的 Pass-Thru

`-[LBDevice _autoMapChannelsForOutputGroup:]` @ `0x100020264`
调用者：`-[LBDevice makeNewOutputGroup:]` @ `0x100020964`（新建输出通道组时）。

接收者是设备，参数是输出通道组。

- 设备自带的 `sourcePassThru`（面板上的 Pass-Thru 源）的第 `i` 个通道 → 总线里
  `number` 为 `i+1` 的通道；Pass-Thru 通道数用完就停。
  证据：`0x1000202a8` 取 `self.sourcePassThru`，`0x10002035c` 减一取下标，
  `cmp x27, x23` / `b.hs` 跳过越界的通道。
- 参考图里 Pass-Thru 磁贴的第 1、2 行各有一根线接到总线，与这条规则一致。

### 1.4 通道数从哪来

- `-[LBAudioDevice channelCount]` @ `0x100003050`：一个真实音频设备的通道数。
- `-[LBTile channelCount]` @ `0x10001aa14`：一个磁贴（一个设备在面板上的一格）显示几个通道。

### 1.5 本项目的实现

实现见 `src/model.rs`。

- `auto_map_source(i)`：按 1.1 给第 `i` 个采集设备接线（单通道 → 总线前两个通道；
  多通道 → 按序号一一对应，截断到较小者）。
- `auto_map_monitor(i)`：按 1.2 给第 `i` 个监视设备接线（按序号一一对应，截断到较小者）。
- `set_out_channels(n)`：通道减少时丢掉对应的线；增加时只自动映射新增通道，保留其余手动接线。
- Pass-Thru 逐通道映射。驱动把其他应用写到本板公开输出的音频交给 Pass-Thru（见 §7）。

---

## 2. 连线规则（来自原版二进制）

| 规则 | 原版位置 | 本项目 |
| --- | --- | --- |
| 同一对 (来源, 目标) 之间只允许一条线 | `-[LBWireView _wireExistsThatIsnt:withSourceUID:andTargetUID:]` @ `0x1000263ac` | `Model::has_wire()` |
| 线按列分组、组内按来源排序 | `-[LBDevice sortWires:column:bias:]` @ `0x100024498`，`-[LBDevice _sortWiresBySources:]` @ `0x100024080`，`-[LBDevice _sortWires:by:source:]` @ `0x100023edc` | `src/ui.rs` 的 `draw_wires()` 按来源顺序绘制 |
| 线的种类 | 采集设备 → 输出通道组 → 监视设备（两段） | `model::Endpoint` 的四种端点 |

线的颜色：接在**开启**的采集设备上的线是高亮的青色，其余是灰的
（`theme::WIRE_LIVE` / `theme::WIRE_DIM`，颜色取自参考图测量）。

---

## 3. 原版二进制里的常数

| 常数 | 值 | 地址 |
| --- | --- | --- |
| `kLBMaximumRecentApplications` | 10 | `0x1000434a8` |
| `LBDeviceVersion` | 3 | `0x100043490` |
| `LBModelListVersion` | 3 | `0x100043478` |

三个值均以 32 位无符号整数读取。

---

## 4. 采样率与缓冲区

对原版二进制字符串搜索 `48000|44100|512|2048|SampleRate|BufferSize` 时只命中了属性名。

所以默认采样率取 **44.1 kHz**：这是本人给的答案，同时也是 CoreAudio 的常见默认值，
在 `mechanics.json` 里标为 `estimated: true`。

- 实体设备的格式标签显示各自的采样率与通道数，虚拟端点固定为 48 kHz。
- `src/audio.rs` 的 `ENGINE_RATE = 44_100.0`，每个设备在进总线前都被重采样到
  这个速率；重采样器是 256 抽头、256 相位、窗参数 6.76 的 Kaiser 滤波器
  （`mechanics.json` 里的 `resampler_taps` / `resampler_phases` /
  `resampler_window`）。

运行时这两个数会被打印出来（§8.2 的 `settings:` 一行），可以直接和表里的
`engine_sample_rate`、`buffer_headroom` 对照。

设备缓冲使用 cpal/Core Audio 的系统默认值。引擎的每级弹性缓冲以实际回调的最大数据块为基准，
再加上重采样前瞻和 8 ms 调度余量（`buffer_headroom`）。

---

## 5. 音量与静音

- 音量范围 0…1；界面显示为 0…100 %。
- 首次启动时自动添加的监听是 **80%**（参考图读数）；手动添加的磁贴以 100% 起步。
- 采集、接线板和监听增益由各自的音量与静音状态决定，随 `audio::Plan` 更新。
- 设备开关（磁贴右上角的 On/Off）决定这条链路上有没有信号。

---

## 6. 界面的几何（对参考图逐像素测量）

这里的几何数据来自 [Loopback 参考图的像素测量](reference-measurements.md)。SoundRouter 初版用 1206 × 618 逻辑点作为接线板内容区，macOS 标题栏位于内容区上方。

窗口 1206 × 618，侧栏 268 宽。三列磁贴：

| 名称 | 左边缘 x | 宽度 |
| --- | --- | --- |
| Sources | 286 | 202 |
| Output Channels | 635 | 202 |
| Monitors | 985 | 202 |

| 名称 | 值 |
| --- | --- |
| 磁贴顶部行 | 122 |
| Sources 列三格的顶部 | 122 / 270 / 470（第二格带 25 px 的横幅，所以第三格被压低） |
| 标题栏高度 | 29（123…151） |
| 标题栏下的分隔线 | 152 |
| 通道行行距 | 20 |
| Options 行高度 | 25 |
| 采集设备磁贴正文高度 | `max(20 × 通道数 + 18, 70)` |
| 设备缺失横幅 | 高 25，贴在磁贴正文的上沿 |
| 输出磁贴正文高度 | `20 × 通道数 + 21` |
| 监视磁贴正文高度 | `20 × 通道数 + 18`（展开 Options 时再多 54） |
| 面板底边 | 572（分隔线画在 572 这一行） |
| 设备列表底边 | 572（同一条基线，颜色更暗） |
| 侧栏与面板之间的竖线 | x = 268，y 2…613 |
| 滚动条滑块 | x 1194…1198，y 118…462 |
| 通道行中线 | 第一行 173，往后每行 +20 |
| 电平表宽 | 采集 71 / 输出 64 / 监视 79 |
| 插孔圆心 | 采集 +185、输出组输入 +17、输出组输出 +185、监视 +17 |
| 插孔半径 | 4（实心圆盘，直径 8） |

图标：

| 名称 | 值 |
| --- | --- |
| 采集设备圆盘半径 | 21（磁贴上），14（侧栏） |
| 圆盘中心 | 磁贴：正文垂直居中，左边缘 +34.5；侧栏：(27.5, 卡片顶 + 46.5) |
| 麦克风头部 | 12 × 23 的圆角矩形，圆心在盘心上方 6.5 |
| 麦克风托架 | 半径 11 的弧，从 15° 到 165°，线宽 2.8 |
| 麦克风支架与底座 | 竖线 3 宽，底座 12 × 4 |

系统音频（Pass-Thru）的图标，画在第三个采集格的圆盘位置，圆心 (320.5, 535.5)：

| 名称 | 值 |
| --- | --- |
| 红色的环 | 外半径 19、内半径 13（环宽 6），167° … 460°，左下开口 |
| 青色的环 | 内半径 5、外半径 11（环宽 6），163° … 460° |
| 横杆 | y +5 … +11，向左到 x −17，左端半径 3 的圆头 |
| 弯钩 | 半径 8.25 的四分之一圆，线宽 6.5，0° … 90° |
| 短脚 | x −11 … −5、y +13.5 … +20.5，底端圆头 |

角度按屏幕坐标算（0° 是右边，90° 是下边）。

### 6.1 字号与文字位置

| 文字 | 字号 | 位置 |
| --- | --- | --- |
| 列标题下的说明（"2 Devices, Pass-Thru"） | 11 | x 286，y 94 |
| 磁贴标题 | 15（放不下时等比缩到 11） | 磁贴左边 + 11，标题栏中线 |
| 侧栏音量百分比 | 12 | 右边缘 x 259 |
| "New Virtual Device" | 13.8 | x 35，y 593 |
| "Hide Monitors" | 12 | x 1103，y 593.5（眼睛图标在 x 1089.5，16 × 12） |
| 右上角的 "Trial Mode" 徽章 | 11.4（粗体） | x 1112，y 8.5 |

徽章本身：底板 x 1087 … 1173、y 1 … 19，圆角半径 6，颜色 (53, 182, 182)；
里面的警告三角顶点 (1098.6, 3.3)、底边 y 13.7，颜色 (255, 201, 0)；
三角里的感叹号是黑色但只有约 55 % 的份量（黄色从底下透上来）。

磁贴标题只有 133 px 的宽度可用（左边留 11，右边是设备开关）：名字长了就按比例
缩小字号，最小 11 px（`ui.rs` 的 `text_fitted`）。

字体：参考图里的字形是 Helvetica 一类。把参考图的 "100%" 放大 14 倍逐笔比对，
本项目用的 Arial 在字形和宽度上只差 1…2 px，所以直接用系统字体，不去提取原版的字库。

颜色取自参考图，对应 `src/theme.rs`。

| 名称 | RGB |
| --- | --- |
| 面板底色 | (21, 26, 26) |
| 侧栏/磁贴底色 | (30, 35, 37) |
| 侧栏与面板之间的竖线 | (23, 27, 28) |
| 设备列表底边 | (20, 20, 20) |
| 面板底边 | (47, 51, 52) |
| 磁贴标题栏 | (73, 83, 85) |
| 磁贴内分隔线 | (44, 51, 53) |
| 选中卡片 | (26, 72, 72) |
| 设备图标灰 | (133, 133, 133) |
| 亮连线（开启的设备） | (53, 182, 182) |
| 暗连线（关闭的设备） | (122, 136, 141) |
| 电平表内芯 / 软边 | (73, 83, 85) / (67, 75, 78) |
| 插孔中心 / 边缘 | (76, 82, 83) / (89, 99, 101) |

---

## 7. 路由是怎么真正实现的

每块开启的板对应一个公开的 Core Audio 设备和一个隐藏的内部端点。两条路径使用独立缓冲：

- 其他应用写入**公开输出** → 驱动 → 内部输入 → SoundRouter 的 Pass-Thru。
- SoundRouter 混音 → 内部输出 → 驱动 → **公开输入** → 其他应用录音。

HAL 插件位于 `driver/`，两个方向使用 48 kHz 交错 Float32。`native/` 发布设备清单、连接内部端点，
并通过 macOS 14.4+ 的进程音频 tap 采集应用声音。`src/audio.rs` 使用 cpal 0.18 打开实体输入和监听；
每块板的 `audio::Plan` 一次提交信号源、输出与接线。监听端的增益只影响监听，板的主增益同时影响监听与公开输入。

---

## 8. 运行时的对照（参考图 ↔ 本项目）

这里记录**初版**的设备、Pass-Thru 状态、回调帧数和像素测量。初版渲染时的数值可与 [Loopback 参考图的测量值](reference-measurements.md)对照。

| 项目 | 参考图 | 本项目 | |
| --- | --- | --- | --- |
| 窗口尺寸 | 1206 × 618 | 1206 × 618 | 一致 |
| 侧栏宽度 | 268 | 268 | 一致 |
| 侧栏/面板竖线 | x 268，y 2…613，(23,27,28) | 同行同色 | 一致 |
| 面板底边 | y 572，(47,51,52) | 同 | 一致 |
| 设备列表底边 | y 572，(20,20,20) | 同 | 一致 |
| 磁贴标题栏 | y 123…151 | 同 | 一致 |
| 磁贴分隔线 | y 152 | 同 | 一致 |
| 滚动条 | x 1194…1198，y 118…462 | x 1194…1198，y 118…462 | 一致 |
| 电平表宽 | 71 / 64 / 79 | 同 | 一致 |
| 插孔圆心 x | 471 / 652 / 820 / 1002 | 同 | 一致 |
| 单通道麦克风 → 立体声总线 | 两根线（左、右各一） | 两根线 | 一致（§1.1） |
| 立体声总线 → 双通道耳机 | 两根线 | 两根线 | 一致（§1.2） |
| 监视设备默认音量 | 80 % | 80 % | 一致 |
| 亮/暗连线颜色 | (53,182,182) / (122,136,141) | 同 | 一致 |
| Sources 列的格数 | 3 格 | 3 格 | 一致 |
| Sources 列第二格 | "Steinberg UR22C"，4 通道，带 25 px 的"设备缺失"横幅，正文 124 px | "Loopback Audio"，2 通道，没有横幅，正文 70 px | 两张截图使用不同的第二格设备 |
| Sources 列三格的顶部 | 122 / 270 / 471 | 122 / 270 / 419 | 差 52 px（第二格矮 54 px） |
| 设备缺失横幅 | 高 25，贴在第二格上方 | 没有（第二格的设备能打开） | 跟随设备状态 |
| Pass-Thru 源 | 面板上有，两行接总线 | 初版显示两根线，缺少驱动，结果为静音 | 当前实现见 §7 |
| Pass-Thru 图标 | 红环 + 青环 + 横杆 | 照着参考图逐像素画（§6 的图标表） | 一致 |
| 4 通道设备的接线 | UR22C 只有第 3、4 行接总线 | 自动映射规则接第 1、2 行 | 参考状态与自动映射不同 |

### 8.1 规则本身在运行时的实测

`cargo run -- --selftest` 用真实的模型跑几组已知输入，把结果打印出来；
`cargo test` 则把 `mechanics.json` 的值和这些结果对在一起。下面是实测输出：

```
mono source on a stereo bus
  input: 1 source channel, 2 bus channels
  wire:  source 0 channel 0 -> bus input 0
  wire:  source 0 channel 0 -> bus input 1
stereo source on a four channel bus
  input: 2 source channels, 4 bus channels
  wire:  source 0 channel 0 -> bus input 0
  wire:  source 0 channel 1 -> bus input 1
four channel source on a stereo bus
  input: 4 source channels, 2 bus channels
  wire:  source 0 channel 0 -> bus input 0
  wire:  source 0 channel 1 -> bus input 1
mono monitor on a stereo bus
  input: 1 monitor channel, 2 bus channels
  wire:  bus output 0 -> monitor 0 channel 0
stereo monitor on a stereo bus
  input: 2 monitor channels, 2 bus channels
  wire:  bus output 0 -> monitor 0 channel 0
  wire:  bus output 1 -> monitor 0 channel 1
stereo source after the bus grew to four channels
  input: 2 source channels, bus changed from 2 to 4 channels
  wire:  source 0 channel 0 -> bus input 0
  wire:  source 0 channel 1 -> bus input 1
the same source mapped twice
  input: 2 wires before, mapped a second time
  wire:  source 0 channel 0 -> bus input 0
  wire:  source 0 channel 0 -> bus input 1
```

对上的表：

| 实测 | 对应的表项 | 原版二进制 |
| --- | --- | --- |
| 单通道源 → 总线 0、1 | `source_auto_map_mono_rule` | §1.1 |
| 双通道源 → 总线 0、1（总线有 4 个通道也不循环） | `source_auto_map_rule` | §1.1 |
| 四通道源 → 只接前两个总线通道 | `source_auto_map_rule` | §1.1 |
| 单通道监视设备 → 只取总线第 1 个通道 | `monitor_auto_map_rule` | §1.2 |
| 双通道监视设备 → 取总线第 1、2 个通道 | `monitor_auto_map_rule` | §1.2 |
| 总线从 2 变成 4 之后重新接线 | `source_auto_map_rule` | §1.1 |
| 同一个源映射两次，线还是两条 | `wire_uniqueness` | §2 |

初版能显示 Pass-Thru 的两根线，实际回读需要 §7 中的驱动。后续回读数据见 [验收记录](soundrouter-verification.md)。

### 8.2 程序自己报出来的运行值

程序每次启动都会把当前面板上的东西打印到标准输出（下面是这台机器上最近一次运行的
真实输出：内建麦克风、一个双通道的虚拟输入、Pass-Thru 和外置耳机）：

```
board: 2 source device(s), 1 pass-thru place(s), 2 bus channel(s), 1 playback device(s), 8 wire(s)
  source 0: MacBook Air麦克风 — 1 channel(s), 44.1 kHz, 1 ch, off
  source 1: Loopback Audio — 2 channel(s), 48.0 kHz, 2 ch, on
  source 2: Pass-Thru — 2 channel(s), System Audio, on, no driver (silent)
  monitor 0: 外置耳机 — 2 channel(s), 44.1 kHz, 2 ch, on, volume 80%
  wire: source 0 channel 0 -> bus input 0
  wire: source 0 channel 0 -> bus input 1
  wire: source 1 channel 0 -> bus input 0
  wire: source 1 channel 1 -> bus input 1
  wire: source 2 channel 0 -> bus input 0
  wire: source 2 channel 1 -> bus input 1
  wire: bus output 0 -> monitor 0 channel 0
  wire: bus output 1 -> monitor 0 channel 1
```

音频引擎自己也会报出它真正做到的事：混音器跑在多少赫兹、哪个设备真的打开了、
走过多少帧、缓冲区空过几次。下面是初版同一次运行接着打印的部分：

```
audio: mixer runs at 44100 Hz, the board is wired for 2 channel(s)
settings: engine 44100 Hz, mixer tick 5 ms, buffer 40 ms, resampler 256 taps x 256 phases (window 6.76), meter falls 1.8/s, holds 1.033 s and lets go 0.3/s at 0.7, clip light from 0.96 fading 0.5/s, a new tile is on at 100 %, a monitor starts at 80 %
audio: source 0 'MacBook Air麦克风' idle (0 frames, 0 dropouts)
audio: source 1 'Loopback Audio' running (512 frames, 0 dropouts)
audio: source 2 'Pass-Thru' idle (0 frames, 0 dropouts)
audio: monitor 0 '外置耳机' running (5120 frames, 0 dropouts)
audio: 39936 frames captured, 41472 frames played
```

这几行记录了当时的配置和回调活动：

- `settings:` 记录了当时的实现，初版每级固定缓冲 40 ms，混音间隔 5 ms。现版的设置见 §4。
  其余数字仍可与 `mechanics.json` 对照（44100 Hz = `engine_sample_rate`，
  256 × 256 与 6.76 = 重采样器的抽头/相位/窗，
  1.8 / 1.033 / 0.3 / 0.7 / 0.96 / 0.5 = 电平表的回落、保持、削波灯的常数，
  100 % = `tile_default_volume`，80 % = `monitor_start_volume`）。
- `running` 和 `idle` 是引擎的真话：采集设备真的打开了（`Loopback Audio` 在
  running），没接线的麦克风是 idle，没有驱动的 Pass-Thru 也是 idle。
- 最后一行只证明采集与播放回调发生。后续向输入注入 997 Hz 测试音时，初版的总线有电平，监听端读回仍为零。
  修复监听混音后才在监听设备上读回该信号；样本测量见 [本轮验收记录](soundrouter-verification.md)。

这是真实设备上的运行测量，而不是写死的自检：单通道麦克风自己接出了**两根**线到总线的
第 1、2 个通道（§1.1 的单通道特例），双通道的输入按序号接了前两个总线通道
（§1.1），Pass-Thru 那一格也照 §1.3 接着两根线（但它没有驱动，所以没有声音），
双通道耳机取走了总线的第 1、2 个通道（§1.2），监视音量是 80 %（§5），
总线是 2 个通道（§6 的默认值）。

参考图那台机器上跑的是另一个采集设备（4 通道），所以第二格是四行接线；
本机这个输入是双通道，只有两行（§8 的对照表）。

### 8.3 表里的数字与跑起来的界面逐项对照

对初版截图逐像素测量时，与 `mechanics.json`
中的 **32 项**数据一致（尺寸、侧栏、竖线、两条底边、三列的位置与宽度、
标题栏高度、磁贴分隔线、三个电平表的宽度与颜色、通道行距、插孔的颜色与半径、
滚动条的位置、面板与磁贴的底色）。

用同一套像素测量分别量参考图和自己画的那张图，两边的测量值一样：x 268 那一列
整列都是 (23,27,28)；y 572 左边是 (20,20,20)、右边是 (47,51,52)；滚动条都是
x 1194…1198 的 (156,158,159)；采集设备的电平表都是 x 388…458；插孔都在 x 471。
一个明显差异是 Sources 列第三格的顶部：参考图 471，初版 419，差 52 px；原因是参考图的
第二格是四通道设备还带着一条横幅，比本机这格（双通道、没有横幅）高 54 px。

---

## 9. 初版与参考应用的区别

- 虚拟设备固定 48 kHz；应用内混音是 44.1 kHz。原版允许为设备选择采样率。
- SoundRouter 运行时才混音。开启的板提供双向端点，Pass-Thru 关掉时只断开该信号源；
  原版只有开启 Pass-Thru 时才把该设备列为可选输出。应用采集保留源应用原有播放。
- 三列接线板沿用参考图的布局和颜色，磁贴和警告条反映当前配置和设备状态。外框、圆角和窗口按钮由 macOS 绘制。
