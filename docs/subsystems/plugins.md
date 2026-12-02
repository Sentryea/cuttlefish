# 插件

## VST3

[`vst3.rs`](../../src/plugins/vst3.rs) 扫描系统、用户和自定义目录。扫描阶段只读 `moduleinfo.json` 和 bundle 元数据。元数据缺失时，**读取类别** 在独立子进程探测原生工厂，返回确切的类别 CID。方案用规范化路径与 CID 定位类别，因此移动文件或卸载插件后需要重新插入。

[`native/macos/vst3.rs`](../../native/macos/vst3.rs) 运行默认参数的 VST3 DSP。每个效果支持一个等宽的单声道或立体声主输入和主输出。辅助总线和事件总线停用。宿主把带实时时钟的块交给插件，加载失败、处理失败或出现非有限样本时保留原音并显示错误。插件 DSP 运行在独立音频引擎的混音线程，与 WebView 分离；原生插件崩溃会影响这个引擎的其他方案。Windows 和 Linux 能读插件元数据。宿主路线见 [跨平台计划](../platforms.md)。

`bash native/macos/tests/vst3/run.sh` 编译本仓库的双类别 fixture，验证类别选择、声道布局、样本变化、失败旁通和资源释放。

## cuttlefish 效果扩展

扩展使用 UTF-8 的 `.srfx.ron` 文本，包含 `schema: 1`、稳定的 `id`、名称和 1–8 段效果。允许 `HighPass`、`PeakEq`、`Gain`，参数范围以 [`Stage`](../../src/profile.rs) 为准。应用对每个效果逐声道处理。方案保存当时的效果定义，可以在检查器继续调整参数。放入新版扩展文件并重新扫描后，应用于新插入的节点。

从 [人声清理示例](../../plugins/examples/voice-cleanup.srfx.ron) 开始，将文件复制到应用数据目录的 `Extensions`，再从插件页扫描和插入。扩展的 ID 须唯一，名称不影响识别。此扩展格式不加载脚本或动态库。
