import { message as localizeMessage } from './messages'
import { t } from './i18n'
import { useEffect, useRef, useState } from 'react'
import { AudioLines, ChevronUp, Pencil, Plus, Trash2 } from 'lucide-react'
import { DeviceBadge, Dialog, isMac, Toggle } from './controls'
import { ChoiceSelect } from './ChoiceSelect'
import type { Commit } from './engine'
import { DriverManager } from './DriverManager'
import { isWindows } from './platform'
import type { Status, Telemetry, VirtualDevice } from './protocol'

const bufferChoices = [128, 256, 512, 1024]

export function Devices({ state, telemetry, commit, disabled }: { state: Status; telemetry: Telemetry | null; commit: Commit; disabled: boolean }) {
  const [draft, setDraft] = useState<{ device: VirtualDevice; revision: number } | null>(null)
  const [expanded, setExpanded] = useState(false)
  const [remove, setRemove] = useState(false)
  const nameInput = useRef<HTMLInputElement>(null)
  const editButtons = useRef(new Map<number, HTMLButtonElement>())
  const open = (device: VirtualDevice, revision = state.revision) => { setDraft({ device, revision }); setExpanded(true); setRemove(false) }
  const close = () => { setExpanded(false); if (draft) editButtons.current.get(draft.device.id)?.focus() }
  const create = async () => {
    // Windows saves the initial name when it creates the system endpoints.
    const next = await commit(isWindows ? { op: 'device.create', patch: { enabled: false } } : { op: 'device.create' })
    const device = next?.devices.find(d => !state.devices.some(old => old.id === d.id))
    if (next && device) open(device, next.revision)
  }
  const edit = draft?.device
  const existing = state.devices.find(d => d.id === edit?.id)
  const adjustable = telemetry?.adjustable_format === true
  const usbBackend = state.windows_virtual_backend === 'uac2'
  const adjustableWindows = adjustable && (usbBackend || state.windows_virtual_backend === 'portcls')
  const windowsChannels = adjustableWindows && usbBackend ? [2, 4, 8] : [2]
  const windowsBuffers = adjustableWindows ? (usbBackend ? bufferChoices : bufferChoices.slice(0, 3)) : [512]
  const needsWindowsFormat = isWindows && edit && (!windowsChannels.includes(edit.channels) || edit.format.sample_rate !== 48000 || !windowsBuffers.includes(edit.format.buffer_frames))
  const change = (patch: Partial<VirtualDevice>) => { if (draft) setDraft({ ...draft, device: { ...draft.device, ...patch } }) }
  const changedFormat = edit && existing && (edit.channels !== existing.channels || edit.format.sample_rate !== existing.format.sample_rate || edit.format.buffer_frames !== existing.format.buffer_frames)
  useEffect(() => {
    if (!expanded) return
    nameInput.current?.focus({ preventScroll: true }); nameInput.current?.select()
    const reduced = document.documentElement.dataset.reduced === 'true'
    const reveal = window.setTimeout(() => nameInput.current?.closest('.device-item')?.scrollIntoView({ block: 'nearest', behavior: reduced ? 'instant' : 'smooth' }), reduced ? 0 : 200)
    return () => clearTimeout(reveal)
  }, [expanded, edit?.id])
  return <section className="standard-page"><DriverManager publish={state.publish} disabled={disabled} runtime={telemetry?.driver_status} usbBackend={usbBackend} />
    <div className="page-title"><span className="list-summary">{t('{count} 台设备', { count: state.devices.length })}</span><button className="button primary" disabled={disabled || state.devices.length >= 16} onClick={() => void create()}><Plus size={15} />{t("新建虚拟设备")}</button></div>
    <div className="group-list">{!state.devices.length && <div className="empty-state"><AudioLines size={22} /><p>{t("还没有虚拟设备。")}</p></div>}{state.devices.map(d => {
      const status = telemetry?.device_statuses.find(s => s.id === d.id)
      const showing = expanded && edit?.id === d.id
      return <div key={d.id} className="device-item" data-expanded={showing}><div className="group-row"><span className="row-icon"><AudioLines size={19} /></span><div className="row-title"><strong>{d.name}</strong><small>{t("{channels} 通道 · {value} kHz · {buffer_frames} 帧", { channels: d.channels, value: d.format.sample_rate / 1000, buffer_frames: d.format.buffer_frames })}</small>{status?.error && <small className="warning">{localizeMessage(status.error)}</small>}</div>
        <DeviceBadge value={status} publish={state.publish} /><button ref={el => { if (el) editButtons.current.set(d.id, el); else editButtons.current.delete(d.id) }} className="button" aria-label={`${showing ? t("收起") : t("编辑")}「${d.name}」`} aria-expanded={showing} aria-controls={`device-editor-${d.id}`} disabled={disabled} onClick={() => showing ? close() : open(d)}>{showing ? <ChevronUp size={14} /> : <Pencil size={14} />}{showing ? t("收起") : t("编辑")}</button></div>
      <div id={`device-editor-${d.id}`} className="device-disclosure" inert={!showing} aria-hidden={!showing}><div className="device-disclosure-inner">
      {draft && edit && existing && edit.id === d.id && <div className="device-editor" role="region" aria-label={t("编辑「{name}」", { name: existing.name })}><form onSubmit={async e => { e.preventDefault(); const { name, enabled, channels, format } = edit; const ok = await commit({ op: 'device.update', id: edit.id, patch: { name: name.trim(), enabled, channels, format } }, draft.revision); if (ok) close() }}>
        <label className="form-field">{t("名称")}<input ref={nameInput} value={edit.name} disabled={disabled} required maxLength={64} aria-describedby={isWindows ? `windows-device-name-${d.id}` : undefined} onChange={e => change({ name: e.target.value })} /></label>
        <div className="device-publish"><Toggle label={t("发布到系统")} checked={edit.enabled} disabled={disabled} onChange={enabled => change({ enabled })} /></div>
        {isWindows ? <div>
          <p id={`windows-device-name-${d.id}`} className="help-text">{t("Windows 在首次发布时保存此名称。之后可在声音控制面板中更改系统显示名称。")}</p>
          {adjustableWindows ? <>
            <div className="format-fields"><label className="form-field">{t("通道数")}<ChoiceSelect label={t("通道数")} disabled={disabled || !usbBackend}
              value={windowsChannels.includes(edit.channels) ? edit.channels : null} placeholder={t("{channels} 通道", { channels: edit.channels })}
              onChange={channels => change({ channels })} options={windowsChannels.map(value => ({ value, label: t("{channels} 通道", { channels: value }) }))} /></label>
              <label className="form-field">{t("采样率")}<ChoiceSelect label={t("采样率")} disabled
                value={edit.format.sample_rate === 48000 ? 48000 : null} placeholder={`${edit.format.sample_rate / 1000} kHz`}
                onChange={() => {}} options={[{ value: 48000, label: '48 kHz' }]} /></label>
              <label className="form-field">{t("桥接缓冲")}<ChoiceSelect label={t("桥接缓冲")} disabled={disabled}
                value={windowsBuffers.includes(edit.format.buffer_frames) ? edit.format.buffer_frames : null} placeholder={t("{value} 帧", { value: edit.format.buffer_frames })}
                onChange={buffer_frames => change({ format: { ...edit.format, buffer_frames } })} options={windowsBuffers.map(value => ({ value, label: t("{value} 帧", { value }) }))} /></label></div>
            <p className="help-text">{t("桥接缓冲设置引擎每次交换的帧数。Windows 和 DAW 的缓冲由各自设置。")}</p>
            {usbBackend && edit.channels !== existing.channels && <p className="help-text">{t("通道数变更会重新发布 USB 端点。应用设置后，请在 DAW 中重新打开端点。")}</p>}
          </> : <p className="help-text">{t("Windows 虚拟设备使用双声道、48 kHz 和 512 帧桥接缓冲。")}</p>}
          {needsWindowsFormat && <button type="button" className="button" disabled={disabled} onClick={() => change({
            channels: windowsChannels.includes(edit.channels) ? edit.channels : 2,
            format: { sample_rate: 48000, buffer_frames: windowsBuffers.includes(edit.format.buffer_frames) ? edit.format.buffer_frames : 512 },
          })}>{t("使用 Windows 格式")}</button>}
        </div> : <>
          <div className="format-fields"><label className="form-field">{t("通道数")}<input type="number" min="1" max="32" required disabled={disabled} value={edit.channels || ''} onChange={e => change({ channels: Number(e.target.value) })} /></label>
            <label className="form-field">{t("采样率")}<ChoiceSelect label={t("采样率")} disabled={disabled || !adjustable} value={edit.format.sample_rate} onChange={sample_rate => change({ format: { ...edit.format, sample_rate } })}
              options={[44100,48000,96000].map(value => ({ value, label: `${value / 1000} kHz` }))} /></label>
            <label className="form-field">{t("缓冲区")}<ChoiceSelect label={t("缓冲区")} disabled={disabled || !adjustable} value={edit.format.buffer_frames} onChange={buffer_frames => change({ format: { ...edit.format, buffer_frames } })}
              options={bufferChoices.map(value => ({ value, label: t("{value} 帧", { value }) }))} /></label></div>
          {!adjustable && state.publish && isMac && <p className="help-text">{t("安装本版虚拟音频驱动后可调整采样率和缓冲区。")}</p>}
          {!adjustable && (edit.format.sample_rate !== 48000 || edit.format.buffer_frames !== 512) && <button type="button" className="button" disabled={disabled} onClick={() => change({ format: { sample_rate: 48000, buffer_frames: 512 } })}>{t("恢复旧驱动格式 · 48 kHz / 512 帧")}</button>}
        </>}
        {edit.channels < existing.channels && <p className="warning">{t("使用此设备的节点和总线将断开超出 {channels} 通道的接线。", { channels: edit.channels })}</p>}{changedFormat && (!isWindows || !adjustableWindows) && <p className="help-text">{t("应用格式后，使用此端点的客户端可能需要重新打开音频流。")}</p>}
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
