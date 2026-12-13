import { t as tr } from './i18n'
import { message } from './messages'
import { useRef, useState, type ReactNode } from 'react'
import { Trash2, X } from 'lucide-react'
import { isMac, isWindows } from './platform'
import { ButtonToggle, Dialog, TextCommit, ValueControl } from './controls'
import { StageEditor } from './StageEditor'
import { EffectPresets } from './EffectPresets'
import { PluginParameters } from './PluginParameters'
import { HardwareVolume } from './HardwareVolume'
import { ChoiceSelect } from './ChoiceSelect'
import { WindowsDeviceSelect, windowsBackend } from './WindowsDeviceSelect'
import { deviceChoices } from './deviceChoices'
import { MediaInspector } from './MediaInspector'
import { NetworkInspector } from './NetworkNodes'
import { isProcessor } from './graph'
import { amplitudeToDb, dbToAmplitude, formatGainDb, GAIN_STEP_DB, MAX_GAIN_DB, MIN_GAIN_DB, parseGainDb } from './gain'
import type { Commit } from './engine'
import type { CanvasNode, IODevices, NodePatch, Profile, Status, Telemetry } from './protocol'

export type NodeContext = { profile: Profile; state: Status; telemetry: Telemetry | null; io: IODevices | null; commit: Commit; disabled: boolean; selectNode: (id: string) => void }
function isDeviceNode(node: CanvasNode) {
  return node.kind === 'source' && (node.source_kind === 'passthru' || node.source_kind === 'device')
    || node.kind === 'monitor' && !node.recorder && !node.network
    || node.kind === 'plugin' && (node.runtime === 'device_input' || node.runtime === 'device_output')
}

export function hasWindowsDeviceChoice(node: CanvasNode) {
  return isWindows && isDeviceNode(node)
}

export function NodeDeviceChoice({ node, profile, state, telemetry, io, commit, disabled, selectNode }: NodeContext & { node: CanvasNode }) {
  const deviceNode = isDeviceNode(node)
  const app = node.kind === 'source' && node.source_kind === 'application' || node.kind === 'plugin' && node.runtime === 'application_input'
  if (!deviceNode && !app) return null
  const input = node.kind === 'source' || node.kind === 'plugin' && (node.runtime === 'device_input' || node.runtime === 'application_input')
  const pending = 'pending' in node && !!node.pending
  const followsBus = node.kind === 'source' && node.source_kind === 'passthru'
  const appCaptureError = app ? io?.application_capture_error : null
  const systemDevices = (input ? io?.inputs : io?.outputs) ?? []
  const endpointId = followsBus ? profile.device_id : 'virtual_device_id' in node ? node.virtual_device_id : undefined
  const endpoint = state.devices.find(d => d.id === endpointId)
  const hasChoices = !!io || deviceNode && state.devices.some(d => d.io_uid)
  const uid = 'uid' in node ? node.uid : undefined
  const selected = pending || followsBus ? undefined : uid
  const deviceLabel = app ? tr("选择应用") : input ? tr("选择输入设备") : tr("选择输出设备")
  const devicePlaceholder = followsBus && endpoint ? tr("跟随总线 · {name}", { name: endpoint.name }) : hasChoices ? tr("选择…") : tr("正在读取设备…")
  async function selectDevice(uid: string) {
    const next = await commit({ op: 'device.select', id: profile.id, node: node.id, uid })
    if (node.kind === 'plugin') return
    // The engine keys device nodes by UID. Rebinding keeps their slot, wires and placement.
    const index = profile.nodes.filter(n => n.kind === node.kind).findIndex(n => n.id === node.id)
    const rebound = next?.profiles.find(item => item.id === profile.id)?.nodes.filter(n => n.kind === node.kind)[index]
    if (rebound) selectNode(rebound.id)
  }
  if (hasWindowsDeviceChoice(node)) return <WindowsDeviceSelect label={deviceLabel} io={io} devices={state.devices} input={input} uid={selected}
    name={node.name} stream={telemetry?.streams.find(s => s.node === node.id)} placeholder={devicePlaceholder} disabled={disabled || !hasChoices} onChange={selectDevice} />
  const missingChoice = selected && !endpoint?.io_uid && !(app ? io?.applications : systemDevices)?.some(d => d.id === selected)
  return <label className="form-field">{app ? tr("应用") : input ? tr("输入设备") : tr("输出设备")}
    <ChoiceSelect<string> label={deviceLabel} value={selected ?? null} disabled={disabled || !hasChoices || !!appCaptureError}
      onChange={uid => void selectDevice(uid)} placeholder={devicePlaceholder} options={[
        ...(missingChoice ? [{ value: selected, label: io && !appCaptureError ? tr("{name} · 离线", { name: node.name }) : node.name, disabled: !!io }] : []),
        ...(app ? (io?.applications ?? []).map(d => ({ value: d.id, label: d.name })) : deviceChoices(systemDevices, state.devices, input)),
      ]} />
    {appCaptureError && <span className="warning" role="status">{message(appCaptureError)}</span>}
  </label>
}

export function NodeControls(props: NodeContext & { node: CanvasNode }) {
  const { node, profile: p, state, telemetry: t, commit, disabled } = props
  const [removeChannel, setRemoveChannel] = useState<number | null>(null)
  const update = (patch: NodePatch) => commit({ op: 'node.update', id: p.id, node: node.id, patch })
  const stream = t?.streams.find(s => s.node === node.id)
  const plugin = node.kind === 'plugin' ? node : null
  const input = node.kind === 'source' || !!plugin && ['device_input', 'application_input', 'system_input', 'network_receive'].includes(plugin.runtime)
  const pending = 'pending' in node && !!node.pending
  const followsBus = node.kind === 'source' && node.source_kind === 'passthru'
  const endpointId = node.kind === 'bus' || followsBus ? p.device_id : 'virtual_device_id' in node ? node.virtual_device_id : undefined
  const uid = 'uid' in node ? node.uid : undefined
  const backend = hasWindowsDeviceChoice(node) ? windowsBackend(uid) : null
  const networkDirection = plugin ? plugin.runtime === 'network_receive' ? 'receive' : plugin.runtime === 'network_send' ? 'send' : null : 'network' in node && node.network ? node.kind === 'source' ? 'receive' : 'send' : null
  const network = 'network' in node ? node.network : undefined
  const competitor = p.device_id === null ? undefined : state.profiles.find(other => other.id !== p.id && other.enabled && other.device_id === p.device_id)
  return <div className="node-controls nodrag nopan nowheel">
    {!hasWindowsDeviceChoice(node) && <NodeDeviceChoice {...props} />}
    {node.kind === 'effect' || node.kind === 'plugin' && isProcessor(node) ? <>
      <div className="node-actions"><ButtonToggle label={tr("旁通")} checked={node.bypass} disabled={disabled} onChange={bypass => void update({ bypass })} /></div>
      {!!node.stages.length && (node.kind === 'effect' || !node.parameters.length) && <div className="node-stage-list">{node.stages.map((stage, i) => <StageEditor key={i} stage={stage} title={node.kind === 'effect' ? node.effect_kind === 'extension' : node.stages.length > 1} disabled={disabled}
        apply={value => update({ stages: node.stages.map((old, j) => i === j ? value : old) })} />)}</div>}
      {node.kind === 'effect' && ['vst3', 'clap', 'au'].includes(node.effect_kind) && <PluginParameters key={`${node.id}-${p.sample_rate}`} id={p.id} node={node} commit={commit} disabled={disabled} />}
      {node.kind === 'effect' && node.effect_kind !== 'analyzer' && state.effect_presets && <section className="node-section"><h3>{tr("效果预设")}</h3><EffectPresets id={p.id} node={node} state={state} disabled={disabled} commit={commit} /></section>}
    </> : <>
      {(node.kind !== 'plugin' || !node.parameters.length) ? <GainControl label={node.kind === 'source' && node.source_kind === 'system' || plugin?.runtime === 'system_input' ? tr("音量") : tr("增益")} value={node.volume} disabled={disabled} commit={volume => update({ volume })}>
        <NodeActions node={node} input={input} sending={networkDirection === 'send'} disabled={disabled} update={update} />
      </GainControl> : <div className="node-actions"><NodeActions node={node} input={input} sending={networkDirection === 'send'} disabled={disabled} update={update} /></div>}
      <MediaInspector profile={p} node={node} stream={stream} disabled={disabled} commit={commit} />
      {networkDirection && <section className="node-section"><h3>{tr("网络设置")}</h3><NetworkInspector direction={networkDirection} settings={network} channels={node.channels} disabled={disabled} apply={settings => commit({ op: 'network.update', id: p.id, node: node.id, settings })} /></section>}
      {isDeviceNode(node) && !followsBus && endpointId == null && (isMac || isWindows) && !pending && !backend && <section className="node-section"><HardwareVolume key={`${node.id}:${uid}`} id={p.id} node={node.id} disabled={disabled} /></section>}
      {node.kind === 'bus' && <section className="node-section"><h3>{tr("总线通道 · {channels}", { channels: node.channels })}</h3>
        {p.device_id === null ? <ValueControl label={tr("通道数")} value={node.channels} min={1} max={32} disabled={disabled} commit={channels => commit({ op: 'bus.resize', id: p.id, channels })} /> : <p className="format-line">{tr("跟随 {name}", { name: state.devices.find(d => d.id === p.device_id)?.name ?? '' })}</p>}
        <div className="channel-names">{node.channel_names.map((name, i) => <div key={i}><span>{i + 1}</span><TextCommit label={tr("通道 {value} 名称", { value: i + 1 })} value={name} disabled={disabled} commit={value => commit({ op: 'bus.channel.rename', id: p.id, channel: i, name: value })} />{p.device_id === null && node.channels > 1 && <button className="icon-button" disabled={disabled} aria-label={tr("移除通道 {value}", { value: i + 1 })} onClick={() => setRemoveChannel(i)}><X size={13} /></button>}</div>)}</div>
      </section>}
      {node.kind === 'bus' && <section className="node-section"><h3>{tr("方案端点绑定")}</h3><div className="node-binding"><label className="form-field">{tr("绑定虚拟设备")}<ChoiceSelect<string | number> label={tr("绑定虚拟设备")} value={p.device_id ?? ''} disabled={disabled}
        onChange={value => void commit({ op: 'profile.bind', id: p.id, device_id: value === '' ? null : Number(value) })}
        options={[{ value: '', label: tr("不绑定") }, ...state.devices.map(d => ({ value: d.id, label: d.name }))]} /></label>
        {competitor && <p className="warning message">{tr("运行后将接替「{name}」使用此端点。", { name: competitor.name })}</p>}</div></section>}
    </>}
    {plugin && !!plugin.parameters.length && <div className="node-stage-list" role="group" aria-label={tr("扩展参数")}>{plugin.parameters.map(parameter => <ValueControl key={parameter.id} label={parameter.name} unit={parameter.unit} min={parameter.min} max={parameter.max} step={parameter.step} value={parameter.value} disabled={disabled}
      commit={value => commit({ op: 'plugin.parameter', id: p.id, node: plugin.id, parameter: parameter.id, value })} />)}</div>}
    {removeChannel !== null && <Dialog title={tr("移除通道 {value}？", { value: removeChannel + 1 })} close={() => setRemoveChannel(null)}><p>{tr("此通道的接线将断开，后续通道会依次前移。")}</p><div className="dialog-actions"><button className="button" autoFocus onClick={() => setRemoveChannel(null)}>{tr("取消")}</button><button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'bus.channel.remove', id: p.id, channel: removeChannel }).then(s => { if (s) setRemoveChannel(null) })}><Trash2 size={14} />{tr("移除通道")}</button></div></Dialog>}
  </div>
}

function NodeActions({ node, input, sending, disabled, update }: { node: Exclude<CanvasNode, { kind: 'effect' }>; input: boolean; sending: boolean; disabled: boolean; update: (patch: NodePatch) => Promise<unknown> }) {
  return <><ButtonToggle label={tr("静音")} checked={node.muted} caution disabled={disabled} onChange={muted => void update({ muted })} />
    {(node.kind === 'source' || node.kind === 'monitor' && !node.recorder || node.kind === 'plugin') && <ButtonToggle label={input ? tr("启用输入") : sending ? tr("启用发送") : tr("启用输出")} checked={node.enabled} disabled={disabled} onChange={enabled => void update({ enabled })} />}</>
}
export function GainControl({ label, value, disabled, commit, children }: { label: string; value: number; disabled: boolean; commit: (volume: number) => Promise<unknown>; children: ReactNode }) {
  const [draft, setDraft] = useState<string | null>(null)
  const [invalid, setInvalid] = useState(false)
  const currentDraft = useRef<string | null>(null)
  const db = amplitudeToDb(value)
  const draftDb = draft === null ? db : parseGainDb(draft)
  const displayedDb = draftDb ?? db
  const silentPosition = MIN_GAIN_DB - GAIN_STEP_DB
  const edit = (text: string | null) => { currentDraft.current = text; setDraft(text); setInvalid(false) }
  const submit = () => {
    if (currentDraft.current === null) return
    const next = parseGainDb(currentDraft.current)
    if (next === null) { setInvalid(true); return }
    const amplitude = dbToAmplitude(next)
    edit(null)
    if (Math.abs(amplitude - value) > Math.max(amplitude, value) * 1e-7) void commit(amplitude)
  }
  return <div className="value-control gain-control" onBlur={e => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) submit() }}><div className="field-row"><label>{label}</label>
    <span className="value-entry"><input type="text" inputMode="decimal" aria-label={tr("{label}数值", { label })} aria-invalid={invalid || undefined} disabled={disabled} value={draft ?? formatGainDb(db)}
      onChange={e => edit(e.target.value)} onKeyDown={e => { if (e.key === 'Enter') e.currentTarget.blur(); if (e.key === 'Escape') { edit(null); e.currentTarget.blur() } }} />dB</span></div>
    <input type="range" aria-label={label} aria-valuetext={`${formatGainDb(displayedDb)} dB`} disabled={disabled} min={silentPosition} max={MAX_GAIN_DB} step={GAIN_STEP_DB}
      value={displayedDb === -Infinity ? silentPosition : Math.max(MIN_GAIN_DB, Math.min(MAX_GAIN_DB, displayedDb))}
      onChange={e => { const next = Number(e.target.value); edit(next < MIN_GAIN_DB ? '−∞' : String(next)) }}
      onPointerUp={submit} onKeyUp={submit} />
    {invalid && <span className="gain-error" role="alert">{tr("输入不高于 +24 dB 的数值，或 −∞。")}</span>}
    <div className="node-actions">{children}<button type="button" className="button gain-reset" title={tr("恢复 0 dB")} aria-label={tr("{label}恢复 0 dB", { label })} disabled={disabled || value === 1 && draft === null} onMouseDown={e => e.preventDefault()} onClick={() => { edit(null); void commit(1) }}>0 dB</button></div>
  </div>
}
