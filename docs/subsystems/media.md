# 从音频文件接线到录音文件

在空白方案的 **节点库 → 输入 → 音频文件** 中粘贴完整路径，也可以把文件拖进当前窗口。每个源通道都有自己的画布端口。再从 **输出 → 录音文件** 选择文件名前缀和通道数：录音器默认关闭，先接线，再在录音节点点 **准备录音** 并启动方案；方案已经运行时点 **开始录音**。不需要绑定虚拟设备或接入扬声器。

文件可以像硬件输入一样经过效果和总线，也可以直接接到录音通道。主增益、静音及录音器增益同样生效。文件源的 **暂停** 冻结当前游标，继续播放从同一帧恢复；进度条可跳转，**回到开头** 和 **循环播放** 作用于该节点，不影响其他来源。停止整个方案会关闭播放器；再次启动从上次设置的跳转位置开始。EOF 后该端口输出静音，录音器不会擅自停录其他输入。

## 默认目录、最近片段与分段录制

新录音节点默认使用系统音乐目录下的 `cuttlefish/records/recording.wav`，这台 Mac 对应 `/Users/scy/Music/cuttlefish/records/recording.wav`。首次添加时创建应用的录音目录。可修改完整路径；其他目录需要事先存在。`io.list.media.recording_directory` 返回引擎解析出的目录。

新节点默认开启 **文件名加入时间戳**。例如前缀 `recording.wav` 会生成 `recording_2026-12-07_14-30-00.123+0800.wav`，时间表示本次开始收录的本地时间，并包含时区。再次启停会生成新文件，重名时增加后缀。旧节点继续使用原来的固定文件名与追加设置。

**录音设置 → 录音方式** 提供三种选择，时长范围是 1–86400 秒：

- **完整录制** 保存开始至停止的全部音频。
- **仅保留最近一段** 在录制期间使用有界的磁盘环形缓冲，停止时仅编码最后 N 秒。不足 N 秒则保存已有内容。计时器仍显示本次已运行的总时长。
- **按时长分段保存** 从本次收录第一帧起算，按方案时钟的完整帧数切分；每段用该段起点时间命名。已完成段即时发布，停录后封尾最后不足一段的内容。这个模式始终使用时间戳文件名。

`recorder.add` / `recorder.path` 接受 `timestamped: true` 和 `policy: {mode: "complete" | "recent" | "segmented", seconds: 30}`。旧存档缺省为完整录制、固定文件名。省略这些字段的 `recorder.path` 保留原值。追加录音只用于完整录制且关闭时间戳的 WAV / AIFF。

在 **设置 → 录音快捷键** 配置独立的开始键、停止键。它们是系统全局快捷键，窗口最小化或红钮关闭后仍可操作当前选中方案的全部录音节点。开始键会同时准备这些节点并运行方案；停止键只停录音，其他路由继续。快捷键默认留空，按住不会重复触发；注册冲突会显示错误并恢复原设置。配置保存在当前 `--config` 同目录的 `recording-shortcuts.json`。

对应的引擎事务为 `recording.start` / `recording.stop`，接受方案 `id` 与 `expected_revision`。开始前先校验全部录音目标，失败时不部分启用；保存成功后才改变运行状态。前一段正在封尾时需要等待结束。节点仍可分别控制，快捷键的开始和停止不进入接线撤销历史。

## 格式与工具

引擎使用本机 `ffmpeg` 编解码；添加文件输入还用 `ffprobe` 读取第一个音频流的声道、采样率和时长。`io list` 的 `media.ffmpeg` / `media.ffprobe` 分别报告工具可用性。工具须在引擎进程的 `PATH` 中；macOS 也识别 Homebrew 的 `/opt/homebrew/bin` 和 `/usr/local/bin`。这些工具都不影响普通设备接线。

| 录音扩展名 | 编码 | 通道数 |
| --- | --- | --- |
| `.wav` | 16 位 PCM、24 位 PCM（默认）或 32 位浮点；大文件使用 RF64 | 1–32 |
| `.flac` | FLAC | 1–8 |
| `.aif` / `.aiff` | 24 位 PCM，受 AIFF 4 GiB 容器大小限制 | 1–32 |
| `.mp3` | MP3，需 `libmp3lame` | 1–2 |
| `.opus` | Ogg Opus，需 `libopus` | 1–8 |
| `.aac` / `.m4a` | AAC，分别使用 ADTS / MPEG-4 容器 | 1–8 |

解码器按当前方案的采样率输出 1–32 个通道。录音的**输出采样率（Hz）**留空时跟随方案，填入数值时由编码工作线程重采样。Opus 文件固定为 48 kHz。MP3 与 AAC 接受各自编码器支持的采样率，例如 96 kHz 方案可选 48 kHz 导出 MP3。`media.position_ms` 使用方案时钟和实际播放或收录的帧数。追加时显示本次录音时长。

## CLI：在不打开桌面的情况下录一段

以下示例使用 `jq` 并连接指定存档。选一个已有的**空白、已停止**方案，将 `FILE` 指向双声道本机音频，`TAKE` 指向一个尚不存在的文件。`id=1` 可换成 `status --json` 中的方案 ID。

```sh
FILE='/absolute/path/source.flac'
TAKE='/absolute/path/take-01.wav'
STORE='/absolute/path/Boards.ron'
id=1
cf() { cuttlefish --config "$STORE" --no-virtual-devices "$@"; }
cf engine start --json >/dev/null
edit() {
  local revision
  revision=$(cf status --json | jq .revision) || return
  cf request "$(jq -c --argjson r "$revision" --argjson id "$id" '. + {expected_revision:$r,id:$id}' <<<"$1")"
}
source_node=$(edit "$(jq -nc --arg p "$FILE" '{op:"source.add",source_kind:"file",path:$p,paused:true}')" |
  jq -r --argjson id "$id" '.profiles[]|select(.id==$id)|[.nodes[]|select(.file)]|last.id')
take_node=$(edit "$(jq -nc --arg p "$TAKE" '{op:"recorder.add",path:$p,channels:2,wav_encoding:"pcm24"}')" |
  jq -r --argjson id "$id" '.profiles[]|select(.id==$id)|[.nodes[]|select(.recorder)]|last.id')
for ch in 0 1; do
  edit "$(jq -nc --arg src "$source_node" --arg dst "$take_node" --argjson ch "$ch" \
    '{op:"wire.connect",from:{node:$src,channel:$ch},to:{node:$dst,channel:$ch}}')" >/dev/null
done
edit "$(jq -nc --arg n "$take_node" '{op:"node.update",node:$n,patch:{enabled:true}}')" >/dev/null
cf profile start "$id"
edit "$(jq -nc --arg n "$source_node" '{op:"media.transport",node:$n,paused:false}')" >/dev/null
```

`wire.connect` / `wire.disconnect` 的 `from`、`to` 都是 `{node,channel}`，通道从 0 起算。`media.transport` 接受可组合的 `paused`、`looped`、`position_ms`；显式跳到相同位置仍会重新定位。`node.file.position_ms` 是存档里的起点，`sync.telemetry.streams[].media.position_ms` 才是播放头。`ended` 表示最后一块也已经播放完。

```sh
# 停止此录音，其他路由继续。
edit "$(jq -nc --arg n "$take_node" '{op:"node.update",node:$n,patch:{enabled:false}}')" >/dev/null
cf request "$(jq -nc --argjson id "$id" '{op:"sync",profile_id:$id}')" |
  jq --arg n "$take_node" '.telemetry.streams[]|select(.node==$n)|{frames,media,error}'
```

`media.recording` 从 `starting`、`recording` 到 `finalizing`，**`saved` 表示文件已发布**。`recording_path` 返回当前或最后一个目标文件，`saved_files` 返回本次已经发布的文件数；分段中的当前文件可能还在恢复目录中。`failed` 的 `error` 给出原因和素材的位置。`recorder.path` 可为同一个节点选择下一次录音的文件、WAV 位深和输出采样率。`engine stop` 会等待所有媒体工作线程和子进程退出。

## 在已有 WAV 或 AIFF 后继续录音

在创建录音文件时或停止录音后的节点中，选择 **完整录制**，关闭 **文件名加入时间戳**，输入已有文件的路径，将 **写入方式** 设为 **追加到已有文件**。通道数、输出采样率和 PCM 格式须与目标一致。WAV 支持 16 位 PCM、24 位 PCM 和 32 位浮点，AIFF 支持 24 位大端 PCM。添加或保存设置时会显示格式不匹配的具体原因，开始收音前还会重新检查目标。

例如，要在同一个 48 kHz、双声道、24 位 WAV 后继续录音，先保存下列设置，再启用节点。`TAKE` 是已存在的 WAV。

```sh
edit "$(jq -nc --arg n "$take_node" --arg p "$TAKE" \
  '{op:"recorder.path",node:$n,path:$p,append:true,sample_rate:48000,wav_encoding:"pcm24"}')"
```

`recorder.add` 接受相同的录音选项。CLI 省略 `timestamped` 时采用固定文件名的新建模式，目标已存在时会报错。改名后的目标默认关闭追加。`recorder.path` 省略 `sample_rate` 会沿用节点原设置，传 `null` 恢复跟随方案。

## 文件保护和恢复

录音先进入目标旁的私有恢复目录，例如 `目标目录/.take-01.wav.cuttlefish-take/take-01.wav`。停止录音后，引擎排空已接收的连续帧，等待编码器封尾并同步文件。新建模式通过硬链接发布，任何同名文件或符号链接都会阻止发布，封尾的录音可从恢复目录复制出来。

追加模式先单独录下新片段，停录后才复制原文件并拼接 PCM 数据。旧样本和音频块前后的标记都会保留。拼接文件封尾后，引擎将原文件保留在同目录的 `take-01.before-append.wav`，重名时依次使用 `-2`、`-3`。请为原版、新片段和拼接文件留足磁盘空间，确认成品后可自行归档或删除旧版。

录音期间原件被修改或同名替换时，引擎停止发布，把新片段留在恢复目录。如果其他程序恰在封尾发布的两次移动之间抢占了目标名，目标名归该程序，错误信息给出移出的文件位置。持有原文件句柄的程序在发布后继续写入时，写入对应保留下来的原版。

遇到磁盘或编码器故障、写入速度跟不上时，不会把少了一段的录音发布为成功：节点显示错误，恢复目录保留已写素材及 `ffmpeg.log`。先处理或另存这些文件，再使用相同名字；程序不会清理先前会话留下的目录。进程被强制终止时，容器可能来不及封尾。正常停止录音、方案或引擎都走完整的收尾路径。

最近片段的恢复目录中保留 `recent.f32le` 和 `recent.json`，后者记录输入采样率、声道数、环形容量、写入位置和有效长度。填满后从写入位置读取至文件尾，再接文件头，才能恢复按时间排列的 PCM。位置每秒保存一次，正常停止时再保存最终位置；强制终止后的最新一秒可能无法按该检查点准确排序。正常编码和发布成功后才清理这两个临时文件。分段录音已经发布的段在后续失败时继续保留。

[`audio/media/`](../../src/audio/media) 中的文件工作线程独占磁盘和子进程；解码队列和录音队列都设有上限。混音线程只读取已解码的帧、投递混音结果，不等磁盘，不把文件借作硬件时钟。解码未及时就绪时暂时补静音，游标不跳过素材，`dropouts` 记录播放中的缺块。实时设备回调不执行媒体 I/O。
