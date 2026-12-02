import { useState } from 'react'
import { AudioLines, Pencil, Plus, Trash2 } from 'lucide-react'
import { DeviceBadge, Dialog, isMac, Toggle } from './controls'
import type { Commit } from './engine'
import type { Status, Telemetry, VirtualDevice } from './protocol'

export function Devices({ state, telemetry, commit, disabled }: { state: Status; telemetry: Telemetry | null; commit: Commit; disabled: boolean }) {
  const [draft, setDraft] = useState<{ device: VirtualDevice; revision: number } | null>(null)
  const [remove, setRemove] = useState(false)
  const open = (device: VirtualDevice, revision = state.revision) => { setDraft({ device, revision }); setRemove(false) }
  const create = async () => { const next = await commit({ op: 'device.create' }); const d = next?.devices.find(d => !state.devices.some(old => old.id === d.id)); if (next && d) open(d, next.revision) }
  const edit = draft?.device
  const existing = state.devices.find(d => d.id === edit?.id)
  const adjustable = telemetry?.adjustable_format === true
  const change = (patch: Partial<VirtualDevice>) => { if (draft) setDraft({ ...draft, device: { ...draft.device, ...patch } }) }
  const changedFormat = edit && existing && (edit.channels !== existing.channels || edit.format.sample_rate !== existing.format.sample_rate || edit.format.buffer_frames !== existing.format.buffer_frames)
  return <section className="standard-page"><div className="page-title"><h1>虚拟音频设备</h1><button className="button primary" disabled={disabled || state.devices.length >= 16} onClick={() => void create()}><Plus size={15} />新建虚拟设备</button></div>
    <div className="group-list">{!state.devices.length && <div className="empty-state"><AudioLines size={22} /><p>还没有虚拟设备。</p></div>}{state.devices.map(d => {
      const status = telemetry?.device_statuses.find(s => s.id === d.id)
      return <div key={d.id} className="group-row"><span className="row-icon"><AudioLines size={19} /></span><div className="row-title"><strong>{d.name}</strong><small>{d.channels} 通道 · {d.format.sample_rate / 1000} kHz · {d.format.buffer_frames} 帧</small>{status?.error && <small className="warning">{status.error}</small>}</div>
        <DeviceBadge value={status} publish={state.publish} /><button className="button" disabled={disabled} onClick={() => open(d)}><Pencil size={14} />编辑</button></div>
    })}</div>
    {draft && edit && existing && <Dialog title={remove ? `移除「${existing.name}」？` : '编辑虚拟设备'} close={() => setDraft(null)}>
      {remove ? <><p>相关方案将停止并解除设备绑定，接线会保留。</p><div className="dialog-actions"><button className="button" autoFocus onClick={() => setRemove(false)}>返回</button><button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'device.delete', id: edit.id }, draft.revision).then(s => { if (s) setDraft(null) })}>确认移除</button></div></>
      : <form onSubmit={async e => { e.preventDefault(); const { name, enabled, channels, format } = edit; const ok = await commit({ op: 'device.update', id: edit.id, patch: { name: name.trim(), enabled, channels, format } }, draft.revision); if (ok) setDraft(null) }}>
        <label className="form-field">名称<input value={edit.name} required maxLength={64} onChange={e => change({ name: e.target.value })} /></label>
        <Toggle label="发布到系统" checked={edit.enabled} onChange={enabled => change({ enabled })} />
        <div className="format-fields"><label className="form-field">通道数<input type="number" min="1" max="32" required value={edit.channels || ''} onChange={e => change({ channels: Number(e.target.value) })} /></label>
          <label className="form-field">采样率<select aria-label="采样率" disabled={!adjustable} value={edit.format.sample_rate} onChange={e => change({ format: { ...edit.format, sample_rate: Number(e.target.value) } })}>{[44100,48000,96000].map(v => <option key={v} value={v}>{v / 1000} kHz</option>)}</select></label>
          <label className="form-field">缓冲区<select aria-label="缓冲区" disabled={!adjustable} value={edit.format.buffer_frames} onChange={e => change({ format: { ...edit.format, buffer_frames: Number(e.target.value) } })}>{[128,256,512,1024].map(v => <option key={v} value={v}>{v} 帧</option>)}</select></label></div>
        {!adjustable && state.publish && isMac && <p className="help-text">安装本版虚拟音频驱动后可调整采样率和缓冲区。</p>}
        {!adjustable && (edit.format.sample_rate !== 48000 || edit.format.buffer_frames !== 512) && <button type="button" className="button" onClick={() => change({ format: { sample_rate: 48000, buffer_frames: 512 } })}>恢复旧驱动格式 · 48 kHz / 512 帧</button>}
        {edit.channels < existing.channels && <p className="warning">超出 {edit.channels} 通道的接线将从绑定方案中移除。</p>}{changedFormat && <p className="help-text">应用格式后，使用此端点的客户端可能需要重新打开音频流。</p>}
        {state.revision !== draft.revision && <div className="notice" role="alert">配置已变更。<button type="button" className="button" onClick={() => open(existing)}>重载设备设置</button></div>}
        <div className="dialog-actions"><button type="button" className="icon-button danger-text first" title="移除设备" aria-label="移除设备" onClick={() => setRemove(true)}><Trash2 size={16} /></button><button type="button" className="button" onClick={() => setDraft(null)}>取消</button><button className="button primary" disabled={disabled || state.revision !== draft.revision || !edit.name.trim()}>应用设置</button></div>
      </form>}
    </Dialog>}
  </section>
}
