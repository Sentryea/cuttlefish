# cuttlefish

cuttlefish 是一个桌面音频接线台。把麦克风、应用声音、音频文件和网络音频连成方案，加入效果或原生插件，再监听、录音或送往虚拟设备。在 macOS 关掉桌面窗口，音频仍由本机引擎运行。

[上手指南](docs/guide.md) · [CLI 与引擎](docs/subsystems/engine.md) · [子系统参考](docs/subsystems/README.md) · [平台支持](docs/platforms.md) · [Splitwave 对照](docs/splitwave.md) · [验收记录](docs/VERIFICATION.md)

![从播放器接收声音，再送往会议软件的 macOS 接线画布](docs/screenshots/cuttlefish-0.1.3-macos.png)

## 快速开始

在 Apple 芯片 Mac 上打开 `dist/0.1.0000/macos/cuttlefish.app`。从旧版升级时，先在旧版按 **⌘Q** 停止音频并退出，再开新版。

1. 监听实体输入不需要安装驱动。macOS 首次询问「允许 cuttlefish.app 访问麦克风？」时，选择 **允许** 即可连接输入。要让其他应用看到新的虚拟端点，打开 **虚拟设备 → 安装驱动**，在 macOS 安装器中完成操作。如果正在用旧虚拟设备通话或录音，等音频工作结束后再更新驱动。
2. 从右侧节点库把 **音频输入** 和 **音频输出** 拖到空白画布。在节点内选择麦克风、耳机或虚拟设备，再连接声道并运行。也可以用人声清理、游戏限幅或人声避让模板开始。
3. 在 **虚拟设备** 中设置名称、通道、采样率和缓冲区。播放器选它作播放设备，画布的输入节点就能接收播放声。画布的输出节点选它时，会议软件可以选它作麦克风。需要汇合通道、给整套接线调总增益时，添加 **混音总线**。
4. 在画布观察各节点的数字峰值，在 **统计** 查看波形、RMS、削波和音频流状态。任意支路可加电平、EBU R128 响度或频谱分析器。VST3、CLAP、macOS AU 和本地扩展的公开参数、共享预设在效果节点内编辑。

在 macOS 上，点红钮关窗后路由和监听继续运行，点 Dock 图标可回到原窗口。按 ⌘Q 停止音频并退出，有运行中的方案时会先请你确认。

在 Windows 上，双击 `dist/0.1.0000/windows/cuttlefish.exe`，在 **虚拟设备 → 安装驱动** 中按系统提示授权。保留同目录的 `Driver/`。正式安装需要微软签名的 x64 驱动；未签名开发包会显示原因，不请求提权。卸载也在同一页，不删除接线。实体 WASAPI 设备无需安装驱动。`./cuttlefish-cli.exe status --json` 可查看同一引擎。[驱动构建与安装](driver/windows/README.md)

Windows 另有用于隔离测试的 [USB 音频预览包](native/windows/uac2/README.md#使用预览包)。它不需要 VB-CABLE 或自签驱动：从 `Start-UAC2-Preview.cmd` 启动，在 **虚拟设备 → 安装共享总线** 安装原版已签名 USB/IP 组件。日常可以在同一页停用和恢复本应用的端点，不卸载其他软件共用的总线。

Linux 在 **虚拟设备 → 启用发布／停用发布** 管理本用户的 PipeWire 端点，不安装内核驱动，也不更改系统音频服务。

文件播放和六种格式录音使用本机 FFmpeg 工具链，启动引擎前让 `ffmpeg`、`ffprobe` 在 PATH 中可见。macOS 也识别 Homebrew 默认目录。网络节点支持直连 UDP PCM／Opus。

## 构建

从仓库根目录运行。macOS 桌面打包使用 Rust 1.98 或更新版本、Node.js 22.12 或更新版本、npm 和 Xcode Command Line Tools。

```sh
cargo test --locked
bash build/macos/build.sh
```

脚本按锁文件构建前端，将页面嵌入可执行文件，并打包本机架构的 `.app` 和驱动 `.pkg`。本地应用与驱动默认使用临时签名；向其他 Mac 分发需 Developer ID 签名与公证。[三平台构建入口与依赖](docs/platforms.md#在目标系统上构建) · [驱动与插件测试](docs/subsystems/README.md)。

桌面已打开时，从终端查看相同的状态：

```sh
dist/0.1.0000/macos/cuttlefish.app/Contents/MacOS/cuttlefish status --json
```

只构建 CLI 与引擎使用 `cargo build --release --no-default-features --locked`，无需 Node.js 或 WebView。开发桌面时先在 `web/` 运行 `npm ci && npm run dev`，再从根目录运行 `cargo run --locked`。

## 存档

macOS 全新安装把方案保存在 `~/Library/Application Support/cuttlefish/Boards.ron`。已有 SoundRouter 存档或扩展时继续使用原目录，同一端点的 UID 和设备名保持不变。用 `cuttlefish status` 可查看实际存档路径。首次从 V1 转换时，同目录会保留 `.v1.ron` 备份。
