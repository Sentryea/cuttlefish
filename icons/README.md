# cuttlefish 图标

在 macOS 的仓库根目录运行 `python3 icons/generate.py`，即可重新生成打包用的 `icon.png`（1024 × 1024、RGBA）、`icon.icns`、`icon.ico` 和网页标签图标。脚本使用 Python 标准库和系统自带的 `sips`、`iconutil`。

- `cuttlefish.svg` 是黑白原画，也是桌面侧栏和顶栏共用的标识。`fin`、`arms` 和 `bands` 分别控制侧鳍、腕足和墨纹。打包图标使用白色圆角底板配黑色标志，窗口内嵌标志根据主题反相。
- `cuttlefish-small.svg` 为 16–32 像素重绘：放大眼睛、减少墨纹、拉开腕足间距。ICNS 包含 16 至 512 点的标准及 Retina 表示；ICO 包含 16、20、24、32、40、48、64、128、256 像素。
