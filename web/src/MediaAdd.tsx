import { t } from './i18n'
import { useEffect, useRef, useState } from 'react'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { FileAudio, Plus } from 'lucide-react'
import { Toggle } from './controls'
import { desktop, messageOf } from './engine'
import type { MediaEdit } from './media'
import type { Profile } from './protocol'
import type { MediaCapabilities } from './media'
import { MediaEncoding, recordingDraft, recordingFields, type RecordingDraft } from './MediaEncoding'

export function MediaAdd({ mode, profile, capabilities, disabled, add }: {
  mode: 'input' | 'output'; profile: Profile; capabilities?: MediaCapabilities; disabled: boolean
  add: (edit: Extract<MediaEdit, { op: 'source.add' | 'recorder.add' }>) => Promise<void>
}) {
  const input = mode === 'input'
  const [path, setPath] = useState('')
  const defaultSet = useRef(false)
  const [channels, setChannels] = useState(String(profile.nodes.find(n => n.kind === 'bus')?.channels ?? 2))
  const [recording, setRecording] = useState<RecordingDraft>(() => recordingDraft())
  const [looped, setLooped] = useState(false)
  const [dropError, setDropError] = useState('')
  useEffect(() => {
    if (input || defaultSet.current || !capabilities?.recording_directory) return
    defaultSet.current = true
    const dir = capabilities.recording_directory.replace(/[\\/]$/, '')
    const paths = new Set(profile.nodes.flatMap(n => n.kind === 'monitor' && n.recorder ? [n.recorder.path] : []))
    let name = `${dir}/recording.wav`
    for (let i = 2; paths.has(name); i++) name = `${dir}/recording-${i}.wav`
    setPath(old => old || name)
  }, [input, capabilities?.recording_directory, profile.nodes])
  useEffect(() => {
    if (!input || !desktop) return
    let active = true
    const listen = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (!active || payload.type !== 'drop') return
      if (payload.paths.length !== 1) { setDropError(t("请一次拖入一个音频文件。")); return }
      setDropError(''); setPath(payload.paths[0])
    })
    void listen.catch(e => { if (active) setDropError(t("拖入文件不可用，请粘贴路径。{value}", { value: messageOf(e) })) })
    return () => { active = false; void listen.then(off => off()).catch(() => {}) }
  }, [input])
  const extension = path.trim().split('.').pop()?.toLowerCase() ?? ''
  const max = extension === 'mp3' ? 2 : ['opus', 'flac', 'aac', 'm4a'].includes(extension) ? 8 : 32
  const missing = capabilities && (!capabilities.ffmpeg ? 'ffmpeg' : input && !capabilities.ffprobe ? 'ffprobe' : '')
  return <form onSubmit={e => {
    e.preventDefault()
    if (disabled || missing || !path.trim()) return
    void add(input ? { op: 'source.add', id: profile.id, source_kind: 'file', path: path.trim(), looped }
      : { op: 'recorder.add', id: profile.id, path: path.trim(), channels: Number(channels), ...recordingFields(path.trim(), recording) })
  }}>
    <label className="form-field">{input ? t("音频文件") : recording.timestamped ? t("保存路径与文件名前缀") : t("录音文件")}<input required autoFocus spellCheck={false} disabled={disabled} value={path} onChange={e => { defaultSet.current = true; setPath(e.target.value); if (recording.append) setRecording({ ...recording, append: false }) }} placeholder={input ? t("拖入文件，或粘贴完整路径") : t("输入录音文件的完整路径，含扩展名")} /></label>
    <p className="help-text">{input ? t('WAV、FLAC、AIFF、MP3、Opus、AAC') : t("扩展名决定录音格式：.wav、.flac、.aiff、.mp3、.opus、.aac 或 .m4a。")}</p>
    {input ? <Toggle label={t("循环播放")} checked={looped} onChange={setLooped} disabled={disabled} /> : <label className="form-field">{t("录音通道数")}<input type="number" required min={1} max={max} value={channels} onChange={e => setChannels(e.target.value)} disabled={disabled} /></label>}
    {!input && <MediaEncoding path={path.trim()} draft={recording} change={setRecording} engineRate={profile.sample_rate} disabled={disabled} />}
    {!input && <p className="help-text">{t("接好通道后，在节点内开始录音。")}</p>}
    {dropError && <p className="warning message" role="alert">{dropError}</p>}
    {missing && <p className="warning message" role="alert">{t("引擎找不到 {missing}。请将 FFmpeg 工具链加入引擎的 PATH。", { missing })}</p>}
    <div className="dialog-actions"><button className="button primary" disabled={disabled || !!missing || !path.trim()}>{input ? <FileAudio size={14} /> : <Plus size={14} />}{input ? t("添加输入") : t("添加录音输出")}</button></div>
  </form>
}
