import { t } from './i18n'
import { ChoiceSelect } from './ChoiceSelect'
import { RateField } from './RateField'
import { ButtonToggle } from './controls'
import type { RecorderSettings, RecordingMode, WavEncoding } from './media'

export type RecordingDraft = { encoding: WavEncoding; append: boolean; rate: string; timestamped: boolean; mode: RecordingMode; seconds: string }
export function recordingDraft(settings?: RecorderSettings): RecordingDraft {
  return { encoding: settings?.wav_encoding ?? 'pcm24', append: settings?.append ?? false, rate: settings?.sample_rate?.toString() ?? '', timestamped: settings ? settings.timestamped ?? false : true, mode: settings?.policy?.mode ?? 'complete', seconds: String(settings?.policy?.seconds ?? 30) }
}
export function recordingFields(path: string, draft: RecordingDraft) {
  return {
    ...(/\.wav$/i.test(path) ? { wav_encoding: draft.encoding } : {}),
    append: /\.(wav|aiff?)$/i.test(path) && draft.append && draft.mode === 'complete' && !draft.timestamped,
    sample_rate: draft.rate ? Number(draft.rate) : null,
    timestamped: draft.timestamped || draft.mode === 'segmented',
    policy: { mode: draft.mode, seconds: Number(draft.seconds) },
  }
}
export function MediaEncoding({ path, draft, change, engineRate, disabled }: {
  path: string; draft: RecordingDraft; change: (draft: RecordingDraft) => void; engineRate?: number; disabled: boolean
}) {
  const wav = /\.wav$/i.test(path), aiff = /\.aiff?$/i.test(path), opus = /\.opus$/i.test(path)
  return <>
    <label className="form-field">{t("录音方式")}<ChoiceSelect<RecordingMode> label={t("录音方式")} disabled={disabled} value={draft.mode}
      onChange={mode => change({ ...draft, mode, append: mode === 'complete' && draft.append, timestamped: mode === 'segmented' || draft.timestamped })}
      options={[{ value: 'complete', label: t("完整录制") }, { value: 'recent', label: t("仅保留最近一段") }, { value: 'segmented', label: t("按时长分段保存") }]} /></label>
    {draft.mode !== 'complete' && <label className="form-field">{draft.mode === 'recent' ? t("保留最近（秒）") : t("每段时长（秒）")}<input aria-label={draft.mode === 'recent' ? t("保留最近秒数") : t("每段时长秒数")} required type="number" min={1} max={86400} step={1} disabled={disabled} value={draft.seconds} onChange={e => change({ ...draft, seconds: e.target.value })} /></label>}
    {draft.mode === 'recent' && <p className="help-text">{t("停止录音时保存最后 {value} 秒；录制不足时保存已有内容。", { value: draft.seconds || 'N' })}</p>}
    {draft.mode === 'segmented' && <p className="help-text">{t("从本次录制开始计时。每段按起始时间命名，停止时保存最后一段。")}</p>}
    <ButtonToggle label={t("文件名加入时间戳")} checked={draft.timestamped || draft.mode === 'segmented'} disabled={disabled || draft.mode === 'segmented'} onChange={timestamped => change({ ...draft, timestamped, append: timestamped ? false : draft.append })} />
    {draft.timestamped && <p className="help-text">{t("使用文件名作为前缀，每次录制生成新文件。")}</p>}
    {wav && <label className="form-field">{t("WAV 位深")}<ChoiceSelect<WavEncoding> label={t("WAV 位深")} disabled={disabled} value={draft.encoding} onChange={encoding => change({ ...draft, encoding })}
      options={[{ value: 'pcm16', label: t("16 位 PCM") }, { value: 'pcm24', label: t("24 位 PCM") }, { value: 'float32', label: t("32 位浮点") }]} /></label>}
    <RateField label={t("输出采样率（Hz）")} min={opus ? 48000 : /\.(aac|m4a)$/i.test(path) ? 7350 : 8000} max={opus ? 48000 : 192000} disabled={disabled}
      placeholder={opus ? '48000 · Opus' : t("跟随方案{value}", { value: engineRate ? ` · ${engineRate}` : '' })} value={draft.rate} onChange={rate => change({ ...draft, rate })}
      rates={opus ? [48000] : [16000, 32000, 44100, 48000, 96000, 192000]} />
    {(wav || aiff) && draft.mode === 'complete' && !draft.timestamped && <label className="form-field">{t("写入方式")}<ChoiceSelect label={t("写入方式")} value={draft.append ? 'append' : 'new'} disabled={disabled} onChange={v => change({ ...draft, append: v === 'append' })}
      options={[{ value: 'new', label: t("新建文件") }, { value: 'append', label: t("追加到已有文件") }]} /></label>}
    {draft.append && (wav || aiff) && <p className="help-text">{t("选择与原文件相同的通道数、采样率和位深{value}。追加成功后会在同一目录保留原版。", { value: aiff ? t("（AIFF 为 24 位 PCM）") : '' })}</p>}
  </>
}
