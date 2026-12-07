# 默认配置目录与旧数据迁移

三平台的新默认存档为 `~/.config/cuttlefish/Boards.ron`。绝对路径的 `XDG_CONFIG_HOME` 会在 macOS、Windows、Linux 上替换 `~/.config`；空值或相对路径按 XDG 规则忽略。Windows 的 `~` 使用用户主目录。显式 `--config` 始终选择指定文件，不触发默认目录扫描或迁移，其 Extensions、Backups 和旁置设置仍与该存档相邻。

默认目录集中保存接线存档、方案／效果预设、Extensions 扩展库、Backups、本机备份策略、录音快捷键和界面偏好。已有的额外插件搜索目录、系统安装的 VST3／CLAP／Audio Unit 和外部媒体路径保持原位置。录音文件继续使用用户选择的路径及 Music 默认目录。

## 闲置旧目录整目录迁移，在用引擎继续原会话

[`config/migration.rs`](../../src/config/migration.rs) 在默认入口查找平台旧目录：macOS 的 `~/Library/Application Support/{cuttlefish,SoundRouter}`、Windows 的 `%APPDATA%/{cuttlefish,SoundRouter}`，以及 Linux 当前配置根目录中的 `SoundRouter`。迁移串行化，并使用与引擎完全相同的存档所有权锁；判断不依赖 PID、socket 文件是否残留或是否已写出 Boards.ron。

旧引擎持有存档时，默认 CLI／桌面继续返回旧路径，不复制、移动或启动另一份存档。停止该引擎后，下次默认启动才迁移。多份默认存档同时被引擎使用时，入口列出路径并要求用 `--config` 连接指定会话。

迁移先校验旧 Boards.ron，再把整个目录原子重命名到新位置。扩展、备份、快捷键、权限、相对链接和其他旁置文件一起移动。Unix 在旧目录创建符号链接，Windows 创建不要求开发者模式或符号链接权限的目录 junction。旧路径中的绝对插件引用和备份路径继续有效，旧版启动器与新版通过同一规范路径连接同一个写入者。已经创建但未运行的客户端重新连接时跟随兼容链接；缓存旧规范路径的服务器会拒绝启动，防止跨迁移使用旧锁。

目标为空目录时可以接收迁移；目标已经有独立数据，或两份旧目录均有数据时，列出全部目录并停止自动迁移，不覆盖或合并。通过 `--config` 可以继续使用任意一份。自定义旧目录符号链接要求明确选择原存档。迁移不跨卷复制；`XDG_CONFIG_HOME` 指到另一卷等导致重命名失败时，原数据保留，错误附原路径与显式入口。

`.legacy-location.json` 随目录记录已选的新旧位置。目录已经重命名而兼容链接尚未创建时，下次启动会按记录恢复链接；记录的路径必须与本轮的目标及平台旧目录相符。链接创建失败会回退目录重命名；回退遇到其他进程创建的旧路径时保留两边，错误指出原数据实际位置。

## 界面偏好以文件为准，首次导入旧 localStorage

[`desktop/settings.rs`](../../src/desktop/settings.rs) 提供与当前存档相邻的 `ui-preferences.json`。文件格式为 `{version:1, appearance:object|null, language:"system"|"zh-CN"|"en"|null}`。界面内容和字段清理仍由前端负责；原生层检查字段类型、语言、版本及 64 KiB 限制。读取错误和未知格式会返回错误，保存不会覆盖损坏文件。保存使用旁置文件锁及同步后的原子替换，局部更新不会清除另一分区。

| 接口 | 行为 |
| --- | --- |
| `load_desktop_preferences()` | 返回上述对象；首次无文件时返回 `null`，不创建存档。 |
| `save_desktop_preferences({patch:{appearance?,language?}})` | 合并指定分区并返回保存结果；字段的 `null` 表示清空该分区。无参数指定路径，始终使用当前桌面存档的目录。 |
| Rust `settings::load_preferences(store)` | 建立 WebView 前读取，供 initialization script 注入初值。 |
| Rust `settings::webview_data_directory(store)` | 外观、语言都已导入时，在 Windows／Linux 返回该目录的 `WebView/`；首次导入前和 macOS 返回 `None`。 |
| Rust `settings::webview_is_incognito(store)` | 外观、语言都已导入时，在 macOS 返回 `true`；首次导入前和 Windows／Linux 返回 `false`。传给 builder 的 `.incognito(...)`。 |

桌面在建立 WebView 前读取文件，通过 `__CUTTLEFISH_PREFERENCES__` 注入给前端；文件不存在时保留既有 WebView 数据目录。前端第一次启动从旧 localStorage 同时读取 appearance 与 language，并调用保存接口。以后读取文件值，修改时写文件，localStorage 仅作为浏览器预览和首次导入来源。文件存在且某分区为空时，只对该分区导入；不能用旧 localStorage 覆盖已经存在的文件值。主窗口渲染前同步读取注入值，避免默认主题先闪现或默认值先覆盖存量偏好。读取错误时保留原 WebView 策略并显示错误，应用仍能打开且不会自动覆盖损坏文件。偏好修改按 180 ms 合并保存，确认退出前排空保存队列。

Tauri 2.12.7 / Wry 0.57.4 中，Windows WebView2 和 Linux WebKitGTK 支持自定义 dataDirectory。macOS WKWebView 不支持任意目录；`data_store_identifier` 只选择系统 Library 容器中的持久存储，不能把它迁到配置根。两项偏好成功保存后，下一次建窗通过 `.incognito(true)` 使用 `WKWebsiteDataStore::nonPersistentDataStore`，外观和语言从偏好文件恢复。首次导入或某分区仍为空时，继续原持久存储；保存失败或文件损坏不会提前切换。Windows／Linux 同样在首次导入完成后的下次建窗切到 `WebView/`。存储策略只在创建 WebView 时应用，不要求重建当前窗口，也不重启音频。

建窗时同时应用 `webview_is_incognito` 和 `webview_data_directory` 的结果。macOS 后续会话使用非持久浏览器数据，迁入前遗留的 WebKit 网站数据与系统缓存仍在系统管理的 Library 位置，本轮不删除。应用需要持久保存的语言／外观等配置由 `ui-preferences.json` 承担；不能将缓存描述为已搬到 `~/.config/cuttlefish`。前端在桌面环境读写文件，localStorage 仅用于首次迁入和普通浏览器预览。

迁移回归使用临时主目录和独立存档，不连接或停止用户默认引擎：`cargo test --locked config::`、`cargo test --locked desktop::settings::tests` 和 `cargo test --locked --test config_migration`。
