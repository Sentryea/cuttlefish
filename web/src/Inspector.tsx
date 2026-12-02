import { useState } from 'react'
import { ArrowDown, Headphones, Settings2, Trash2, Unplug, X } from 'lucide-react'
import { busOf, type Commit } from './engine'
import { DeviceBadge, Dialog, isMac, TextCommit, Toggle, ValueControl } from './controls'
import { channelName, ink, role, wireKey, type Selected } from './graph'
import type { CanvasNode, NodePatch, Profile, Stage, Status, Telemetry } from './protocol'

export function Inspector({ profile: p, state, telemetry: t, selection, select, commit, disabled }: {
  profile: Profile; state: Status; telemetry: Telemetry | null; selection: NonNullable<Selected>; select: (next: Selected) => void; commit: Commit; disabled: boolean
}) {
  const [removeChannel, setRemoveChannel] = useState<number | null>(null)
  const bus = busOf(p)
  const node = selection.kind === 'node' ? p.nodes.find(n => n.id === selection.id) : null
  const wire = selection.kind === 'wire' ? p.wires.find(w => wireKey(w) === selection.id) : null
  const target = node ?? bus
  const update = (patch: NodePatch) => commit({ op: 'node.update', id: p.id, node: target.id, patch })
  const deviceStatus = t?.device_statuses.find(s => s.id === p.device_id)
  const stream = t?.streams.find(s => s.node === node?.id)
  const effectError = t?.effect_errors.find(e => e.node === node?.id)?.error
  const competitor = p.device_id === null ? null : state.profiles.find(other => other.enabled && other.id !== p.id && other.device_id === p.device_id)
  const selectedType = node ? role(node) : wire ? '接线' : '方案设置'
  return <aside className="inspector" aria-label="检查器"><div className="inspect-bar"><span>{selectedType}</span><button aria-label="关闭检查器" className="icon-button" onClick={() => select(null)}><X size={15} /></button></div><div className="inspector-scroll">
    <h2>{node?.name ?? (wire ? '通道路由' : p.name)}</h2>
    {wire ? <><div className="wire-path">{[wire.from, wire.to].map((port, i) => { const tile = p.nodes.find(n => n.id === port.node)!; return <div key={i}>{i > 0 && <ArrowDown size={14} />}<strong><i className="status-dot" style={{ background: ink(tile) }} />{tile.name}</strong><small>{i === 0 ? '输出' : '输入'} · {channelName(tile, port.channel)}</small></div> })}</div>
      <button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'wire.disconnect', id: p.id, ...wire })}><Unplug size={14} />断开接线</button></>
    : <>
      {!node && <><label className="field-label" htmlFor="binding">绑定虚拟设备</label><select id="binding" className="select" disabled={disabled} value={p.device_id ?? ''} onChange={e => void commit({ op: 'profile.bind', id: p.id, device_id: e.target.value ? Number(e.target.value) : null })}><option value="">仅实体监听</option>{state.devices.map(d => <option key={d.id} value={d.id}>{d.name}</option>)}</select>
        {p.device_id !== null && <div className="binding-status"><DeviceBadge value={deviceStatus} publish={state.publish} /></div>}
        {deviceStatus?.error && <p className="warning message">{deviceStatus.error}</p>}
        {deviceStatus?.status === 'unavailable' && isMac && state.publish && <p className="help-text">安装 cuttlefish Virtual Audio.pkg 后可使用此端点。</p>}
        {competitor && <p className="warning message">运行此方案会切换「{competitor.name}」的接线。</p>}<h3 className="subhead">主输出</h3></>}
      {node && (node.kind === 'source' || node.kind === 'monitor') && <><p className="format-line">{node.format}</p><Toggle label={node.kind === 'source' ? '启用输入' : '启用监听'} checked={node.enabled} disabled={disabled} onChange={enabled => void update({ enabled })} /></>}
      {target.kind !== 'effect' && <><ValueControl label="增益" unit="%" min={0} max={100} value={Math.round(target.volume * 100)} disabled={disabled} commit={v => update({ volume: v / 100 })} />
        <Toggle label="静音" checked={target.muted} disabled={disabled} onChange={muted => void update({ muted })} /></>}
      {stream && <div className="binding-status"><span className={`status-label ${stream.state === 'running' ? 'running' : ''}`}><i className="status-dot" />{stream.state === 'running' ? '音频流已连接' : stream.state === 'failed' ? '流错误' : '音频流空闲'}</span>{stream.error && <p className="warning message">{stream.error}</p>}</div>}
      {node?.kind === 'bus' && <><h3 className="subhead">总线通道</h3>{p.device_id === null ? <ValueControl label="通道数" value={bus.channels} min={1} max={32} disabled={disabled} commit={channels => commit({ op: 'bus.resize', id: p.id, channels })} /> : <p className="format-line">{bus.channels} 通道 · {state.devices.find(d => d.id === p.device_id)?.name}</p>}
        <div className="channel-names">{bus.channel_names.map((name, i) => <div key={i}><span>{String(i + 1).padStart(2, '0')}</span><TextCommit label={`通道 ${i + 1} 名称`} value={name} disabled={disabled} commit={value => commit({ op: 'bus.channel.rename', id: p.id, channel: i, name: value })} />{p.device_id === null && bus.channels > 1 && <button className="icon-button" disabled={disabled} aria-label={`移除通道 ${i + 1}`} onClick={() => setRemoveChannel(i)}><X size={13} /></button>}</div>)}</div></>}
      {node?.kind === 'effect' && <><p className="format-line">{node.channels} 入 / {node.channels} 出</p><Toggle label="旁通" checked={node.bypass} disabled={disabled} onChange={bypass => void update({ bypass })} />
        {node.effect_kind === 'vst3' && <p className="help-text">VST3 · 使用插件的默认参数</p>}{effectError && <p className="warning message">音频已旁通。{effectError}</p>}
        {node.stages.map((s, i) => <StageEditor key={i} stage={s} title={node.effect_kind === 'extension'} disabled={disabled} apply={value => update({ stages: node.stages.map((old,j) => i === j ? value : old) })} />)}</>}
      {node && node.kind !== 'bus' && <div className="inspector-bottom"><button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'node.remove', id: p.id, node: node.id })}><Trash2 size={14} />移除{node.kind === 'source' ? '输入' : node.kind === 'monitor' ? '监听' : '效果与接线'}</button></div>}
      {node && <button className="back-settings" onClick={() => select({ kind: 'profile' })}><Settings2 size={14} />方案设置</button>}
      {!node && p.device_id === null && !p.nodes.some(n => n.kind === 'monitor') && <p className="help-text"><Headphones size={14} /> 未绑定设备或实体监听。</p>}
    </>}
    {removeChannel !== null && <Dialog title={`移除通道 ${removeChannel + 1}？`} close={() => setRemoveChannel(null)}><p>此通道的接线将断开，后续通道会依次前移。</p><div className="dialog-actions"><button className="button" autoFocus onClick={() => setRemoveChannel(null)}>取消</button><button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'bus.channel.remove', id: p.id, channel: removeChannel }).then(result => { if (result) setRemoveChannel(null) })}>移除通道</button></div></Dialog>}
  </div></aside>
}
function StageEditor({ stage, title, apply, disabled }: { stage: Stage; title: boolean; apply: (stage: Stage) => Promise<unknown>; disabled: boolean }) {
  const heading = 'HighPass' in stage ? '高通滤波' : 'Gain' in stage ? '增益' : '参数均衡'
  return <div className="stage-editor">{title && <strong>{heading}</strong>}
    {'HighPass' in stage ? <ValueControl label="截止频率" unit="Hz" value={stage.HighPass.hz} min={20} max={2000} log disabled={disabled} commit={hz => apply({ HighPass: { hz } })} />
    : 'Gain' in stage ? <ValueControl label="增益" unit="dB" value={stage.Gain.db} min={-48} max={18} step={0.1} disabled={disabled} commit={db => apply({ Gain: { db } })} />
    : <><ValueControl label="中心频率" unit="Hz" value={stage.PeakEq.hz} min={20} max={18000} disabled={disabled} log commit={hz => apply({ PeakEq: { ...stage.PeakEq, hz } })} />
      <ValueControl label="增益" unit="dB" value={stage.PeakEq.db} min={-24} max={24} step={0.1} disabled={disabled} commit={db => apply({ PeakEq: { ...stage.PeakEq, db } })} />
      <ValueControl label="Q 值" value={stage.PeakEq.q} min={0.2} max={12} step={0.1} disabled={disabled} commit={q => apply({ PeakEq: { ...stage.PeakEq, q } })} /></>}
  </div>
}
export function newNode(before: Profile, after: Status): CanvasNode | undefined {
  return after.profiles.find(p => p.id === before.id)?.nodes.find(n => !before.nodes.some(old => old.id === n.id))
}
