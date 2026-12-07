import { message as localizeMessage } from './messages'
import { t } from './i18n'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { useCallback, useEffect, useRef, useState } from 'react'
import { Keyboard } from 'lucide-react'
import { Notice } from './controls'
import { desktop, messageOf } from './engine'
import { isMac } from './platform'
import './recording-shortcuts.css'

type Action = 'start' | 'stop'
type Bindings = Record<Action, string | null>
interface Snapshot { bindings: Bindings; active: boolean; error: string | null }
const empty: Snapshot = { bindings: { start: null, stop: null }, active: false, error: null }
const labels: Record<Action, string> = { start: '开始录音', stop: '停止录音' }

export function useRecordingShortcuts(preview: boolean, report: (error: string) => void) {
  const available = desktop && !preview
  const [snapshot, setSnapshot] = useState(empty)
  const [loaded, setLoaded] = useState(false)
  const [readError, setReadError] = useState('')
  const refresh = useCallback(async () => {
    const next = await invoke<Snapshot>('recording_shortcuts')
    setSnapshot(next); setLoaded(true); setReadError('')
    return next
  }, [])
  useEffect(() => {
    if (!available) return
    let active = true
    const attached = listen<string>('cuttlefish://recording-shortcut-error', event => {
      if (!active) return
      setSnapshot(previous => ({ ...previous, error: event.payload }))
      report(event.payload)
    })
    void attached.then(async () => { if (active) return refresh() }).then(next => {
      if (active && next && next.error) report(next.error)
    }).catch(error => { if (active) { setReadError(messageOf(error)); report(messageOf(error)) } })
    return () => { active = false; void attached.then(unlisten => unlisten()).catch(() => {}) }
  }, [available, refresh, report])
  const change = useCallback(async (command: 'save_recording_shortcuts' | 'capture_recording_shortcuts', args: Record<string, unknown>) => {
    try {
      const next = await invoke<Snapshot>(command, args)
      setSnapshot(next)
      return next
    } catch (error) {
      try { await refresh() } catch (read) { setReadError(messageOf(read)) }
      throw error
    }
  }, [refresh])
  return { available, loaded, snapshot, readError, refresh, change, report }
}

type ShortcutSettings = ReturnType<typeof useRecordingShortcuts>

function accelerator(event: KeyboardEvent): string | null {
  const { code } = event
  if (/^(Control|Alt|Meta|Shift)(Left|Right)$/.test(code) || code === 'Unidentified') return null
  const supported = /^(Key[A-Z]|Digit[0-9]|F([1-9]|1[0-9]|2[0-4])|Numpad[0-9])$/.test(code)
    || ['Space', 'Tab', 'Enter', 'Backspace', 'Delete', 'Insert', 'Home', 'End', 'PageUp', 'PageDown',
      'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Backquote', 'Minus', 'Equal', 'BracketLeft',
      'BracketRight', 'Backslash', 'Semicolon', 'Quote', 'Comma', 'Period', 'Slash', 'NumpadAdd',
      'NumpadSubtract', 'NumpadMultiply', 'NumpadDivide', 'NumpadDecimal', 'NumpadEnter'].includes(code)
  if (!supported) throw new Error(t("此按键不支持，请换一个组合键。"))
  if (!(event.metaKey || event.ctrlKey || event.altKey) && !/^F\d+$/.test(code)) {
    throw new Error(t("请搭配 {value}，或使用 F1–F24 功能键。", { value: isMac ? t("Command、Ctrl 或 Option") : t("Ctrl 或 Alt") }))
  }
  return [event.ctrlKey && 'Control', event.altKey && 'Alt', event.shiftKey && 'Shift', event.metaKey && 'Super', code].filter(Boolean).join('+')
}

const keyNames: Record<string, string> = { Space: '空格', Tab: 'Tab', Enter: 'Enter', Escape: 'Esc', Backspace: 'Backspace',
  ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→', Backquote: '`', Minus: '−', Equal: '=',
  BracketLeft: '[', BracketRight: ']', Backslash: '\\', Semicolon: ';', Quote: "'", Comma: ',', Period: '.', Slash: '/' }
function keyLabel(key: string) {
  const lower = key.toLowerCase()
  if (lower === 'super' || lower === 'meta' || lower === 'cmd') return isMac ? 'Command' : 'Super'
  if (lower === 'control' || lower === 'ctrl') return 'Ctrl'
  if (lower === 'alt') return isMac ? 'Option' : 'Alt'
  if (lower === 'shift') return 'Shift'
  const code = Object.keys(keyNames).find(code => code.toLowerCase() === lower)
  return code ? t(keyNames[code]) : key.replace(/^Key/i, '').replace(/^Digit/i, '').replace(/^Numpad/i, 'Num ')
}
function Keys({ value }: { value: string }) {
  return <span className="recording-shortcut-keys">{value.split('+').map((key, i) => <kbd key={i}>{keyLabel(key)}</kbd>)}</span>
}

export function RecordingShortcuts({ settings }: { settings: ShortcutSettings }) {
  const { available, loaded, snapshot, readError, change, refresh, report } = settings
  const [capturing, setCapturing] = useState<Action | null>(null)
  const [draft, setDraft] = useState<string | null>(null)
  const [hint, setHint] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [held, setHeld] = useState(false)
  const heldCode = useRef<string | null>(null)
  const active = useRef(true)
  const session = useRef<Promise<Snapshot> | null>(null)
  const captureButton = useRef<HTMLButtonElement>(null)

  useEffect(() => {
    active.current = true
    return () => {
      active.current = false
      // Finish a pending suspension before restoring, including navigation during capture.
      if (session.current) void session.current.catch(() => {}).then(() => change('capture_recording_shortcuts', { capturing: false })).catch(error => report(messageOf(error)))
    }
  }, [change, report])

  const cancel = useCallback(async () => {
    if (!session.current) return
    setBusy(true)
    try {
      await session.current
      await change('capture_recording_shortcuts', { capturing: false })
    } catch (error) { if (active.current) setError(messageOf(error)) }
    finally {
      session.current = null
      heldCode.current = null
      if (active.current) { setCapturing(null); setDraft(null); setHint(''); setHeld(false); setBusy(false) }
    }
  }, [change])

  useEffect(() => {
    if (!capturing) return
    captureButton.current?.focus()
    const down = (event: KeyboardEvent) => {
      if (event.code === 'Escape' && !busy) { event.preventDefault(); event.stopImmediatePropagation(); void cancel(); return }
      if (heldCode.current) { event.preventDefault(); event.stopImmediatePropagation(); return }
      if (draft) return
      event.preventDefault(); event.stopImmediatePropagation()
      if (event.repeat || event.isComposing || busy) return
      try { const value = accelerator(event); if (value) { heldCode.current = event.code; setHeld(true); setDraft(value); setHint('') } }
      catch (error) { setHint(messageOf(error)) }
    }
    const up = (event: KeyboardEvent) => {
      if (event.code === heldCode.current) { event.preventDefault(); event.stopImmediatePropagation(); heldCode.current = null; setHeld(false) }
    }
    const blur = () => { if (!busy) void cancel() }
    window.addEventListener('keydown', down, true)
    window.addEventListener('keyup', up, true)
    window.addEventListener('blur', blur)
    return () => { window.removeEventListener('keydown', down, true); window.removeEventListener('keyup', up, true); window.removeEventListener('blur', blur) }
  }, [capturing, draft, busy, cancel])

  async function capture(action: Action) {
    setBusy(true); setError(''); setDraft(null); setHint(''); setHeld(false)
    heldCode.current = null
    session.current = change('capture_recording_shortcuts', { capturing: true })
    try {
      await session.current
      if (active.current) setCapturing(action)
    } catch (error) { session.current = null; if (active.current) setError(messageOf(error)) }
    finally { if (active.current) setBusy(false) }
  }

  async function save(bindings: Bindings) {
    setBusy(true); setError('')
    try { await change('save_recording_shortcuts', { bindings }) }
    catch (error) { if (active.current) setError(messageOf(error)) }
    finally {
      session.current = null
      heldCode.current = null
      if (active.current) { setCapturing(null); setDraft(null); setHint(''); setHeld(false); setBusy(false) }
    }
  }

  const disabled = !available || !loaded || busy
  const problem = error || readError || snapshot.error
  return <section className="recording-shortcuts" aria-labelledby="recording-shortcuts-heading">
    <h2 id="recording-shortcuts-heading">{t("录音快捷键")}</h2>
    <p className="recording-shortcuts-description">{t("控制当前方案的所有录音节点，窗口隐藏或最小化后仍可使用。")}</p>
    {!available && <p className="recording-shortcuts-availability">{desktop ? t("只读预览不注册系统快捷键。") : t("在 cuttlefish 桌面应用中设置系统快捷键。")}</p>}
    <div className="group-list">{(['start', 'stop'] as const).map(action => <div className="setting-row recording-shortcut-row" key={action}>
      <div className="row-title"><strong>{t(labels[action])}</strong><small>{action === 'start' ? t("开启录音并运行当前方案") : t("结束录音，保持其他音频运行")}</small></div>
      {capturing === action ? <div className="recording-shortcut-editor">
        <button ref={captureButton} type="button" className="recording-shortcut-capture" aria-label={t("{value}录入{value2}快捷键", { value: draft ? t("重新") : t("正在"), value2: t(labels[action]) })} aria-describedby="recording-shortcut-hint" disabled={busy} onClick={() => { setDraft(null); setHint('') }}>{draft ? <Keys value={draft} /> : <><Keyboard size={15} /><span>{t("请按组合键")}</span></>}</button>
        <div className="recording-shortcut-actions"><button className="button" disabled={busy} onClick={() => void cancel()}>{t("取消")}</button><button className="button primary" disabled={busy || !draft || held} onClick={() => draft && void save({ ...snapshot.bindings, [action]: draft })}>{busy ? t("保存中…") : t("保存")}</button></div>
      </div> : <div className="recording-shortcut-actions">
        <button type="button" className="button recording-shortcut-value" aria-label={t("设置{value}快捷键{value2}", { value: t(labels[action]), value2: snapshot.bindings[action] ? t("，当前为 {value}", { value: snapshot.bindings[action] }) : '' })} disabled={disabled || !!capturing} onClick={() => void capture(action)}>{snapshot.bindings[action] ? <Keys value={snapshot.bindings[action]} /> : <span>{available && !loaded ? t("正在读取…") : t("录入快捷键")}</span>}</button>
        <button type="button" className="button" disabled={disabled || !!capturing || !snapshot.bindings[action]} onClick={() => void save({ ...snapshot.bindings, [action]: null })}>{t("清除")}</button>
      </div>}
    </div>)}</div>
    {capturing && <p id="recording-shortcut-hint" className="recording-shortcut-hint" role="status">{(hint && localizeMessage(hint)) || (held ? t("松开按键后保存。") : draft ? t("保存此组合键，或点击组合键重新录入；Esc 取消。") : t("按下组合键后保存；Esc 取消。"))}</p>}
    {problem && <div className="recording-shortcuts-error"><Notice message={problem} />{readError && <button className="button" disabled={busy} onClick={() => void refresh().catch(error => setError(messageOf(error)))}>{t("重新读取")}</button>}{!capturing && !snapshot.active && !readError && available && loaded && <button className="button" disabled={busy} onClick={() => void save(snapshot.bindings)}>{t("重新注册")}</button>}</div>}
  </section>
}
