# cuttlefish 协作指南

cuttlefish 是本机音频接线台：Rust 引擎持有音频流，Tauri 2 桌面和 CLI 连接同一引擎。日常用法见 [README](README.md)。修改前从 [子系统参考](docs/subsystems/README.md) 进入对应实现。

## 代码与文档

- `web/src/` 是 React 界面和 React Flow 画布。编辑通过 `web/src/protocol.ts` 和 `src/control/` 的协议完成；先校验修订号并保存，再改变音频运行状态。桌面不直接写接线存档。
- `src/main.rs` 分派桌面、CLI 和 `engine serve`。`src/ipc.rs` 负责本机连接及引擎所有权；`src/desktop.rs` 和 `native/macos/` 管窗口和退出。
- `src/profile.rs` 定义信号图；`src/model.rs`、`src/config.rs` 管方案、虚拟端点和存档。`src/runtime.rs` 在引擎进程持有混音器和设备同步，`src/audio.rs`、`src/audio/` 管理 I/O、效果和统计。`src/plugins/` 是宿主和扩展实现，`plugins/examples/` 提供可导入示例。
- `native/{macos,windows,linux}` 放平台适配与测试；`driver/<平台>` 放系统虚拟端点，`build/<平台>` 放构建和打包脚本。macOS 在系统 HAL 目录安装 `cuttlefish.driver`，旧文件名只用于迁移和卸载。保留 HAL UID、bundle ID、安装收据、引擎锁及存档读取规则，见 [macOS 驱动说明](driver/macos/README.md)。
- 更改职责、数据或兼容规则时，更新所属的子系统参考。平台计划和当前验收证据见 [平台路线](docs/platforms.md) 与 [验收记录](docs/VERIFICATION.md)。

## 批次版本号

- 每批功能更新、界面调整或问题修复在交付前默认将产品编号末尾的四位补丁号加一，左侧补零，例如 `0.1.0002` → `0.1.0003`。以一次交付为一批，同批的多次提交、修正、重试和跨平台打包共用一个编号。仅改文档、协作规则或测试时沿用当前编号。用户明确指定版本时按指定版本执行。
- 以根 `Cargo.toml` 的 `package.metadata.tauri-winres.ProductVersion` 为准。升版时同步更新 `Cargo.toml` 的 `package.version`、`Cargo.lock`、`web/package.json` 和 `web/package-lock.json` 中的项目版本，使用等价的 SemVer，例如 `0.1.0003` 对应 `0.1.3`。HAL 构建号独立管理。
- 打包前运行 `node build/release-version.mjs` 核对版本。三平台产物放入 Git 忽略的 `dist/<产品编号>/<平台>/`，交付时注明本批产品编号。

## 构建与验收

- Rust 最低版本为 1.98。根目录运行 `cargo test --locked`；前端运行 `npm ci --prefix web`、`npm run build --prefix web`。只构建引擎和 CLI 用 `cargo build --locked --no-default-features`。媒体回归需要 ffmpeg/ffprobe。修改 HAL 或桥接时，运行 `bash driver/macos/test.sh` 或 `bash native/macos/check.sh`。VST3 原生 fixture 用 `cargo test --locked --manifest-path native/tests/vst3/Cargo.toml --test native`；macOS 还保留 `bash native/macos/tests/vst3/run.sh`。CLAP/AU 用 `cargo test --locked --manifest-path src/plugins/hosted/Cargo.toml --test native`。
- `bash build/macos/build.sh` 生成嵌入前端资源的应用和驱动安装包。改窗口时用打包应用验收：CLI 与桌面能互相看到变更，红钮关窗不停音，黄色按钮最小化与 Dock 恢复后仍能打开标签和检查器；⌘Q 取消后继续监听，确认后保存为停止、释放设备并退出。
- `--config` 可以指定备份存档。多个实例共用同一份 HAL 清单，备用实例使用 `--no-virtual-devices`。使用独立的非默认端点做音频回读，记录实际采样率、缓冲和声道。
