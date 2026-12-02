# 子系统参考

从要修改的行为进入对应参考，再沿入口核对实现。根目录保留构建入口、用户指南和协作约定。功能细节按所有者放在此处，发布目标和验收证据各有自己的入口。

| 子系统 | 从哪里开始 | 验证 |
| --- | --- | --- |
| 方案、配置和实时处理 | [路由与存档](routing.md) | `cargo test --locked`，在方案页接线、旁通并查看统计 |
| CLI、进程所有权与变更订阅 | [CLI 与引擎](engine.md) | `cargo test --locked --test engine`，从终端控制已打开的桌面方案 |
| 桌面界面 | [桌面窗口](desktop.md) | 打包应用中验证画布、设备、插件、统计和 Dock 恢复 |
| 平台设备、驱动和原生桥接 | [虚拟设备](virtual-devices.md) | `bash native/macos/check.sh`、`bash driver/macos/test.sh`、空闲端点回读 |
| VST3 和本地扩展 | [插件](plugins.md) | `cargo test --locked`、`bash native/macos/tests/vst3/run.sh` |

修改存档、设备行为或信号路径时，在对应文档更新触发条件、兼容行为和验证入口。
