# 桌面窗口

桌面是独立引擎的一个客户端。在窗口中修改方案后，同一存档上的 `cuttlefish status` 会读到新状态；从 CLI 启停方案，窗口也会更新。关窗或断开订阅不会改变音频。

## 界面和协议

- [`App.tsx`](../../web/src/App.tsx) 管理页面和导航。[`appearance.ts`](../../web/src/appearance.ts) 保存主题、强调色、导航位置和减弱动态效果。自动布局在宽度达到 1024 逻辑像素时使用侧栏，也可手动切换。macOS 使用原生标题栏按钮、缩放和圆角。
- [`Profiles.tsx`](../../web/src/Profiles.tsx) 和 [`Patchbay.tsx`](../../web/src/Patchbay.tsx) 管理方案、React Flow 视野、选择和逐通道接线。[检查器](../../web/src/Inspector.tsx) 编辑节点和方案属性。切换导航布局保留视野和选择，拖动结束后保存节点坐标。
- [`engine.ts`](../../web/src/engine.ts) 连接 Tauri 通道，接收引擎状态和遥测。设备、插件和统计页复用同一连接。控件通过[控制协议](engine.md) 提交编辑，引擎负责校验和持久化。
- [乌贼标志](../../icons/README.md)在导航和系统图标中使用同一份原画。开始运行时短暂摆鳍，墨纹响应所选方案的主输出峰值；点选或新接的线提示信号方向。减少动效保留静态选择和运行状态。

## macOS 关窗和退出

红钮隐藏主窗口；Dock 重开显示同一个 WebView。黄钮使用系统最小化，恢复后可以直接点标签、节点和检查器。音频由另一个进程持有。

按 ⌘Q、从应用菜单选择「停止音频并退出 cuttlefish」或从 Dock 退出，会进入同一条路径。桌面先读取最新状态：有运行中的方案时列出名称；取消或按 Escape 不停音。确认时携带该快照的修订号，有变更则刷新清单，避免误停刚启动的方案。没有运行方案时直接退出。引擎保存停止状态并等待所有流释放后，桌面才退出。保存失败会留在窗口中供重试。

[`desktop.rs`](../../src/desktop.rs) 管理 Tauri 窗口、菜单、订阅和预览；[`native/macos/desktop.m`](../../native/macos/desktop.m) 接管 AppKit 的退出请求，同时保留 Tao 的窗口重开方法。[`desktop.ts`](../../web/src/desktop.ts) 负责前端就绪、退出确认和截图。`--screenshot <file.png>` 读取独立的只读快照，不启动引擎。

验收用打包应用、独立存档和非默认音频端点，见[验收记录](../VERIFICATION.md)。界面参考 [Magpie v0.1.5297 桌面壳](https://github.com/yetone/magpie/blob/v0.1.5297/docs/subsystems/gui-shell.md)。
