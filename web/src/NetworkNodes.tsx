import { t } from './i18n'
import { useState } from 'react'
import { Plus } from 'lucide-react'
import { ChoiceSelect } from './ChoiceSelect'

export type NetworkDirection = 'receive' | 'send'
export type NetworkSettings = {
  address: string; port: number; channels: number; sample_rate: number
  codec: 'pcm-f32' | 'pcm-i16' | 'opus'
  opus_bitrate_kbps?: number; opus_application?: 'voip' | 'audio' | 'low-delay'
}
export type NetworkEdit =
  | { op: 'network.add'; id: number; direction: NetworkDirection; settings: NetworkSettings }
  | { op: 'network.update'; id: number; node: string; settings: NetworkSettings }

const defaults: Required<NetworkSettings> = {
  address: '127.0.0.1', port: 5004, channels: 2, sample_rate: 48000, codec: 'pcm-f32',
  opus_bitrate_kbps: 96, opus_application: 'audio',
}
type Base = { direction: NetworkDirection; disabled: boolean }
type Change = (settings: NetworkSettings) => Promise<unknown>

function NetworkForm({ direction, settings, disabled, submit, action, creating, unconfigured }: Base & {
  settings: NetworkSettings; submit: Change; action: string; creating?: boolean; unconfigured?: boolean
}) {
  const initial = { ...defaults, ...settings }
  const [draft, setDraft] = useState(initial)
  const receive = direction === 'receive'
  const sendOpus = !receive && draft.codec === 'opus'
  const effective = { ...draft, sample_rate: sendOpus ? 48000 : draft.sample_rate }
  const numeric = (label: string, key: 'port' | 'channels' | 'sample_rate' | 'opus_bitrate_kbps', min: number, max: number) =>
    <label className="form-field">{label}<input type="number" required min={min} max={max} step={1} disabled={disabled} value={draft[key] || ''}
      onChange={e => setDraft({ ...draft, [key]: Number(e.target.value) })} /></label>
  const changed = (Object.keys(initial) as (keyof NetworkSettings)[]).some(k => effective[k] !== initial[k])
  return <form onSubmit={e => { e.preventDefault(); if (!disabled) void submit({ ...effective, address: draft.address.trim() }) }}>
    <label className="form-field">{receive ? t("本机监听 IP") : t("接收端 IP")}<input required spellCheck={false} autoFocus={creating} disabled={disabled} value={draft.address}
      onChange={e => setDraft({ ...draft, address: e.target.value })} /></label>
    {receive && <p className="help-text">{t("127.0.0.1 用于本机配对；从局域网接收时填本机网卡 IP。")}</p>}
    {numeric(t("UDP 端口"), 'port', 1, 65535)}{numeric(t("通道数"), 'channels', 1, 32)}
    {!receive && <label className="form-field">{t("传输格式")}<ChoiceSelect<NetworkSettings['codec']> label={t("传输格式")} disabled={disabled} value={draft.codec} onChange={codec => setDraft({ ...draft, codec })}
      options={[{ value: 'pcm-f32', label: t("32 位浮点 PCM") }, { value: 'pcm-i16', label: t("16 位整数 PCM") }, { value: 'opus', label: t('Opus（48 kHz，20 ms）') }]} /></label>}
    {sendOpus ? <>
      {numeric(t("每声道码率 (kbit/s)"), 'opus_bitrate_kbps', 6, 510)}
      <label className="form-field">{t("编码用途")}<ChoiceSelect<typeof draft.opus_application> label={t("编码用途")} disabled={disabled} value={draft.opus_application} onChange={opus_application => setDraft({ ...draft, opus_application })}
        options={[{ value: 'audio', label: t("音乐 / 通用音频") }, { value: 'voip', label: t("语音") }, { value: 'low-delay', label: t("低延迟") }]} /></label>
    </> : numeric(t("采样率 (Hz)"), 'sample_rate', 8000, 192000)}
    {receive && <p className="help-text">{t("自动识别 PCM 和 Opus。采样率须与发送端一致，Opus 使用 48000 Hz。")}</p>}
    {(creating || unconfigured || changed) && <div className="dialog-actions"><button className="button primary" disabled={disabled || !draft.address.trim()}>{creating && <Plus size={14} />}{action}</button></div>}
  </form>
}

export function NetworkAdd({ direction, id, disabled, add }: Base & {
  id: number; add: (edit: Extract<NetworkEdit, { op: 'network.add' }>) => Promise<unknown>
}) {
  const action = direction === 'receive' ? t("添加网络接收") : t("添加网络发送")
  return <NetworkForm key={direction} {...{ direction, disabled, action }} settings={defaults} creating
      submit={settings => add({ op: 'network.add', id, direction, settings })}
    />
}

export function NetworkInspector({ direction, settings, channels = 2, disabled, apply }: Base & { settings?: NetworkSettings; channels?: number; apply: Change }) {
  // Sync to confirmed external edits without resetting a draft on telemetry polls.
  const effective = settings ?? { ...defaults, channels }
  const key = JSON.stringify([direction,!!settings,effective.address,effective.port,effective.channels,effective.sample_rate,effective.codec,effective.opus_bitrate_kbps,effective.opus_application])
  return <NetworkForm key={key} direction={direction} settings={effective} disabled={disabled} unconfigured={!settings} submit={apply} action={settings ? t("保存网络设置") : direction === 'receive' ? t("配置网络接收") : t("配置网络发送")} />
}
