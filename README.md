# cuttlefish

cuttlefish 是一个本机音频接线台。可以把麦克风送进效果器，再把处理后的人声交给会议软件；也可以采集一个应用、播放文件或接入局域网音频，在同一张画布上监听和录音。桌面和 CLI 控制同一个 Rust 引擎。

[上手指南](docs/guide.md) · [CLI 与引擎](docs/subsystems/engine.md) · [子系统参考](docs/subsystems/README.md) · [平台支持](docs/platforms.md) · [Splitwave 对照](docs/splitwave.md) · [验收记录](docs/VERIFICATION.md)

![音频文件的左右声道接入增益效果，两个节点分别显示处理前后的电平](docs/screenshots/cuttlefish-0.1.0000-accent-canvas.png)

## 快速开始

打开对应平台的发行目录（本地构建位于 `dist/<产品编号>/`，例如 `dist/0.1.0003/`）。**只用麦克风和耳机不需要安装虚拟声卡**；要让其他应用多出一个可选的播放设备或麦克风，才需要发布虚拟设备。

| 平台 | 打开桌面 | 要发布虚拟设备时 |
| --- | --- | --- |
| macOS | `macos/cuttlefish.app` | **虚拟设备 → 安装驱动**。已有旧版时选 **更新驱动**，系统安装器会迁移到 `cuttlefish.driver`，不必先卸载。[升级与卸载](driver/macos/README.md) |
| Windows x64 | `windows/cuttlefish.exe`，保留同目录的 `Driver/` | **虚拟设备 → 安装驱动** 安装自有 PortCls 驱动。普通用户需要微软签名的包，未签名开发包不会请求安装授权。[驱动说明](driver/windows/README.md) · [Windows 界面](docs/screenshots/cuttlefish-0.1.0000-windows.png) |
| Linux | `linux/cuttlefish` | 在当前用户的 PipeWire 会话中发布，设备页可 **启用发布／停用发布**，不安装内核驱动。[会话与工具](docs/subsystems/pipewire.md#会话与工具) |

**先接通一条线路：**

1. 在空白方案中加入 **音频输入** 和 **音频输出**，分别选择麦克风和耳机。在 macOS 首次使用麦克风时，按系统提示授权。
2. 将输入端口连到输出端口，点击 **运行方案**。节点上的电平表可以确认信号到了哪一段；需要时再加入效果、混音总线或分析器。方案也可以从人声清理、游戏限幅等模板开始。
3. 要把这路声音送进会议，在 **虚拟设备** 页新建并发布一台设备，让画布的 **音频输出** 和会议软件的麦克风都选择它。反方向则让播放器向它播放，在画布的 **音频输入** 读取。[接线示例与格式](docs/guide.md#给其他应用一个专用端点)

在 Mac 上点红钮只隐藏窗口，点 Dock 图标即可返回。要停音并退出（包括从旧版升级前），按 **⌘Q**。Windows 的关窗与退出、[按应用采集](docs/guide.md#在-windows-接入一个应用的声音)见上手指南。

Windows 的 USB 音频预览包可直接双击 `cuttlefish.exe`，沿用预览版独立存档。在虚拟设备页用原版已签名的 USB/IP 总线发布 2、4 或 8 通道端点，访问全部 4／8 通道时使用客户端的 WASAPI 独占模式。Windows 方案侧栏的 **应用混音** 可以独立调节应用入图增益和 Windows 播放会话音量。[预览包](native/windows/uac2/README.md#使用预览包) · [应用混音](docs/guide.md#在-windows-接入一个应用的声音) · [Windows 实际界面](docs/screenshots/cuttlefish-0.1.0000-windows-mixer.png)

本机 `ffmpeg`、`ffprobe` 用于[文件播放与六种格式录音](docs/subsystems/media.md)，不是麦克风接线的前提。另见[直连 UDP PCM／Opus](docs/subsystems/network.md) 和 [VST3、CLAP、macOS AU 及本地扩展](docs/subsystems/plugins.md)。

## 构建

在目标系统上从仓库根目录构建，使用 Rust 1.98+。桌面还需要 Node.js 22.12+、npm 和平台工具链（macOS 需 Xcode Command Line Tools）。[三平台构建命令和依赖](docs/platforms.md#在目标系统上构建)。例如，在 Mac 上：

```sh
cargo test --locked
bash build/macos/build.sh
```

脚本将前端嵌入可执行文件，打包本机架构的 `.app` 和驱动安装包。默认的本地临时签名不等于 Developer ID 签名与公证。[驱动与插件测试](docs/subsystems/README.md)

桌面已打开时，可以从 **设置 → 关于 → 命令行** 复制连接同一存档的命令。Windows 在发行目录运行 `.\cuttlefish-cli.exe status --json`；macOS 从仓库根目录运行：

```sh
dist/$(node build/release-version.mjs)/macos/cuttlefish.app/Contents/MacOS/cuttlefish status --json
```

只构建 CLI 与引擎使用 `cargo build --release --no-default-features --locked`，无需 Node.js 或 WebView。开发桌面时先在 `web/` 运行 `npm ci && npm run dev`，再从根目录运行 `cargo run --locked`。

## 存档

普通三平台构建默认使用 `~/.config/cuttlefish/Boards.ron`；设置了绝对路径的 `XDG_CONFIG_HOME` 时，改用其下的 `cuttlefish/Boards.ron`。Windows USB 预览包例外，桌面和 CLI 默认共用 `%LOCALAPPDATA%\cuttlefish-uac2-preview\Boards.ron`，双击即可续用旧预览脚本的方案。

旧引擎运行时仍连接原存档；退出后，下次普通构建默认启动会迁移旧目录并保留兼容链接。显式指定 `--config` 不触发迁移。首次转换 V1 存档会保留 `.v1.ron` 备份。实际路径见 **设置 → 关于** 或 CLI 的 `status`。[迁移与冲突处理](docs/subsystems/configuration.md)
