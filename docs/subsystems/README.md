# 子系统参考

从要修改的行为进入对应参考，再沿入口核对实现。根目录保留构建入口、用户指南和协作约定。功能细节按所有者放在此处，发布目标和验收证据各有自己的入口。

| 子系统 | 从哪里开始 | 验证 |
| --- | --- | --- |
| 方案、配置和实时处理 | [路由与存档](routing.md) | `cargo test --locked`，在方案页接线、旁通并查看统计 |
| 默认配置目录与旧数据迁移 | [配置目录](configuration.md) | 临时用户目录下验证迁移、活动会话与偏好持久化 |
| CLI、进程所有权与变更订阅 | [CLI 与引擎](engine.md) | `cargo test --locked --test engine`，从终端控制已打开的桌面方案 |
| 桌面界面 | [桌面窗口](desktop.md) | 打包应用中验证画布、设备、插件、统计和 Dock 恢复 |
| 平台设备、驱动与发布 | [虚拟设备及信号方向](virtual-devices.md) · [macOS 安装包](../../driver/macos/README.md) · [Windows 普通包](../../driver/windows/README.md) / [USB 预览](../../native/windows/uac2/README.md) | macOS：HAL 模拟宿主、桥接及包校验；Windows：`./build/windows/check.ps1`；真实回读用空闲非默认端点 |
| VST3、CLAP、AU 和本地扩展 | [插件](plugins.md) | 三平台运行 [VST3 fixture](../../native/tests/vst3/) 与 [CLAP／macOS AU fixture](../../src/plugins/hosted/README.md) |
| 内置 DSP 与侧链 | [效果](effects.md) | 已知信号、脉冲、声道隔离与采样率回归 |
| 文件播放与录音 | [媒体](media.md) | `cargo test --locked --test media`；需要 ffmpeg/ffprobe |
| UDP 音频 | [网络](network.md) | 本地环回、丢包与乱序、独立协议接收器 |
| Linux 系统音频与虚拟节点 | [PipeWire](pipewire.md) | mock 生命周期测试；目标系统 PipeWire 会话实机验收 |

修改存档、设备行为或信号路径时，在对应文档更新触发条件、兼容行为和验证入口。
