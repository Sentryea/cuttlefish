import { t } from './i18n'
import { message } from './messages'
import { useEffect, useState } from 'react'
import { Trash2 } from 'lucide-react'
import { Dialog, Notice } from './controls'
import { ChoiceSelect } from './ChoiceSelect'
import { deviceChoices } from './deviceChoices'
import { messageOf, request, type Commit } from './engine'
import { isWindows } from './platform'
import { WindowsDeviceSelect } from './WindowsDeviceSelect'
import type { IODevices, Template, Status } from './protocol'

const templates: Record<Template, string> = {
  'voice': '人声均衡 · 高通与削低频', 'clean-mic': '干净麦克风 · 去点击与噪声门',
  'push-to-talk': '麦克风开关 · 默认静音', 'safe-game-audio': '应用限幅 · 控制突发音量',
  'voice-ducking': '人声避让 · 说话时压低应用音量', 'full-voice-and-ducking': '直播混音 · 人声降噪、避让与限幅',
  'game-voice-isolation': '游戏语音分离 · 自己听游戏，队友只听麦',
  'swap': '立体声 · 交换左右声道',
}
export function CreateProfile({ state, commit, disabled, close, created }: { state: Status; commit: Commit; disabled: boolean; close: () => void; created: () => void }) {
  const [choice, setChoice] = useState('blank')
  const [name, setName] = useState('')
  const nextNumber = Array.from({ length: state.profiles.length + 1 }, (_, i) => i + 1).find(i => !state.profiles.some(p => p.name === t('方案 {count}', { count: i })))!
  const suggestedName = t('方案 {count}', { count: nextNumber })
  const [io, setIO] = useState<IODevices | null>(null)
  const [app, setApp] = useState('')
  const [output, setOutput] = useState('')
  const [playback, setPlayback] = useState('')
  const [gameMic, setGameMic] = useState('')
  const [uid, setUid] = useState('')
  const [error, setError] = useState('')
  const [remove, setRemove] = useState(false)
  const template = Object.hasOwn(templates, choice)
  const needsInput = template && choice !== 'safe-game-audio'
  const needsApp = ['voice-ducking', 'full-voice-and-ducking', 'safe-game-audio'].includes(choice)
  const appCaptureError = needsApp ? io?.application_capture_error : null
  const isolated = choice === 'game-voice-isolation'
  const endpoints = state.devices.filter(d => d.enabled && d.io_uid)
  const fixedInputs = io?.inputs.filter(d => !d.id.startsWith('cuttlefish:')) ?? []
  const fixedOutputs = io?.outputs.filter(d => !d.id.startsWith('cuttlefish:')) ?? []
  const routesReady = playback !== gameMic && endpoints.some(d => d.io_uid === playback)
    && endpoints.some(d => d.io_uid === gameMic) && fixedInputs.some(d => d.id === uid)
    && fixedOutputs.some(d => d.id === output)
  const createDisabled = (isolated && !routesReady) || disabled || (needsInput && !uid) || (needsApp && (!app || !!appCaptureError))
  const sources = io?.inputs.filter(d => choice !== 'swap' || d.channels >= 2) ?? []
  const virtualInputs = state.devices.filter(d => d.io_uid && (choice !== 'swap' || d.channels >= 2))
  const inputPlaceholder = choice === 'swap' ? t("选择双通道输入…") : t("选择输入设备…")
  useEffect(() => {
    if (!template) return
    let current = true
    void request({ op: 'io.list' }).then(io => {
      if (!current) return
      const inputs = io.inputs.filter(d => choice !== 'swap' || d.channels >= 2)
      setIO(io)
      if (!isolated) setUid(selected => selected || (inputs.find(d => d.is_default)?.id ?? inputs[0]?.id ?? ''))
      setError('')
    }).catch(e => { if (current) setError(messageOf(e)) })
    return () => { current = false }
  }, [choice, template, isolated])
  const saved = choice.startsWith('saved:') ? choice.slice(6) : null
  async function create() {
    const n = name.trim() || (saved || template ? undefined : suggestedName)
    const result = await commit(template ? { op: 'preset.create', template: choice as Template, input: needsInput ? uid : undefined, application: needsApp ? app : undefined, output: output || undefined, playback: playback || undefined, gameMic: gameMic || undefined, name: n }
      : saved ? { op: 'preset.create', preset: saved, name: n } : { op: 'profile.create', name: n })
    if (result) { close(); created() }
  }
  return <Dialog title={t("新建方案")} close={close}><form onSubmit={e => { e.preventDefault(); if (!remove && !createDisabled) void create() }}>
    <label className="form-field">{t("起点")}<ChoiceSelect label={t("起点")} value={choice} onChange={value => {
      setChoice(value); setPlayback(''); setGameMic(''); setRemove(false); setUid(''); setIO(null); setApp(''); setOutput(''); setError('')
    }} options={[
      { value: 'blank', label: t("空白画布") },
      ...(state.presets ? [{ label: t("接线模板"), options: Object.entries(templates).map(([value, label]) => ({ value, label: t(label) })) }] : []),
      ...(state.presets?.length ? [{ label: t("我的预设"), options: state.presets.map(label => ({ value: `saved:${label}`, label })) }] : []),
    ]} /></label>
    {isolated && <>
      <label className="form-field">{t("游戏播放（虚拟输入）")}
        <ChoiceSelect label={t("游戏播放（虚拟输入）")} value={playback || null} onChange={setPlayback}
          placeholder={t("选择输入设备…")} options={deviceChoices([], endpoints, true)} />
      </label>
      <label className="form-field">{t("耳机或扬声器（系统输出）")}
        <ChoiceSelect label={t("耳机或扬声器（系统输出）")} value={output || null} onChange={setOutput}
          placeholder={t("选择输出设备")} options={deviceChoices(fixedOutputs, [], false)} />
      </label>
      <label className="form-field">{t("麦克风（系统输入）")}
        <ChoiceSelect label={t("麦克风（系统输入）")} value={uid || null} onChange={setUid}
          placeholder={t("选择输入设备…")} options={deviceChoices(fixedInputs, [], true)} />
      </label>
      <label className="form-field">{t("游戏麦（虚拟输出）")}
        <ChoiceSelect label={t("游戏麦（虚拟输出）")} value={gameMic || null} onChange={setGameMic}
          placeholder={t("选择输出设备")} options={deviceChoices([], endpoints, false)} />
      </label>
      <p className="message" role="status">{endpoints.length < 2 ? t("请先在设备页启用两个虚拟设备。")
        : playback && playback === gameMic ? t("请选择两个不同的虚拟设备。") : t("此方案不会更改系统默认设备。")}</p>
    </>}
    {needsInput && !isolated && <label className="form-field">{t("输入设备")}
      {isWindows ? <WindowsDeviceSelect key={choice} label={t("输入设备")} io={io} devices={virtualInputs} input uid={uid || undefined} onChange={setUid}
        minimumChannels={choice === 'swap' ? 2 : 1} placeholder={inputPlaceholder} disabled={disabled || !io && !virtualInputs.length} />
        : <ChoiceSelect label={t("输入设备")} value={uid || null} onChange={setUid} placeholder={inputPlaceholder} options={deviceChoices(sources, virtualInputs, true)} />}
    </label>}
    {needsApp && <label className="form-field">{t("应用音频")}
      <ChoiceSelect label={t("应用音频")} value={app} onChange={setApp} disabled={!!appCaptureError} options={[
        { value: '', label: io && !appCaptureError && !io.applications.length ? t("请先让一个应用播放音频") : t("选择应用…") },
        ...(io?.applications.map(a => ({ value: a.id, label: a.name })) ?? []),
      ]} />
      {appCaptureError && <span className="warning" role="status">{message(appCaptureError)}</span>}
    </label>}
    {template && !isolated && <label className="form-field">{t("输出设备")}
      {isWindows ? <WindowsDeviceSelect key={choice} label={t("输出设备")} io={io} devices={state.devices} input={false} uid={output} onChange={setOutput}
        noDeviceLabel={t("不添加输出设备")} disabled={disabled} />
        : <ChoiceSelect label={t("输出设备")} value={output} onChange={setOutput} options={[{ value: '', label: t("不添加输出设备") }, ...deviceChoices(io?.outputs ?? [], state.devices, false)]} />}
    </label>}
    {error && <Notice message={error} />}<label className="form-field">{t("方案名称")}<input autoFocus maxLength={64} placeholder={suggestedName} value={name} onChange={e => setName(e.target.value)} /></label>
    {remove && <p className="message">{t("删除预设「{saved}」？已经创建的方案会保留。", { saved: saved ?? '' })}</p>}
    <div className="dialog-actions">{saved && <button type="button" className="icon-button danger-text first" aria-label={t("删除预设")} title={t("删除预设")} disabled={disabled} onClick={() => setRemove(true)}><Trash2 size={15} /></button>}
      <button type="button" className="button" onClick={remove ? () => setRemove(false) : close}>{t("取消")}</button>{remove && saved ? <button type="button" className="button danger" disabled={disabled} onClick={async () => { if (await commit({ op: 'preset.delete', preset: saved })) { setChoice('blank'); setRemove(false) } }}>{t("确认删除预设")}</button>
      : <button className="button primary" disabled={createDisabled}>{t("创建方案")}</button>}</div>
  </form></Dialog>
}
