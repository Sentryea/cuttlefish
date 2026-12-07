import { message as localizeMessage } from './messages'
import { t } from './i18n'
import { useEffect, useRef, useState } from 'react'
import { AudioLines, ChevronUp, Pencil, Plus, Trash2 } from 'lucide-react'
import { DeviceBadge, Dialog, isMac, Toggle } from './controls'
import { ChoiceSelect } from './ChoiceSelect'
import { messageOf, request, type Commit } from './engine'
import { isWindows } from './platform'
import type { Status, Telemetry, VirtualDevice } from './protocol'

export function Devices({ state, telemetry, commit, disabled }: { state: Status; telemetry: Telemetry | null; commit: Commit; disabled: boolean }) {
  const [draft, setDraft] = useState<{ device: VirtualDevice; revision: number } | null>(null)
  const [expanded, setExpanded] = useState(false)
  const [remove, setRemove] = useState(false)
  const nameInput = useRef<HTMLInputElement>(null)
  const editButtons = useRef(new Map<number, HTMLButtonElement>())
  const open = (device: VirtualDevice, revision = state.revision) => { setDraft({ device, revision }); setExpanded(true); setRemove(false) }
  const close = () => { setExpanded(false); if (draft) editButtons.current.get(draft.device.id)?.focus() }
  const create = async () => { const next = await commit({ op: 'device.create' }); const d = next?.devices.find(d => !state.devices.some(old => old.id === d.id)); if (next && d) open(d, next.revision) }
  const edit = draft?.device
  const existing = state.devices.find(d => d.id === edit?.id)
  const adjustable = telemetry?.adjustable_format === true
  const change = (patch: Partial<VirtualDevice>) => { if (draft) setDraft({ ...draft, device: { ...draft.device, ...patch } }) }
  const changedFormat = edit && existing && (edit.channels !== existing.channels || edit.format.sample_rate !== existing.format.sample_rate || edit.format.buffer_frames !== existing.format.buffer_frames)
  useEffect(() => {
    if (!expanded) return
    nameInput.current?.focus({ preventScroll: true }); nameInput.current?.select()
    const reduced = document.documentElement.dataset.reduced === 'true'
    const reveal = window.setTimeout(() => nameInput.current?.closest('.device-item')?.scrollIntoView({ block: 'nearest', behavior: reduced ? 'instant' : 'smooth' }), reduced ? 0 : 200)
    return () => clearTimeout(reveal)
  }, [expanded, edit?.id])
  if (isWindows) return <Cable state={state} commit={commit} disabled={disabled} />
  return <section className="standard-page"><div className="page-title"><span className="list-summary">{t('{count} 台设备', { count: state.devices.length })}</span><button className="button primary" disabled={disabled || state.devices.length >= 16} onClick={() => void create()}><Plus size={15} />{t("新建虚拟设备")}</button></div>
    <div className="group-list">{!state.devices.length && <div className="empty-state"><AudioLines size={22} /><p>{t("还没有虚拟设备。")}</p></div>}{state.devices.map(d => {
      const status = telemetry?.device_statuses.find(s => s.id === d.id)
      const showing = expanded && edit?.id === d.id
      return <div key={d.id} className="device-item" data-expanded={showing}><div className="group-row"><span className="row-icon"><AudioLines size={19} /></span><div className="row-title"><strong>{d.name}</strong><small>{t("{channels} 通道 · {value} kHz · {buffer_frames} 帧", { channels: d.channels, value: d.format.sample_rate / 1000, buffer_frames: d.format.buffer_frames })}</small>{status?.error && <small className="warning">{localizeMessage(status.error)}</small>}</div>
        <DeviceBadge value={status} publish={state.publish} /><button ref={el => { if (el) editButtons.current.set(d.id, el); else editButtons.current.delete(d.id) }} className="button" aria-label={`${showing ? t("收起") : t("编辑")}「${d.name}」`} aria-expanded={showing} aria-controls={`device-editor-${d.id}`} disabled={disabled} onClick={() => showing ? close() : open(d)}>{showing ? <ChevronUp size={14} /> : <Pencil size={14} />}{showing ? t("收起") : t("编辑")}</button></div>
      <div id={`device-editor-${d.id}`} className="device-disclosure" inert={!showing} aria-hidden={!showing}><div className="device-disclosure-inner">
      {draft && edit && existing && edit.id === d.id && <div className="device-editor" role="region" aria-label={t("编辑「{name}」", { name: existing.name })}><form onSubmit={async e => { e.preventDefault(); const { name, enabled, channels, format } = edit; const ok = await commit({ op: 'device.update', id: edit.id, patch: { name: name.trim(), enabled, channels, format } }, draft.revision); if (ok) close() }}>
        <label className="form-field">{t("名称")}<input ref={nameInput} value={edit.name} disabled={disabled} required maxLength={64} onChange={e => change({ name: e.target.value })} /></label>
        <div className="device-publish"><Toggle label={t("发布到系统")} checked={edit.enabled} disabled={disabled} onChange={enabled => change({ enabled })} /></div>
        <div className="format-fields"><label className="form-field">{t("通道数")}<input type="number" min="1" max="32" required disabled={disabled} value={edit.channels || ''} onChange={e => change({ channels: Number(e.target.value) })} /></label>
          <label className="form-field">{t("采样率")}<ChoiceSelect label={t("采样率")} disabled={disabled || !adjustable} value={edit.format.sample_rate} onChange={sample_rate => change({ format: { ...edit.format, sample_rate } })}
            options={[44100,48000,96000].map(value => ({ value, label: `${value / 1000} kHz` }))} /></label>
          <label className="form-field">{t("缓冲区")}<ChoiceSelect label={t("缓冲区")} disabled={disabled || !adjustable} value={edit.format.buffer_frames} onChange={buffer_frames => change({ format: { ...edit.format, buffer_frames } })}
            options={[128,256,512,1024].map(value => ({ value, label: t("{value} 帧", { value }) }))} /></label></div>
        {!adjustable && state.publish && isMac && <p className="help-text">{t("安装本版虚拟音频驱动后可调整采样率和缓冲区。")}</p>}
        {!adjustable && (edit.format.sample_rate !== 48000 || edit.format.buffer_frames !== 512) && <button type="button" className="button" disabled={disabled} onClick={() => change({ format: { sample_rate: 48000, buffer_frames: 512 } })}>{t("恢复旧驱动格式 · 48 kHz / 512 帧")}</button>}
        {edit.channels < existing.channels && <p className="warning">{t("使用此设备的节点和总线将断开超出 {channels} 通道的接线。", { channels: edit.channels })}</p>}{changedFormat && <p className="help-text">{t("应用格式后，使用此端点的客户端可能需要重新打开音频流。")}</p>}
        {state.revision !== draft.revision && <div className="notice" role="alert">{t("配置已变更。")}<button type="button" className="button" disabled={disabled} onClick={() => open(existing)}>{t("重载设备设置")}</button></div>}
        <div className="dialog-actions"><button type="button" className="icon-button danger-text first" disabled={disabled} title={t("移除设备")} aria-label={t("移除设备")} onClick={() => setRemove(true)}><Trash2 size={16} /></button><button type="button" className="button" onClick={close}>{t("取消")}</button><button className="button primary" disabled={disabled || state.revision !== draft.revision || !edit.name.trim()}>{t("应用设置")}</button></div>
      </form></div>}
      </div></div></div>
    })}</div>
    {remove && draft && edit && existing && <Dialog title={t("移除「{name}」？", { name: existing.name })} close={() => setRemove(false)}>
      <p>{t("选择此设备的节点会显示离线，接线保留。如果有总线绑定此设备，对应方案会停止并解除绑定。")}</p>{state.revision !== draft.revision && <p className="warning">{t("配置已变更，请返回并重载设备设置。")}</p>}<div className="dialog-actions"><button className="button" autoFocus onClick={() => setRemove(false)}>{t("返回")}</button><button className="button danger" disabled={disabled || state.revision !== draft.revision} onClick={() => void commit({ op: 'device.delete', id: edit.id }, draft.revision).then(s => { if (s) { setRemove(false); setExpanded(false); setDraft(null) } })}>{t("确认移除")}</button></div>
    </Dialog>}
  </section>
}

function Cable({ state, commit, disabled }: { state: Status; commit: Commit; disabled: boolean }) {
  const [pair, setPair] = useState<{ render_uid: string; capture_uid: string } | null>(null)
  const [error, setError] = useState(''), [busy, setBusy] = useState(true), [attempt, refresh] = useState(0)
  useEffect(() => {
    let active = true
    setBusy(true)
    request({ op: 'device.cable' }).then(r => { if (active) { setPair(r.pair); setError('') } }).catch(e => { if (active) { setPair(null); setError(messageOf(e)) } }).finally(() => { if (active) setBusy(false) })
    return () => { active = false }
  }, [attempt])
  const selected = state.profiles.find(p => p.id === state.active_id)!
  const connected = selected.nodes.some(n => n.kind === 'monitor' && n.uid === pair?.render_uid)
  return <section className="standard-page"><div className="group-row"><AudioLines size={20} /><div className="row-title"><strong>VB-CABLE</strong><small>{(error && localizeMessage(error)) || (busy ? t("正在查找端点…") : pair ? 'CABLE Input → CABLE Output' : t("没有检测到已安装的 VB-CABLE 端点对。"))}</small></div><button className="button" disabled={busy} onClick={() => refresh(v => v + 1)}>{t("重新检测")}</button></div>
    {pair && <div className="group-row"><div className="row-title"><strong>{selected.name}</strong><small>{t("将方案送入 CABLE Input，在录音应用中选择 CABLE Output。")}</small></div><button className="button" disabled={disabled || connected || busy} onClick={async () => { try { await request({ op: 'io.list' }); await commit({ op: 'monitor.add', id: selected.id, uid: pair.render_uid }) } catch(e) { setError(messageOf(e)) } }}>{connected ? t("已接入") : t("接入此方案")}</button></div>}</section>
}
