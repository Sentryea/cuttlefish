import { useRef, useState } from 'react'
import { ListTree, Play, Plus, Settings2, Square, Waypoints } from 'lucide-react'
import type { Viewport } from '@xyflow/react'
import { Dialog, Menu, ProfilePicker, StatusLabel } from './controls'
import { Patchbay, type CanvasFocus } from './Patchbay'
import { Inspector } from './Inspector'
import { AddNode } from './AddNode'
import { wireKey, type Selected } from './graph'
import type { Profile, Status, Telemetry } from './protocol'
import type { Commit } from './engine'

export interface CanvasMemory { selected: Selected; viewport?: Viewport }
export function Profiles({ state, profile: p, telemetry, commit, disabled, stale, reduced, memory, choose, onPreviewFit, onPreviewError }: {
  state: Status; profile: Profile; telemetry: Telemetry | null; commit: Commit; disabled: boolean; stale: boolean; reduced: boolean;
  memory: CanvasMemory; choose: (next: Selected) => void
  onPreviewFit?: () => void; onPreviewError: (error: unknown) => void
}) {
  const [dialog, setDialog] = useState<'add' | 'rename' | 'remove' | null>(null)
  const [name, setName] = useState('')
  const controls = useRef<CanvasFocus | null>(null)
  const selected = memory.selected
  const selection = selected?.kind === 'node' && !p.nodes.some(n => n.id === selected.id) || selected?.kind === 'wire' && !p.wires.some(w => wireKey(w) === selected.id) ? null : selected
  const bound = state.devices.find(d => d.id === p.device_id)
  return <section className="profile-page"><div className="profile-heading"><div className="profile-title"><ProfilePicker state={state} disabled={disabled} select={id => void commit({ op: 'profile.select', id })} /><StatusLabel running={p.enabled} stale={stale} /></div>
    <div className="head-actions"><Menu label="管理方案" disabled={disabled}>{close => <>
      <button disabled={state.profiles.length >= 64} onClick={() => { close(); void commit({ op: 'profile.create' }) }}>新建方案</button>
      <button disabled={state.profiles.length >= 64} onClick={() => { close(); void commit({ op: 'profile.duplicate', id: p.id }) }}>复制当前方案</button>
      <button onClick={() => { close(); setName(p.name); setDialog('rename') }}>重命名</button>
      <button className="danger-text" disabled={state.profiles.length <= 1} onClick={() => { close(); setDialog('remove') }}>删除方案…</button>
    </>}</Menu><button className={`button transport ${p.enabled ? '' : 'primary'}`} disabled={disabled} onClick={() => void commit({ op: p.enabled ? 'profile.stop' : 'profile.start', id: p.id })}>{p.enabled ? <Square size={11} /> : <Play size={13} />}{p.enabled ? '停止方案' : '运行方案'}</button></div></div>
    <div className="profile-toolbar"><button className="button add-node" disabled={disabled} onClick={() => setDialog('add')}><Plus size={15} />添加节点</button>
      <span className="toolbar-meta">{p.nodes.length} 个节点<span className="meta-divider">/</span>{p.wires.length} 条接线</span>
      <div className="toolbar-right"><button className="binding-button" title="绑定虚拟设备" onClick={() => choose({ kind: 'profile' })}><Waypoints size={13} /><span>{bound?.name ?? '仅实体监听'}</span></button><button className="icon-button" title="自动布局" aria-label="自动布局" disabled={disabled} onClick={() => void commit({ op: 'canvas.reset', id: p.id }).then(s => { if (s) requestAnimationFrame(() => controls.current?.fit()) })}><ListTree size={16} /></button>
        <button className={`icon-button ${selection?.kind === 'profile' ? 'on' : ''}`} title="方案设置" aria-label="方案设置" aria-pressed={selection?.kind === 'profile'} onClick={() => choose(selection?.kind === 'profile' ? null : { kind: 'profile' })}><Settings2 size={16} /></button></div></div>
    <div className="workspace"><div className="canvas-wrap"><Patchbay profile={p} telemetry={telemetry} disabled={disabled} selected={selection} select={choose} commit={commit} reduced={reduced}
      initialView={memory.viewport} remember={v => { memory.viewport = v }} controls={controls} revision={state.revision} onPreviewFit={onPreviewFit} onPreviewError={onPreviewError} /></div>
      {selection && <Inspector key={selection.kind === 'profile' ? 'profile' : selection.id} profile={p} state={state} telemetry={telemetry} selection={selection} select={choose} commit={commit} disabled={disabled} />}</div>
    {dialog === 'add' && <AddNode profile={p} commit={commit} disabled={disabled} close={() => setDialog(null)} added={id => { choose({ kind: 'node', id }); requestAnimationFrame(() => controls.current?.reveal(id)) }} />}
    {dialog === 'remove' && <Dialog title={`删除「${p.name}」？`} close={() => setDialog(null)}><p>此方案和接线将删除，绑定的虚拟设备会保留。</p><div className="dialog-actions"><button className="button" autoFocus onClick={() => setDialog(null)}>取消</button><button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'profile.delete', id: p.id }).then(s => { if (s) setDialog(null) })}>删除方案</button></div></Dialog>}
    {dialog === 'rename' && <Dialog title="重命名方案" close={() => setDialog(null)}><form onSubmit={e => { e.preventDefault(); void commit({ op: 'profile.rename', id: p.id, name: name.trim() }).then(s => { if (s) setDialog(null) }) }}><input aria-label="方案名称" autoFocus required maxLength={64} value={name} onChange={e => setName(e.target.value)} /><div className="dialog-actions"><button type="button" className="button" onClick={() => setDialog(null)}>取消</button><button className="button primary" disabled={disabled || !name.trim()}>保存名称</button></div></form></Dialog>}
  </section>
}
