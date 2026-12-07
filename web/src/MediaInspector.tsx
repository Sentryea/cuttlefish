import { t } from './i18n'
import { useState } from 'react'
import { Circle, Pause, Play, RotateCcw, Square } from 'lucide-react'
import { ButtonToggle } from './controls'
import type { Commit } from './engine'
import type { CanvasNode, Profile, StreamStats } from './protocol'
import type { FileSettings, RecorderSettings } from './media'
import { MediaEncoding, recordingDraft, recordingFields, type RecordingDraft } from './MediaEncoding'
import './recording.css'

function time(ms: number) {
  const seconds = Math.max(0, ms) / 1000
  return `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}.${Math.floor(ms % 1000 / 100)}`
}

type Props = { profile: Profile; node: CanvasNode; stream?: StreamStats; commit: Commit; disabled: boolean }
export function MediaInspector(props: Props) {
  const { node } = props
  if (node.kind === 'source' && node.file) return <PlayerControls key={node.id} {...props} file={node.file} />
  if (node.kind === 'monitor' && node.recorder) return <RecorderControls key={JSON.stringify([node.id, node.recorder])} {...props} enabled={node.enabled} settings={node.recorder} />
  return null
}

function PlayerControls({ profile, node, stream, commit, disabled, file }: Props & { file: FileSettings }) {
  const [scrub, setScrub] = useState<number | null>(null)
  const [seconds, setSeconds] = useState('')
  const transport = (value: { paused?: boolean; looped?: boolean; position_ms?: number }) => commit({ op: 'media.transport', id: profile.id, node: node.id, ...value })
  const position = stream?.media?.position_ms ?? file.position_ms
  const ended = !!stream?.media?.ended
  const seek = () => { if (scrub !== null) void transport({ position_ms: scrub }); setScrub(null) }
  return <section className="node-player" aria-label={t("文件播放")}>
    <div className="field-row"><button className="button" disabled={disabled} onClick={() => void transport(ended ? { position_ms: 0, paused: false } : { paused: !file.paused })}>
      {file.paused || ended ? <Play size={13} /> : <Pause size={13} />}{ended ? t("重播") : file.paused ? t("播放") : t("暂停")}</button>
      <span className="format-line" style={{ fontVariantNumeric: 'tabular-nums' }}>{time(scrub ?? position)}{file.duration_ms !== null && ` / ${time(file.duration_ms)}`}</span></div>
    {file.duration_ms !== null ? <div className="value-control"><input type="range" aria-label={t("播放位置")} aria-valuetext={time(scrub ?? position)} min={0} max={file.duration_ms} step={1} value={scrub ?? Math.min(position, file.duration_ms)} disabled={disabled || !file.duration_ms}
      onChange={e => setScrub(Number(e.target.value))} onPointerUp={seek} onKeyUp={seek} onBlur={seek} /></div>
    : <form className="text-commit" onSubmit={e => { e.preventDefault(); void transport({ position_ms: Math.round(Number(seconds) * 1000) }) }}><input required aria-label={t("跳转位置（秒）")} placeholder={t("位置（秒）")} type="number" min={0} step="0.001" value={seconds} disabled={disabled} onChange={e => setSeconds(e.target.value)} /><button className="button" disabled={disabled || !seconds}>{t("跳转")}</button></form>}
    <div className="node-actions"><ButtonToggle label={t("循环播放")} checked={file.looped} disabled={disabled} onChange={looped => void transport({ looped })} />
    <button className="button" disabled={disabled} onClick={() => void transport({ position_ms: 0 })}><RotateCcw size={13} />{t("回到开头")}</button></div>
    <section className="node-section"><h3>{t("文件路径")}</h3><p className="file-path">{file.path}</p></section>
  </section>
}

function RecorderControls({ profile, node, stream, commit, disabled, settings, enabled }: Props & { settings: RecorderSettings; enabled: boolean }) {
  const { path } = settings
  const policy = settings.policy ?? { mode: 'complete', seconds: 30 }
  const [recording, setRecording] = useState<RecordingDraft>(() => recordingDraft(settings))
  const [draft, setDraft] = useState(path)
  const fields = recordingFields(draft.trim(), recording)
  const changed = draft.trim() !== path || fields.append !== settings.append || fields.sample_rate !== settings.sample_rate ||
    (fields.wav_encoding !== undefined && fields.wav_encoding !== settings.wav_encoding) || fields.timestamped !== (settings.timestamped ?? false) ||
    fields.policy.mode !== policy.mode || fields.policy.seconds !== policy.seconds
  const phase = stream?.media?.recording
  const active = profile.enabled && enabled
  const locked = disabled || active || phase === 'finalizing'
  const label = active ? t("停止录音") : enabled ? t("取消待录") : profile.enabled ? t("开始录音") : t("准备录音")
  const recordingState = ({ starting: t("正在打开文件"), recording: t("录音中"), finalizing: t("正在写入文件尾"), saved: t("录音已保存"), failed: t("录音失败") } as const)[phase ?? 'starting']
  return <section className="node-player" aria-label={t("文件录音")}><div className="field-row"><button className="button" disabled={disabled || phase === 'finalizing' || changed} onClick={() => void commit({ op: 'node.update', id: profile.id, node: node.id, patch: { enabled: !enabled } })}>{enabled ? <Square size={12} /> : <Circle size={12} />}{label}</button><span style={{ fontVariantNumeric: 'tabular-nums' }}>{time(stream?.media?.position_ms ?? 0)}</span></div>
    {phase && <p className="help-text" role="status">{recordingState}</p>}
    {policy.mode === 'recent' && <p className="help-text">{t("保留最近 {seconds} 秒", { seconds: policy.seconds })}</p>}
    {!!stream?.media?.saved_files && <p className="help-text">{policy.mode === 'segmented' ? t('已保存 {count} 段', { count: stream.media.saved_files }) : t('已保存 {count} 个文件', { count: stream.media.saved_files })}</p>}
    {stream?.media?.recording_path && <section className="node-section"><h3>{phase === 'saved' ? t("已保存文件") : t("当前文件")}</h3><p className="file-path">{stream.media.recording_path}</p></section>}
    {!profile.enabled && enabled && <p className="help-text">{t("启动方案后开始录音。")}</p>}
    <section className="node-section recording-settings"><h3>{t("录音设置")}</h3><form onSubmit={async e => {
    e.preventDefault(); if (!locked && draft.trim() && changed) await commit({ op: 'recorder.path', id: profile.id, node: node.id, path: draft.trim(), ...fields })
  }}><label className="form-field">{recording.timestamped ? t("保存路径与文件名前缀") : t("录音文件")}<input required aria-label={t("录音文件路径")} value={draft} disabled={locked} spellCheck={false} title={path} onChange={e => { setDraft(e.target.value); if (recording.append) setRecording({ ...recording, append: false }) }} /></label>
    <MediaEncoding path={draft.trim()} draft={recording} change={setRecording} engineRate={profile.sample_rate} disabled={locked} />
    {changed && <button className="button" disabled={locked || !draft.trim()}>{t("保存录音设置")}</button>}
  </form></section>
    {phase === 'saved' && !settings.append && !settings.timestamped && <p className="help-text">{t("录下一段时，可更改文件名{value}。", { value: /\.(wav|aiff?)$/i.test(path) ? t("或选择追加") : '' })}</p>}
  </section>
}
