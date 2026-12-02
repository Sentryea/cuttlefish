import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react'
import { Check, ChevronDown, X } from 'lucide-react'
import type { DeviceStatus, Status } from './protocol'
import { isMac } from './platform'
export { isMac } from './platform'
export const EditError = createContext('')

export function StatusLabel({ running, stale }: { running: boolean; stale: boolean }) {
  return <span className={`status-label ${running && !stale ? 'running' : ''}`}><i className="status-dot" />{stale ? '状态待同步' : running ? '运行中' : '已停止'}</span>
}
export function ProfilePicker({ state, select, disabled, label = '当前方案' }: { state: Status; select: (id: number) => void; disabled?: boolean; label?: string }) {
  return <select className="profile-select" aria-label={label} value={state.active_id} disabled={disabled} onChange={event => select(Number(event.target.value))}>
    {state.profiles.map(p => <option key={p.id} value={p.id}>{p.name}{p.enabled && state.active_id !== p.id ? ' · 运行中' : ''}</option>)}
  </select>
}
export function Toggle({ label, checked, onChange, disabled }: { label: string; checked: boolean; onChange: (value: boolean) => void; disabled?: boolean }) {
  return <label className="toggle-row"><span>{label}</span><input type="checkbox" role="switch" checked={checked} disabled={disabled} onChange={e => onChange(e.target.checked)} /><span className="toggle" aria-hidden="true" /></label>
}
export function Dialog({ title, children, close, locked = false }: { title: string; children: ReactNode; close: () => void; locked?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null)
  const error = useContext(EditError)
  useEffect(() => { const dialog = ref.current!; dialog.showModal(); return () => dialog.close() }, [])
  return <dialog ref={ref} className="dialog" aria-label={title} onCancel={e => { e.preventDefault(); if (!locked) close() }}>
    <h2>{title}</h2>{error && <Notice message={error} />}{children}
  </dialog>
}
export function Menu({ label, children, disabled }: { label: string; children: (close: () => void) => ReactNode; disabled?: boolean }) {
  const [open, setOpen] = useState(false)
  const el = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const outside = (e: PointerEvent) => { if (!el.current?.contains(e.target as Node)) setOpen(false) }
    const escape = (e: KeyboardEvent) => { if (e.key === 'Escape') { setOpen(false); el.current?.querySelector('button')?.focus() } }
    window.addEventListener('pointerdown', outside); window.addEventListener('keydown', escape)
    return () => { window.removeEventListener('pointerdown', outside); window.removeEventListener('keydown', escape) }
  }, [open])
  return <div ref={el} className="popover-anchor"><button className="button" aria-expanded={open} disabled={disabled} onClick={() => setOpen(!open)}>{label}<ChevronDown size={13} /></button>
    {open && <div className="popover menu-popover">{children(() => setOpen(false))}</div>}
  </div>
}
export function Notice({ message, close }: { message: string; close?: () => void }) {
  return <div role="alert" className="notice"><span>{message}</span>{close && <button className="icon-button" aria-label="关闭提示" onClick={close}><X size={14} /></button>}</div>
}
export function DeviceBadge({ value, publish }: { value?: DeviceStatus; publish: boolean }) {
  const status = value?.status
  const label = !publish ? '未发布到系统' : status === 'ready' ? '系统可用' : status === 'disabled' ? '已关闭' : status === 'checking' ? '正在发布' : status === 'unavailable' ? (isMac ? '驱动未加载' : '此平台暂不支持') : status === 'failed' ? '设置未生效' : '等待读取'
  return <span className="device-status"><i className={`status-dot ${publish && status === 'ready' ? 'live' : publish && (status === 'failed' || status === 'unavailable') ? 'checking' : ''}`} />{label}</span>
}

// Keep a draft while typing or sliding. Polling should neither reset focus nor flood the engine with writes.
export function ValueControl({ label, value, min, max, step = 1, unit = '', commit, disabled, log = false }: {
  label: string; value: number; min: number; max: number; step?: number; unit?: string; disabled?: boolean; log?: boolean; commit: (value: number) => Promise<unknown>
}) {
  const [draft, setDraft] = useState<string | null>(null)
  const numeric = draft === null || draft === '' ? value : Number(draft)
  const submit = (text: string) => {
    const n = Number(text)
    setDraft(null)
    if (text.trim() && Number.isFinite(n) && n >= min && n <= max && Math.abs(n - value) > 0.00001) void commit(n)
  }
  return <div className="value-control"><div className="field-row"><label>{label}</label><span className="value-entry"><input type="number" aria-label={`${label}数值`} min={min} max={max} step={step} disabled={disabled} value={draft ?? value}
    onChange={e => setDraft(e.target.value)} onBlur={e => submit(e.target.value)} onKeyDown={e => { if (e.key === 'Enter') e.currentTarget.blur() }} />{unit}</span></div>
    <input type="range" aria-label={label} disabled={disabled} min={log ? Math.log(min) : min} max={log ? Math.log(max) : max} step={log ? 'any' : step} value={log ? Math.log(Math.max(min, numeric)) : numeric}
      onChange={e => setDraft(log ? String(Math.round(Math.exp(Number(e.target.value)))) : e.target.value)}
      onPointerUp={() => { if (draft !== null) submit(draft) }} onKeyUp={() => { if (draft !== null) submit(draft) }} onBlur={() => { if (draft !== null) submit(draft) }} />
  </div>
}
export function TextCommit({ label, value, disabled, commit }: { label: string; value: string; disabled?: boolean; commit: (value: string) => Promise<unknown> }) {
  const [draft, setDraft] = useState<string | null>(null)
  const submit = async () => { if (draft !== null && draft.trim() && value !== draft) await commit(draft.trim()); setDraft(null) }
  return <form className="text-commit" onSubmit={e => { e.preventDefault(); void submit() }}><input aria-label={label} maxLength={64} disabled={disabled} value={draft ?? value} onChange={e => setDraft(e.target.value)} onBlur={e => { if (!e.currentTarget.form?.contains(e.relatedTarget as Node | null)) void submit() }} />
    {draft !== null && <button className="icon-button" title="保存名称" aria-label="保存名称" disabled={!draft.trim()}><Check size={14} /></button>}
  </form>
}
