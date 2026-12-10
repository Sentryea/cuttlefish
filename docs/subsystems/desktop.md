# 桌面窗口

桌面是独立引擎的一个客户端。在窗口中修改方案后，同一存档上的 `cuttlefish status` 会读到新状态。从 CLI 启停方案，窗口也会更新。引擎在客户端断开订阅时继续运行。

## 界面和协议

- [`App.tsx`](../../web/src/App.tsx) 管理页面和导航。[`appearance.ts`](../../web/src/appearance.ts) 管主题、强调色、导航位置、侧栏宽度和减弱动态效果，[`preferences.ts`](../../web/src/preferences.ts) 将桌面偏好保存在当前配置目录的 `ui-preferences.json`。自动布局在宽度达到 1024 逻辑像素时使用侧栏，也可手动切换。macOS 使用原生标题栏按钮、缩放和圆角。侧栏通过分隔线或键盘调整，收窄后隐藏应用字标。
- [`styles.css`](../../web/src/styles.css) 将明暗主题的基础色与强调色混合，统一背景、侧栏、画布、面板、边框、网格、文字及选中状态；强调色文字单独提高对比度。音频通道色和绿／黄／橙／红电平语义独立于外观偏好。
- 侧栏中的插件项可展开 VST3、CLAP、Audio Unit（仅 macOS）和第三方扩展；顶部布局去掉面包屑，在插件页显示分段选项卡。分类选择由桌面壳持有，切换页面和布局后继续沿用。[`navigationMotion.ts`](../../web/src/navigationMotion.ts) 先测量位置，再用 Web Animations 移动同一组导航元素和内容，侧栏底板同步收放；快速反向切换从当前画面继续。系统或应用开启减弱动态效果时直接切换，画布和设备草稿保持挂载。
- [`Devices.tsx`](../../web/src/Devices.tsx) 在设备行下展开编辑区，一次编辑一台。新建设备后直接展开，应用或取消后收起并返回编辑按钮。修改沿用打开时的修订号；外部配置变更后需要重载。移除单台设备与卸载系统驱动分别确认。
- [驱动管理区](../../web/src/DriverManager.tsx) 通过 `driver_setup_status` 读取状态，`manage_driver` 执行前再次核对。macOS 识别旧 HAL 时显示 **更新驱动**，不把打开安装器当成安装成功。Windows 区分 PortCls 安装器和 USB 预览的共享总线；Linux 控制用户端点发布。普通浏览器、只读截图及不发布端点的实例不能执行系统操作。引擎协议不提供提权命令。
- [`Profiles.tsx`](../../web/src/Profiles.tsx) 和 [`Patchbay.tsx`](../../web/src/Patchbay.tsx) 管理方案列表、独立画布、React Flow 视野、选择和逐通道接线。列表行的开关按方案 ID 启停，保持列表和当前选中方案；点击名称进入画布。运行状态以引擎确认的结果为准，提交中或连接断开时禁用开关。右侧[节点库](../../web/src/AddNode.tsx)支持搜索、分类跳转及点击或拖动添加。设备、增益、插件和文件控制在[节点内](../../web/src/NodeControls.tsx)编辑，[检查器](../../web/src/Inspector.tsx)处理接线和方案采样率。画布左上角返回方案列表，切换导航布局保留视野和选择，拖动结束后保存节点坐标。
- Windows 的 [`ApplicationMixer.tsx`](../../web/src/ApplicationMixer.tsx) 与节点库共用方案侧栏，可发现应用、查看图内左右电平、调整方案增益和静音、快速接到已有输出或定位画布节点。系统播放音量调用 `application.volume`，不写入方案增益；方案编辑仍走修订号事务。隐藏混音页或收起侧栏后停止应用轮询，节点库和画布保持挂载。[应用混音步骤](../guide.md#在-windows-接入一个应用的声音)
- Windows 常用设备选择列出 WASAPI 和跟随系统默认的绑定。高级区由 [`WindowsDevices.tsx`](../../web/src/WindowsDevices.tsx) 与 [`AsioPicker.tsx`](../../web/src/AsioPicker.tsx) 按需探测 KS／MME 或已安装的 ASIO 驱动，明确忙碌、超时、离线和当前构建缺少的后端。驱动探测完成后才提交设备选择；实际协商格式由流遥测提供，ASIO 缓冲由驱动面板设置。[接口与构建](../../native/windows/README.md#高级音频接口)
- [`NodeInfo.tsx`](../../web/src/NodeInfo.tsx) 在卡片顶部类型标题后、靠左显示两个 11px 信息图标，设备名称行只保留名称与整体收放按钮。悬停或键盘聚焦显示紧凑提示，例如「重采样：44.1kHz → 48kHz」「原生采样率：48kHz」「已连接：2/2」；双向处理节点分别显示输入与输出的已接通道数，异常额外显示原因。实体／虚拟设备采用已打开流的协商采样率，打开前显示待协商。文件输入采用探测的原始采样率，录音采用输出配置，分别按输入→方案与方案→输出显示转换。处理节点沿用方案时钟；旧版绑定总线也显示虚拟输出边界。
- 节点参数默认全部展开，仅名称旁的箭头整体收放。参数子树保持挂载，使用网格高度过渡，收起时设为 `inert`；电平与端口保持可见。静音、启用、旁通和布尔参数统一使用 `aria-pressed` 的文字边框按钮，增益复位并入同一行动作。[`NodeLevels.tsx`](../../web/src/NodeLevels.tsx) 以 −18／−6／−3／0 dBFS 分绿／黄／橙／红区间，峰值与削波语义不依赖强调色。
- 画布右下角的收起／展开图标控制节点库宽度动画，`catalogCollapsed` 随外观偏好保存。列表和表单保持挂载，收起时通过 `inert` 与 `aria-hidden` 退出交互和辅助功能导航；展开恢复搜索、草稿及滚动位置。React Flow 保持同一视野和选择，系统或应用开启减弱动态效果时直接收放。
- [`engine.ts`](../../web/src/engine.ts) 连接 Tauri 通道，接收引擎状态和遥测。设备、插件和统计页复用同一连接。控件通过[控制协议](engine.md) 提交编辑，引擎负责校验和持久化。
- [`RuntimeMetrics.tsx`](../../web/src/RuntimeMetrics.tsx) 在运行方案的停止按钮左侧以独立边框区域显示时长和延迟，与启停／设置区分开。悬停或聚焦展开开始时间、分项预算、路径及缺失数据，移入面板可继续阅读，离开或 Escape 收起。以引擎的单调运行时长为基准，在前端用 `performance.now()` 推进；重连重新取引擎快照，断线停止推算并标记待同步。窄画布优先保留指标和操作，方案名可省略；明细通过 Base UI Preview Card 在画布缩放之外定位，按窗口边缘避让并允许键盘滚动。时间和延迟的字段、生命周期与计算边界见[引擎参考](engine.md#方案运行时间与延迟预算)。
- 新增选框复用 `ChoiceSelect`，它基于 Base UI 处理键盘导航、选项分组和窗口边缘定位。画布内的菜单保持正常字号，模态对话框把菜单挂在自己的顶层。需要允许任意有效采样率时，用 `RateField` 同时提供数字输入和常用值。[选框](../../web/src/ChoiceSelect.tsx) · [采样率输入](../../web/src/RateField.tsx)
- [乌贼标志](../../icons/README.md)在导航和系统图标中使用同一份原画。开始运行时短暂摆鳍；悬停导航标识或关于页标识时，四条触手错开摆动三次后复位，离开再进入可重播。墨纹响应所选方案的主输出峰值；点选或新接的线提示信号方向。系统或应用减少动效时停止这些运动，保留静态选择和运行状态。

[`AppContextMenu.tsx`](../../web/src/AppContextMenu.tsx) 接管应用内容区的右键、Control 点击及 Shift+F10／菜单键。节点菜单提供折叠、静音、复位和移除；接线可以断开；空白画布可以在指针处添加输入／输出、撤销／重做、适配视野和打开方案设置。涉及图编辑的操作保留打开菜单时的修订号。文字字段优先提供编辑菜单，打开和关闭菜单保留焦点、选区与未提交草稿，临时移焦不会触发字段提交；在对话框内仍挂载到对应顶层。异步粘贴期间继续编辑会取消旧粘贴。桌面通过可选的 Tauri 官方 clipboard-manager 组件访问系统剪贴板，CLI 不包含此组件。macOS 系统菜单栏继续提供编辑快捷键和应用退出入口。

桌面在建立 WebView 前注入偏好，避免主题和语言闪回默认值；首次导入旧 localStorage 中缺失的分区，之后文件值优先。侧栏拖动合并写入，退出前排空保存队列；读写失败显示提示，损坏文件不覆盖。旧存档迁移及各平台 WebView 存储策略见[配置目录](configuration.md)。

## 设置

[`Settings.tsx`](../../web/src/Settings.tsx) 提供常规、快捷键、同步与备份、关于四个分区。侧栏底部的设置项向上展开子菜单，按钮和引擎状态留在底部；顶部模式显示分段选项卡，不显示面包屑。搜索跨分区匹配，Escape 清空；选项卡支持方向键及 Home／End。分类与查询由桌面壳持有，布局切换不重建正在编辑的设置内容。

常规设置使用 `ui-preferences.json` 的本机偏好存储，增加高对比度、100／110／125% 文字大小和启动页面。旧偏好缺少新字段时使用默认值；文字比例作用于节点、菜单及常规页面的字号，画布坐标和音频参数不变。高对比度增强边框与次要文字，保留强调色和音频语义。系统减弱动态设置继续生效。

### 语言

[`i18n.ts`](../../web/src/i18n.ts) 提供 `system | zh-CN | en`。桌面偏好存入 `ui-preferences.json` 的语言分区，普通浏览器预览使用 `cuttlefish.language`。跟随系统时按 `navigator.languages` 顺序选首个支持的中英文，其他语言使用英文。浏览器预览的 `storage` 和系统 `languagechange` 同步语言；切换只触发渲染，不重建引擎、画布或参数草稿。日期和数字通过 `Intl` 格式化。新增方案使用当前语言的建议名，已有用户名称保持原样。

界面文案以中文源文为键，英文目录位于 [`locales/en.ts`](../../web/src/locales/en.ts)，具名插值可调整语序，计数文案区分单复数。模块级目录保留源键，在渲染时调用 `t()`。[`displayNames.ts`](../../web/src/displayNames.ts) 仅处理应用拥有的默认名称，用户、设备和第三方名称保持原文。[`messages.ts`](../../web/src/messages.ts) 在显示边界适配既有引擎错误模板，保留路径和外部诊断；协议错误仍沿用原有字符串。

前端将解析后的语言传给 `set_desktop_language`；[`desktop/language.rs`](../../src/desktop/language.rs) 只保存进程内状态。macOS 原地更新已有菜单文字，保留事件 ID、快捷键和 AppKit hook，文件选择及诊断导出复用同一语言。添加翻译后运行 `npm run check:i18n --prefix web`；生产构建也会检查静态引用和全部占位符。动态目录的键需同时加入英文目录。

快捷键页复用 [`RecordingShortcuts.tsx`](../../web/src/RecordingShortcuts.tsx) 的系统录音键绑定、冲突提示和事务注册，另外列出实际可用的画布键盘操作。`⌘,`（其他平台 `Ctrl+,`）打开设置；macOS 应用菜单的「设置…」「关于 cuttlefish」通过桌面事件进入对应分区，并显示已隐藏的主窗口。

[`BackupSettings.tsx`](../../web/src/BackupSettings.tsx) 通过引擎的 `backup.*` 协议读取策略、创建备份、校验候选和提交恢复。文件选择仅交回路径；桌面不直接覆盖存档。确认恢复使用预览时的修订号，其他客户端改动后必须重新预览。恢复成功清除旧的画布选择与视野缓存，方案页回到列表。备份范围、日备份、保留及恢复事务见[引擎参考](engine.md)。

[`AboutSettings.tsx`](../../web/src/AboutSettings.tsx) 从 [`desktop/settings.rs`](../../src/desktop/settings.rs) 读取产品显示版本、系统架构、可执行文件与真实配置目录；录音目录复用媒体模块的默认路径。目录可打开或复制，CLI 命令携带当前配置文件路径，按平台引用程序路径。诊断导出包含版本、路径、设备名称、方案摘要、遥测和错误，省略完整接线图、媒体配置和系统快捷键；引擎断线时仍能保存错误报告。随附的音频组件许可使用源文件中的实际声明。

桌面文件与文件夹选择、诊断保存使用可选依赖 `rfd` 的原生对话框，主窗口作为父级。Linux 复用 Tauri 的 GTK 3；CLI 构建不引入此依赖。

## 打开、关窗和退出

双击 Windows 发布目录里的 `cuttlefish.exe` 打开桌面。**关于 → 命令行** 复制同目录 `cuttlefish-cli.exe` 的终端命令。FFmpeg 和插件探测进程在后台运行。

macOS 红钮隐藏主窗口，点击 Dock 图标可恢复原窗口。黄钮最小化，恢复后保留当前页面与画布。按 ⌘Q、选应用菜单中的「停止音频并退出 cuttlefish」或从 Dock 退出，都会请求停止音频。

Windows 的最小化、最大化／还原和关闭位于应用顶栏右侧。拖动顶栏空白处移动窗口，双击可最大化或还原。这些操作在顶部和侧栏导航中都可用。点击关闭或按 Alt+F4 会请求停止音频。[窗口控件](../../web/src/WindowControls.tsx)

有方案运行时，桌面读取最新状态并列出方案名称。取消或按 Escape 可继续运行。确认时携带该快照的修订号，有变更则刷新清单，避免误停刚启动的方案。引擎保存停止状态并等待所有流释放后，桌面才退出。保存失败时可在窗口中重试。

[`desktop.rs`](../../src/desktop.rs) 管理 Tauri 窗口、菜单、订阅和预览；[`native/macos/desktop.m`](../../native/macos/desktop.m) 接管 AppKit 的退出请求，同时保留 Tao 的窗口重开方法。[`desktop.ts`](../../web/src/desktop.ts) 负责前端就绪、退出确认和截图。`--screenshot <file.png>` 读取独立的只读快照，不启动引擎。

验收用打包应用、独立存档和非默认音频端点，见[验收记录](../VERIFICATION.md)。界面参考 [Magpie v0.1.5297 桌面壳](https://github.com/yetone/magpie/blob/v0.1.5297/docs/subsystems/gui-shell.md)。
