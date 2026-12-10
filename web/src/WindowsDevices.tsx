import { useEffect, useRef, useState } from 'react'
import { RefreshCw } from 'lucide-react'
import { AsioPicker } from './AsioPicker'
import { ChoiceSelect } from './ChoiceSelect'
import { deviceLabel } from './deviceChoices'
import { messageOf, request } from './engine'
import { t } from './i18n'
import { message } from './messages'
import type { IODevices, PhysicalDevice, StreamStats } from './protocol'

export function windowsBackend(uid?: string) {
  const prefix = uid?.split(':', 1)[0]
  return prefix === 'asio' ? 'ASIO' : prefix === 'ks' ? 'KS' : prefix === 'mme' ? 'MME' : null
}

export function WindowsDevices({ io, uid, name, stream, input, disabled, select }: {
  io: IODevices; uid?: string; name: string; stream?: StreamStats; input: boolean; disabled: boolean
  select: (uid: string) => Promise<unknown>
}) {
  const backend = windowsBackend(uid)
  const [expanded, setExpanded] = useState(!!backend)
  const [attempt, refresh] = useState(0)
  const refreshRequested = useRef(false)
  const [devices, setDevices] = useState<PhysicalDevice[] | null>(null)
  const [error, setError] = useState('')
  useEffect(() => {
    if (!expanded || !io.legacy_io) return
    let active = true
    let timer: ReturnType<typeof setTimeout>
    const deadline = performance.now() + 8000
    setDevices(null)
    setError('')
    async function poll(refresh: boolean) {
      try {
        const result = await request({ op: 'io.legacy', refresh })
        if (!active) return
        if (!result.busy) setDevices(input ? result.inputs : result.outputs)
        else if (performance.now() < deadline) timer = setTimeout(() => void poll(false), 200)
        else setError('等待 KS 和 MME 设备超时。请稍后重试。')
      } catch (error) {
        if (active) setError(messageOf(error))
      }
    }
    const refresh = refreshRequested.current
    refreshRequested.current = false
    void poll(refresh)
    return () => { active = false; clearTimeout(timer) }
  }, [expanded, attempt, io.legacy_io, input])
  return <details className="audio-advanced" open={expanded} onToggle={event => setExpanded(event.currentTarget.open)}>
    <summary>{backend ? t("高级设备 · {backend}", { backend }) : t("高级音频设备")}</summary>
    {io.legacy_io && <>
      <div className="legacy-device-heading"><span>{t("兼容模式")}</span>
        <button className="icon-button" type="button" title={t("刷新设备")} aria-label={t("刷新设备")} disabled={!devices && !error}
          onClick={() => { refreshRequested.current = true; refresh(value => value + 1) }}><RefreshCw size={14} /></button></div>
      {error ? <p className="warning" role="status">{message(error)}</p> : !devices ? <p className="help-text" role="status">{t("正在检测 KS 和 MME 设备…")}</p> : null}
      {(['KS', 'MME'] as const).map(host => {
        const options = (devices ?? []).filter(device => windowsBackend(device.id) === host).map(device => ({ value: device.id, label: deviceLabel(device) }))
        const selected = backend === host && uid ? uid : null
        const values = selected && !options.some(option => option.value === selected)
          ? [{ value: selected, label: devices ? t("{name} · 离线", { name }) : name, disabled: true }, ...options] : options
        return <label className="form-field" key={host}>{host === 'KS' ? 'KS (Kernel Streaming)' : 'MME (Multimedia)'}
          <ChoiceSelect label={t("选择 {backend} 设备", { backend: host })} value={selected} options={values} disabled={disabled || !options.length}
            placeholder={devices && !options.length ? t("无可用设备") : t("选择…")} onChange={uid => void select(uid)} />
        </label>
      })}
    </>}
    {io.asio_drivers && <AsioPicker drivers={io.asio_drivers} uid={uid} stream={stream} input={input} disabled={disabled} select={select} />}
    {backend === 'ASIO' && !io.asio_drivers && <p className="help-text">{t("此构建未包含 ASIO 支持。")}</p>}
    {(backend === 'KS' || backend === 'MME') && !io.legacy_io && <p className="help-text">{t("此构建未包含 KS 或 MME 支持。")}</p>}
  </details>
}
