# 桌面与引擎迁移方案

这份设计记录保留了 2026-12-02 桌面与引擎拆分时的取舍。当前操作以[上手指南](guide.md)为准，界面实现见[桌面子系统](subsystems/desktop.md)。当时参考了 Magpie 0.1.5297 的窗口结构，确定 macOS 红钮只关窗，⌘Q 表示停止音频并退出，有运行方案时先确认。

## 桌面与引擎的分工

保留 Rust 路由、DSP、VST3 和系统音频实现。桌面采用 Tauri 2 与系统 WebView，前端以 React 和 React Flow 实现方案画布及多通道端口。普通用户双击应用即可启动或连接本机引擎。

Windows 的命令行入口为 `cuttlefish-cli.exe`，macOS 和 Linux 使用各平台的 `cuttlefish`。`engine serve` 前台运行引擎，`profile start <ID>` 启动指定方案，`status --json` 只读取正在运行的引擎。独立引擎拥有设备流、运行状态和存档写入；客户端经本机连接提交命令和订阅状态。原生音频样本留在引擎内，界面接收降采样后的波形和统计。

同一设备绑定的方案仍共享一个运行位置；编辑其他方案不会启动音频。迁移保留 V2 存档、设备 UID、声道意义和 `--config`、`--no-virtual-devices` 等既有使用方式。不同平台的虚拟设备仍按 [平台路线](platforms.md) 接入。

## 界面方向

- 同一套页面导航在顶部标签和侧栏之间切换，并记住用户选择。宽窗口默认侧栏，画布可切到顶部导航以腾出横向空间。
- macOS 原生窗口控件与标题栏整合。侧栏模式的顶部显示当前位置与当前页操作，底部放设置和引擎运行状态。
- 方案页优先呈现画布，选中节点时展开检查器。切换布局保留缩放、平移和选中节点。监听放在方案里。
- 虚拟设备、插件与设置使用分组行，延续 Magpie 的间距、字体层级和控件反馈。统计呈现当前方案的波形及声道量值。
- 外观跟随系统，可选浅色、深色与强调色。导航和展开采用短过渡，支持减少动态效果；节点拖动和连线即时跟手。

## 维护和验收入口

1. **窗口和画布**：[桌面窗口](subsystems/desktop.md) 说明红钮、最小化、Dock 重开和退出，以及画布、检查器与引擎的连接方式。
2. **多客户端**：[CLI 与引擎](subsystems/engine.md) 说明存档的唯一写入者、订阅、修订冲突和停止语义。
3. **音频与平台**：[验收记录](VERIFICATION.md) 保留对应版本的回读和窗口证据；系统端点及分发门槛见[三平台路线](platforms.md)。

参考：[Magpie 命令分派](https://github.com/yetone/magpie/blob/v0.1.5297/internal/cli/main.go)、[桌面壳](https://github.com/yetone/magpie/blob/v0.1.5297/docs/subsystems/gui-shell.md)、[导航实现](https://github.com/yetone/magpie/blob/v0.1.5297/internal/gui/assets/app.js#L23932)、[窗口样式](https://github.com/yetone/magpie/blob/v0.1.5297/internal/gui/assets/app.css#L450)。
