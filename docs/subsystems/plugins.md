# 插件

## VST3

[`vst3.rs`](../../src/plugins/vst3.rs) 扫描系统、用户和自定义目录。扫描阶段只读 `moduleinfo.json` 和 bundle 元数据。元数据缺失时，**读取类别** 在独立子进程探测原生工厂，返回确切的类别 CID。方案用规范化路径与 CID 定位类别，因此移动文件或卸载插件后需要重新插入。

macOS、Linux 和 Windows 共用一个 VST3 宿主。混音线程打开、处理并释放原生效果，支持等宽的单声道或立体声主输入和输出。辅助总线和事件总线停用。宿主按采样时钟提交音频块，插件返回成功且输出样本有效时才写回整块。加载失败、处理失败或非有限输出时保留原音。原生插件崩溃会影响同一引擎的其他方案。[共用组件与处理器](../../src/plugins/vst3_host.rs)

### 原生模块的装载

| 系统 | `Gain.vst3` 的可执行文件 | 模块入口与退出 |
| --- | --- | --- |
| [macOS](../../native/macos/vst3.rs) | CFBundle 按 `Contents/Info.plist` 的 `CFBundleExecutable` 装载 | `bundleEntry(CFBundleRef)`、`bundleExit()` |
| [Linux](../../native/linux/vst3.rs) | `Contents/<uname -m>-linux/Gain.so` | `ModuleEntry(dlopen_handle)`、`ModuleExit()` |
| [Windows](../../native/windows/vst3.rs) | `Contents/<arch>-win/Gain.vst3`，也支持旧式独立 `.vst3` DLL | `InitDll()`、`ExitDll()` 均为可选导出 |

三个系统都从 `GetPluginFactory()` 获取工厂，在释放处理器、组件、控制器和工厂后才退出模块。Windows 在工厂边界转换 GUID 的前三个字段。探测命令用 32 个十六进制字符表示 CID，`PluginKey` 按同一顺序保存 16 个字节。[Steinberg 模块约定](https://github.com/steinbergmedia/vst3_public_sdk/tree/master/source/vst/hosting) · [UID 文本格式](https://github.com/steinbergmedia/vst3_public_sdk/blob/master/source/vst/utility/uid.h)

根 Cargo 清单给三个桌面目标启用 `vst3 = "0.3"`，Linux 和 Windows 同时启用 `libloading = "0.8.9"`。Linux 沿用 Unix 的 `libc`。`core-foundation` 和 `objc2` 归 macOS。插件库用 `vst3::HOST_AVAILABLE` 决定是否允许探测和插入。

### 参数：读取、保存、回放

1. **读取类别的参数。** 在探测子进程的主线程调用 `vst3::probe_parameters(&key)`。它从新实例的控制器读取稳定的 `id`、名称、单位、步数、标志，以及初始值。分离式控制器支持组件的初始状态同步；一体式控制器与组件共用一次初始化和终止。无控制器的效果返回空列表，仍可运行默认 DSP。
2. **保存节点的改动。** VST3 节点用 `#[serde(default)] state: ParameterSnapshot` 保存参数覆盖值；同一类别的两个节点各自保存。界面读取 `state.get(p.id).unwrap_or(p.normalized_value)`。写入时，从该节点类别的探测结果选出 `p`，用 `state.set(p, value)?` 校验 `[0, 1]`、拒绝只读或隐藏参数，并按 `step_count` 对齐离散值。通过修订号校验并保存方案后，再更新 DSP。`state.validate()` 可以在不加载插件时检查存档中的重复 ID 和非法数值。
3. **回放到音频块。** `Processor::open_with_state(key, channels, rate, max_frames, Some(&state))` 在第一个非空块的第 0 个样本，经 `IParameterChanges` 把已保存的值交给音频处理器。打开旧方案或空快照时，插件使用自己的启动状态。编辑同一节点时可复用实例，通过 `processor.set_parameter(id, normalized)` 传入已保存的值，同一块内同一 ID 的最后一次编辑生效。切换方案时，若新快照移除了旧实例上的覆盖值，用新快照重开处理器，避免沿用上一方案的参数。

快照只记录宿主编辑的参数 ID 和标准化数值；插件私有预设、采样文件和控制器界面状态不随方案保存。`plain_value` 是探测时控制器转换出的数值，单位见 `units`；保存后的标准化数值不可直接标上该单位。

`bash native/macos/tests/vst3/run.sh` 编译并加载双类别原生 fixture。输入 `[0.25, -0.5]` 经默认 2 倍增益得到 `[0.5, -1.0]`；调整增益后为 `[0.125, -0.25]`。再反相、将快照写入 RON、销毁实例并重开，首块复现 `[-0.125, 0.25]`。脚本同时检查无控制器类别的 0.5 倍立体声处理、失败时保留原音和原生资源的释放顺序。

在任一桌面系统从仓库根目录运行 `cargo test --locked --manifest-path native/tests/vst3/Cargo.toml --test native`。测试会构建本平台的动态库，将它放入带空格和多点文件名的 VST3 包，再从工厂选择类别。两个类别分别验证一体式控制器的增益快照和无控制器的默认 DSP。Windows 还用同一 DLL 验证旧式单文件布局，在命令末尾加 `--features windows-factory-only` 可验证省略两个可选导出的插件。[跨平台原生 fixture](../../native/tests/vst3/verify.rs)

## cuttlefish 效果扩展

扩展使用 UTF-8 的 `.srfx.ron` 文本，包含 `schema: 1`、稳定的 `id`、名称和 1–8 段效果。允许全部 15 种内置 [`Stage`](../../src/profile.rs)，具体参数和立体声处理规则见[效果参考](effects.md)。方案保存当时的效果定义，可以在效果节点继续调整参数。放入新版扩展文件并重新扫描后，应用于新插入的节点。

从 [人声清理示例](../../plugins/examples/voice-cleanup.srfx.ron) 开始，将文件复制到应用数据目录的 `Extensions`，再从插件页扫描和插入。扩展的 ID 须唯一，名称不影响识别。此扩展格式不加载脚本或动态库。

## 在五类节点库中注册节点

`.srnode.ron` 将一个有独立身份、端口和参数的节点注册到 **输入、输出、监测、网络、效果** 中。将清单放入 **插件 → 第三方扩展 → 打开扩展目录** 对应的 `Extensions`，点击 **重新扫描**。插件页显示其分类；画布右侧在相应分类中提供点击添加和拖放。旧 `.srfx.ron` 继续作为效果扩展使用，两种格式共用唯一的清单 ID。

节点由现有引擎适配器执行，使用现有设备时钟、重采样器、UDP、DSP 和分析器：

| `category` | `runtime` | 端口与用途 |
| --- | --- | --- |
| `inputs` | `device_input` | 无输入口；在节点内选择实体或 cuttlefish 虚拟输入设备。 |
| `inputs` | `application_input` | 双通道输出；在节点内选择应用，捕获支持随平台变化。 |
| `inputs` | `system_input` | 双通道输出；使用本平台系统音频捕获。 |
| `outputs` | `device_output` | 无输出口；选择实体或 cuttlefish 虚拟输出设备。 |
| `network` | `network_receive` / `network_send` | 分别只有输出口或输入口；在节点内配置 UDP 地址、端口、通道及编码。 |
| `effects` | `stages` | 等宽的输入和输出，运行 1–8 段内置效果。 |
| `monitors` | `analyzer(Level)`、`analyzer(Lufs)`、`analyzer(Waveform)`、`analyzer(Spectrum)` | 只有输入口，作为支路终点显示相应读数。 |

每个方向支持 1–32 个通道，设备重选或网络设置更新后按实际通道数调整端口，剪去越界接线。尚未选择设备或保存网络设置时，节点等待配置。虚拟设备沿用同方向单一接入点的规则：需要分流时从已有节点分线。节点不要求方案绑定虚拟设备，也不会自动添加总线或连线。

从 [五类示例](../../plugins/examples/) 开始。下面的效果节点暴露低切频率，修改参数直接改变对应的高通处理：

```ron
(
    schema: 1,
    id: "io.example.high-pass",
    name: "语音低切",
    category: effects,
    runtime: stages,
    input_channels: 2,
    output_channels: 2,
    stages: [HighPass(hz: 90.0)],
    parameters: [(
        id: "cutoff", name: "低切频率", unit: "Hz",
        min: 20.0, max: 2000.0, value: 90.0, step: 1.0,
        binding: stage(index: 0, field: "hz"),
    )],
)
```

`binding: stage(index: 0, field: "hz")` 绑定 `stages` 中从 0 开始的一段效果的现有数值字段。默认值必须和效果字段一致，声明区间的两个端点均须满足该效果的合法范围。`binding: gain_db` 可绑定设备或网络节点的软件增益，声明区间须位于 −48～+24 dB。节点内另有静音和启用；处理与分析节点提供旁通。参数 ID 及绑定在一个节点内均须唯一，最多 128 个参数；`step` 是参数控件的调节步长，省略时为 0.1。

每份清单限 32 KiB，使用 UTF-8、`schema: 1` 和稳定 ID；未知字段、重复 ID、非法端口、类别与适配器不匹配或无效参数绑定会显示扫描错误。一个方案最多保存 64 个节点扩展实例。扫描只解析声明；自定义原生处理继续使用 VST3／CLAP／AU 宿主，现有 `.srnode.ron` 适配器不执行任意脚本或动态库。

方案保存完整的节点定义、参数、设备选择和位置。重新扫描、更新或删除清单只改变可新增的条目，原方案保留插入时的快照；重新打开时继续使用已保存的内容。声明式效果通过 [`nodes.rs`](../../src/plugins/nodes.rs) 编译到已有音频图，稳定的画布实例 ID 与引擎内部编号分别管理，电平和分析结果回到相应的画布节点。

### 控制接口

`plugins.list.entries` 中的节点条目使用 `kind: "node"`、`id: "node:<清单 ID>"`，另含 `category`、`runtime`、`input_channels`、`output_channels`、`stages` 和 `parameters`。以下编辑均须带当前 `expected_revision`：

```json
{"op":"plugin.add","id":1,"plugin_id":"node:io.example.high-pass","position":{"x":100,"y":120},"expected_revision":42}
{"op":"plugin.parameter","id":1,"node":"plugin:7","parameter":"cutoff","value":120,"expected_revision":43}
```

`id` 为方案 ID，`plugin:7` 是从返回状态取得的实例 ID。`device.select`、`network.update` 及 `node.update/move/remove` 可操作相应的节点扩展；设备重选保留实例 ID。效果与分析节点的 `node.update` 接受旁通；声明式效果还可修改原有同类型的效果段参数。所有编辑先校验并保存，再更新运行时，支持撤销、重做和配置备份。

## CLAP 与 Audio Unit

CLAP 支持三个桌面平台；macOS 还枚举已注册的 AUv2 `aufx` 效果。插件页先读取类别，再插入到画布。节点内的插件参数面板读取类别公开的参数，保存标准化数值并在块边界应用。参数描述按类别、通道数和采样率缓存，AU 的参数上限可随采样率变化。

[`host_service.rs`](../../src/plugins/host_service.rs) 在引擎主线程持有宿主。混音器异步申请实例，加载完成前透传原音；CLAP 主线程回调和资源释放由宿主服务循环处理。单声道与立体声主总线、加载失败、处理失败、参数回放和释放顺序的接口与验证见[原生宿主参考](../../src/plugins/hosted/README.md)。

## 效果预设

`effect.preset.save/apply/delete/factory` 操作跨方案共享的同类效果参数。节点的身份、位置、旁通状态和接线不随预设改变。内置效果、RVC 实时变声、扩展、VST3、CLAP 和 AU 使用各自类别键匹配，错误类别会在保存图之前被拒绝。参数值快照可以恢复宿主编辑的参数；插件自己的窗口、二进制私有状态和外部样本仍由插件管理。
