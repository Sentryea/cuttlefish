# cuttlefish

cuttlefish 是一个桌面音频接线台。把音源、滤波器、VST3 和监听设备连成方案，再用虚拟音频设备把信号交给录音、直播或会议应用。在 macOS 关掉桌面窗口，音频仍由本机引擎运行。

[上手指南](docs/guide.md) · [CLI 与引擎](docs/subsystems/engine.md) · [子系统参考](docs/subsystems/README.md) · [跨平台计划](docs/platforms.md) · [验收记录](docs/VERIFICATION.md)

![双通道监听方案：左声道经过高通节点和主总线，接到右声道监听](docs/screenshots/cuttlefish-0.1.0-macos.png)

## 快速开始

在 Apple 芯片 Mac 上打开 `dist/0.1.0/macos/cuttlefish.app`。从 SoundRouter 升级时，先在旧版按 **⌘Q** 停止音频并退出，再开新版。原有方案和虚拟设备继续可用；只为降低监听延迟不必重装驱动。

1. 监听实体输入不需要安装驱动。macOS 首次询问「允许 cuttlefish.app 访问麦克风？」时，选择 **允许** 即可连接输入。要让其他应用看到新的虚拟端点，可以安装同目录的 `cuttlefish Virtual Audio.pkg`。如果正在用旧虚拟设备通话或录音，等音频工作结束后再更新驱动。
2. 在 **方案** 中添加输入和监听。将节点的输出端口接到下一个节点的输入端口，或从 **添加节点 → 效果** 自动在主输出前插入高通滤波、参数均衡或增益。
3. 在 **虚拟设备** 中管理设备的名称、通道、采样率和缓冲区。回到方案绑定端点并运行，在播放应用选该设备为输出，在录音应用选它为输入。要把播放端送入画布，在方案中加入 **Pass-Thru**。
4. 在 **统计** 中查看主输出的实时波形、峰值、RMS、削波样本和音频流状态。用 **插件** 浏览 VST3 及本地效果扩展，并插入当前方案。

在 macOS 上，点红钮关窗后路由和监听继续运行，点 Dock 图标可回到原窗口。按 ⌘Q 停止音频并退出，有运行中的方案时会先请你确认。

macOS 是当前实机验收平台。虚拟端点和应用音频使用 Core Audio，VST3 宿主运行原生单声道或立体声效果。Windows 和 Linux 的系统端点按 [跨平台计划](docs/platforms.md) 推进。

## 构建

从仓库根目录运行。macOS 桌面打包使用 Rust 1.95 或更新版本、Node.js 22.12 或更新版本、npm 和 Xcode Command Line Tools。

```sh
cargo test --locked
bash build/macos/build.sh
```

脚本按锁文件构建前端，将页面嵌入可执行文件，并打包本机架构的 `.app` 和驱动 `.pkg`。本地应用与驱动默认使用临时签名；向其他 Mac 分发需 Developer ID 签名与公证。[三平台构建入口与依赖](docs/platforms.md#在目标系统上构建) · [驱动与插件测试](docs/subsystems/README.md)。

桌面已打开时，从终端查看相同的状态：

```sh
dist/0.1.0/macos/cuttlefish.app/Contents/MacOS/cuttlefish status --json
```

只构建 CLI 与引擎使用 `cargo build --release --no-default-features --locked`，无需 Node.js 或 WebView。开发桌面时先在 `web/` 运行 `npm ci && npm run dev`，再从根目录运行 `cargo run --locked`。

## 存档

macOS 全新安装把方案保存在 `~/Library/Application Support/cuttlefish/Boards.ron`。已有 SoundRouter 存档或扩展时继续使用原目录，同一端点的 UID 和设备名保持不变。用 `cuttlefish status` 可查看实际存档路径。首次从 V1 转换时，同目录会保留 `.v1.ron` 备份。
