# 从终端控制正在播放的方案

打开桌面后运行 `cuttlefish status`：第一行是引擎 PID 和存档路径，后面是各方案的 ID、运行状态和名称。在 macOS 安装包中，`cuttlefish` 位于 `cuttlefish.app/Contents/MacOS/`。CLI 不要求桌面窗口存在。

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

桌面和 CLI 使用同一份 `--config` 即连接同一引擎。Unix 使用用户私有目录内的 socket，Windows 使用本地命名管道。引擎先锁定存档对应的运行位置，再读取存档或打开音频。macOS 上，同一用户的引擎只允许一个发布 HAL 清单；测试副本须同时指定独立存档及 `--no-virtual-devices`。

从 SoundRouter 换到 cuttlefish 时，先用旧版的 ⌘Q 或 `engine stop` 停止旧引擎，然后打开新版。二者沿用同一个本地连接和锁命名空间；单纯关窗不会换掉正在工作的音频引擎。

[`ipc.rs`](../../src/ipc.rs) 管理本机命名、锁、请求应答和订阅。[`Controller`](../../src/control/mod.rs) 对图和设备操作执行验证，先原子保存，再把新配置交给运行时。编辑应附上生成此编辑时的 `expected_revision`；冲突时读取新状态，重新判断操作。外部改写不被静默覆盖。协议端口的声道从 0 开始。

订阅首帧带完整 `state`；其后配置未变时 `state` 为 `null`，`telemetry` 仍包含当前方案的波形包络、电平与流信息。客户端掉线不停止音频。重连的第一帧重新提供状态和 PID。截图使用只读模型，不连接运行中的引擎，不打开流或写存档。
