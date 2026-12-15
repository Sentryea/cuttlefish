# cuttlefish Virtual Audio（macOS）

这是 cuttlefish 的 Core Audio HAL 插件。安装包是 `cuttlefish Virtual Audio.pkg`，安装到启动卷的 `/Library/Audio/Plug-Ins/HAL/cuttlefish.driver`。**驱动名和设备名是两回事**：在“声音”或“音频 MIDI 设置”里选择的是你在设备页起的名字，例如「会议麦克风」。

## 安装、更新与卸载

| 虚拟设备页显示 | 操作 |
| --- | --- |
| 未安装 | 点击 **安装驱动**，在 macOS 安装器中授权并完成安装。只监听实体设备可以跳过。 |
| 检测到旧版驱动 | 先结束使用这些端点的通话、播放或录音，再点 **更新驱动**。不用先卸载、手动改名或重建虚拟设备。也可以直接卸载旧版。 |
| 已安装 | 新建或编辑要发布的设备。要移除系统驱动，点 **卸载驱动** 并确认；已保存的设备、方案和接线仍在。 |

打开系统安装器不代表已经装好。完成或取消操作后，回到设备页点 **重新检测**；如果其他音频应用仍显示旧端点，先重开其音频流或退出再打开，必要时重启 Mac。应用不会替你重启 Core Audio。页面提示安装位置被其他文件占用时，请核对该位置的归属，不要删除整个 HAL 目录。

### 旧版如何迁移

`SoundRouter.driver` 是旧文件名。安装脚本在写入前检查新旧两个固定位置；新版载荷就位并通过签名校验后，清理匹配的旧副本。卸载包也识别两个文件名，拒绝处理符号链接或不同 bundle ID 的文件，不碰其他厂商的驱动。

对外名称改为 **cuttlefish Virtual Audio**，内部 bundle ID（`io.soundrouter.driver`）、安装收据（`io.soundrouter.virtualaudio`）、工厂 UUID、设备 UID 和 HAL 清单键沿用旧值。已有客户端按原 UID 找回设备，用户命名不重置。HAL 构建号从 `4` 升至 `5`；产品编号仍是 `0.1.0001`。[公开端点和引擎端点](../../docs/subsystems/virtual-devices.md#macoscore-audio-hal)

## 构建与复验

在 Mac 上从仓库根目录运行：

```sh
bash build/macos/build.sh       # 生成本机架构的桌面及安装包，不安装系统驱动
bash build/macos/verify.sh      # 展开包，核对载荷、版本、签名和安装脚本
bash driver/macos/test.sh       # 模拟 HAL 宿主，检查名称、稳定 UID、双向样本和清单恢复
bash native/macos/check.sh      # Core Audio 桥接与格式协商
```

`cuttlefish.app/Contents/Resources/` 内有安装和卸载两个包；发行目录另有同一份安装包。本地应用和驱动默认临时签名，安装包默认不签名。对外分发需使用相应的 Developer ID 签名并公证；本地 `codesign --verify` 不等于公证。

[一次性 macOS CI 安装测试](../../build/macos/test-driver-packages.sh) 使用旧文件名、构建号和收据制作升级样本，在系统安装器中检查全新安装、升级、重复安装和卸载。

**在 Mac 上核对更新结果：**

1. 在 **虚拟设备** 点 **重新检测**。要核对磁盘上的载荷，可运行 `/usr/libexec/PlistBuddy -c 'Print :CFBundleDisplayName' /Library/Audio/Plug-Ins/HAL/cuttlefish.driver/Contents/Info.plist`，应返回 `cuttlefish Virtual Audio`。`pkgutil --pkg-info io.soundrouter.virtualaudio` 只查询安装收据，不能证明音频正在传输。
2. 在“音频 MIDI 设置”和原来的录音客户端中确认非默认测试端点仍使用原名。重开原方案，不重新选择设备，分别检查 **外部播放 → 画布输入** 和 **画布输出 → 外部录音**。
3. 要做双设备串音复验，单独建立 `cuttlefish QA A`、`cuttlefish QA B` 两台空闲的 48 kHz 立体声测试设备。为每台运行一条输入到同设备输出的同声道直通接线，保持单位增益，不接实体扬声器。运行 `cargo test --locked --no-default-features --bin cuttlefish two_virtual_boards_route_without_leaking -- --ignored --nocapture`；测试会向 A 的左声道和 B 的右声道分别送音并报告回读频率和 RMS。不要为此改名或占用日常使用的设备。
