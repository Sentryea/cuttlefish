# CLAP 与 macOS Audio Unit 效果宿主

在引擎的 `Cargo.toml` 加上路径依赖 `soundrouter-hosted = { path = "src/plugins/hosted" }`，由引擎更新根锁文件。crate 自带的锁文件用于独立构建和原生 fixture。公共 API 在 [lib.rs](lib.rs)，可直接使用 `soundrouter_hosted::{Host, PluginKey, ParameterSnapshot, Processor}`。

## 找到效果，读取它的参数

- **CLAP**：`clap_candidates(default_clap_paths())` 在系统、用户和 `CLAP_PATH` 目录中查找 `.clap`，也可以直接传自定义目录。查找只访问文件系统。在探测子进程主线程用 `host.probe_clap(&path)?` 读取可信插件的工厂，返回 `Vec<Entry>`。每个类别以 `PluginKey::Clap { path, plugin_id }` 定位；macOS 使用 bundle 路径，Windows/Linux 使用动态库路径。
- **macOS Audio Unit**：`host.audio_units()?` 枚举系统注册的可同步实例化的 AUv2 `aufx`，返回相同的 `Entry { key, name, vendor }`。键为 `PluginKey::AudioUnit { component_type, subtype, manufacturer }`，三个字段都是 `u32` FourCC。用系统注册表定位组件，不从文件名猜类别。Windows/Linux 不调用此入口。
- `host.probe_parameters(&key)?` 读取新实例的 `Vec<Parameter>`。`id` 稳定，`min`、`max`、`default`、`value` 是插件原生值，`stepped`、`writable` 用来构建控件。**已知节点格式时用 `host.probe_parameters_at(&key, channels, rate, max_frames)?`**：AU 的上限可能随采样率改变，例如 Apple SampleDelay 的延迟帧数。探测子进程可以在结果返回后退出。

## 控制器保存，混音器应用

```rust
// p 是当前节点对应类别的参数描述；每个节点持有自己的 state。
let shown = state.get(p.id).unwrap_or_else(|| p.normalized());
state.set(p, normalized)?;
let committed = state.get(p.id).unwrap();
```

`ParameterSnapshot { parameters: Vec<ParameterValue> }` 中每项是 `{ id: u32, normalized: f64 }`。`set` 校验可写性和 `[0, 1]`，离散参数先对齐原生整数刻度。修订校验并保存成功后，再把 `committed` 交给混音器。空快照保留插件初始值；插件私有预设和音频历史不随快照保存。

1. 在 **CLI 引擎的程序主线程** 建立 `let mut host = Host::new()?;`。同一线程调用 `let dsp = host.open(&key, channels, rate, max_frames, &state)?;`，把返回的 `Processor: Send` 移交给对应混音线程。`Host` 留在主线程。
2. 混音器独占 `dsp`，需要时先 `dsp.set_parameter(id, committed)?;`，再 `dsp.process(&mut interleaved_f32)?;`。已保存或待处理参数在首个非空块开头生效，同一 ID 的最后一次编辑胜出。如果新快照去掉了旧覆盖值，用新快照重开实例。处理错误时调用方的样本保持原样，flow 可沿用现有旁通策略。
3. 在主线程 IPC 循环定期调 `host.service()`。返回值是仍需主线程服务的 **CLAP 实例数**；大于零时保留周期唤醒，无须等待下一次 IPC 请求。保持 IPC 执行开实例请求的能力，勿在等待混音线程时互相阻塞。退出时先释放混音句柄，再 `service()` 到零，最后释放 `Host`。CLAP 的 start/process/stop 在混音线程发生，回调、deactivate/destroy 在主线程发生。

两种宿主接受一个同宽的单/双声道主输入和主输出，按实际端口布局检查，音频使用 32 位浮点。CLAP 使用 `CLAP_EVENT_PARAM_VALUE`，AU 使用全局可读参数及 `AudioUnitSetParameter`、`AudioUnitRender`。当前插入路径不处理多总线、MIDI、原生编辑器或 AUv3。CLAP 要求重新激活时，`process` 会将此原因返回给 flow，重开时使用已保存的快照。

## 用真实插件验证

从仓库根目录运行（Linux、Windows、macOS 通用，不需要声卡或安装测试插件）：

```text
cargo test --locked --manifest-path src/plugins/hosted/Cargo.toml --test native
```

[原生验证](tests/native.rs) 会编译[独立 CLAP 动态库](tests/fixture/gain.rs)，临时创建当前系统的 `.clap` 文件或 bundle，扫描、探测并加载它。它把处理器移到混音线程，比较实际样本：输入 `[0.25, -0.5, 0.75, -1.0]` 默认不变；增益范围 `[0, 4]`，设置归一化 `0.125` 后得到 `[0.125, -0.25, 0.375, -0.5]`。保存 RON、销毁实例并重开后，首块逐样本相同。fixture 同时检查了主线程回调、释放顺序和处理失败时的原音。

macOS 同一命令还会实际加载系统 **Apple AUSampleDelay**（`aufx/sdly/appl`）。在 48 kHz 双声道输入中，左右脉冲 `[1.0, -0.5]` 默认出现在第 0 帧；将 Delay 从 0 调至 2 个样本后，脉冲出现在第 2 帧。从快照重开，首块得到同样的位置和幅度。

## 上游与许可

- [Clack 0.2.0](https://github.com/prokopyl/clack)（`clack-host`、`clack-extensions`、`clack-common`）负责 CLAP 库加载、实例生命周期、端口和参数 ABI；本宿主按 [MIT 许可](licenses/Clack-MIT.txt) 使用（上游另提供 Apache-2.0）。动态库底层使用 [libloading 0.8.9](https://github.com/nagisa/rust_libloading)，见 [ISC 许可](licenses/libloading-ISC.txt)。
- [clap-sys 0.5.0](https://github.com/micahrj/clap-sys) 提供 [CLAP](https://github.com/free-audio/clap) 1.2.2 的 C ABI Rust 绑定，fixture 直接使用该 ABI，不使用宿主适配代码。[MIT 许可](licenses/clap-sys-MIT.txt)。
- [au.c](au.c) 使用 macOS SDK 的 AudioToolbox、CoreFoundation 接口。AU fixture 直接运行系统组件，不分发 Apple 插件二进制。
