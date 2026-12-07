import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { useCallback, useEffect, useRef, useState } from 'react'
import { desktop, messageOf, request } from './engine'
import type { Status } from './protocol'
import { isMac, screenshot } from './platform'
import { flushPreferences } from './preferences'

const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()))

export function useDesktop(loadError: string, report: (error: string) => void) {
  const [quit, setQuit] = useState<Status | null>(null)
  const [quitError, setQuitError] = useState('')
  const [stopping, setStopping] = useState(false)
  const [capture, setCapture] = useState(false)
  const [fitted, setFitted] = useState(false)
  const [canConfirm, setCanConfirm] = useState(true)
  const requesting = useRef(false)
  const initialized = useRef(false)
  const started = useRef(false)
  const failed = useRef(false)
  const canvasReady = useCallback(() => setFitted(true), [])
  const captureFailed = useCallback((error: unknown) => {
    if (failed.current) return
    failed.current = true
    const message = messageOf(error)
    report(message)
    void invoke('screenshot_failed', { message }).catch(() => {})
  }, [report])

  async function stop(snapshot: Status) {
    setStopping(true)
    try { await flushPreferences(); await invoke('quit_app', { revision: snapshot.revision }) }
    catch (error) {
      setQuitError(messageOf(error))
      // The list and the revision the user confirms must always come from the same read.
      try { setQuit(await request({ op: 'status' })) }
      catch (readError) { setCanConfirm(false); setQuit(snapshot); setQuitError(messageOf(readError)) }
    } finally { setStopping(false) }
  }
  const requested = useCallback(async () => {
    if (requesting.current) return
    requesting.current = true
    try {
      const snapshot = await request({ op: 'status' })
      setQuitError('')
      setCanConfirm(true)
      if (snapshot.profiles.some(profile => profile.enabled)) setQuit(snapshot)
      else await stop(snapshot)
    } catch (error) {
      try { await flushPreferences(); await invoke('quit_disconnected') }
      catch (disconnectError) { report(`${messageOf(error)} · ${messageOf(disconnectError)}`) }
    }
    finally { requesting.current = false }
  }, [report])

  useEffect(() => {
    if (!desktop) return
    let active = true
    const attached = listen('cuttlefish://quit-requested', () => { if (active) void requested() })
    void attached.then(async () => {
      // The menu must work even when opening the store or connecting to the engine fails.
      if (!active || initialized.current) return
      initialized.current = true
      const needsCapture = await invoke<boolean>('frontend_ready')
      if (active) setCapture(needsCapture)
    }).catch(error => { if (active) { if (screenshot) captureFailed(error); else report(messageOf(error)) } })
    return () => { active = false; void attached.then(unlisten => unlisten()).catch(() => {}) }
  }, [requested, report, captureFailed])

  useEffect(() => {
    if (desktop && (screenshot || capture) && loadError) captureFailed(loadError)
  }, [loadError, capture, captureFailed])

  useEffect(() => {
    if (!capture || !fitted || started.current || failed.current) return
    started.current = true
    void (async () => {
      try {
        await document.fonts.ready
        await frame(); await frame()
        if (isMac) { await invoke('capture_screenshot'); return }
        const { toPng } = await import('html-to-image')
        const root = document.getElementById('root')!
        const data = await toPng(root, { pixelRatio: 1, skipFonts: true, backgroundColor: getComputedStyle(root).getPropertyValue('--bg').trim() })
        await invoke('save_screenshot', { data })
      } catch (error) { captureFailed(error) }
    })()
  }, [capture, fitted, captureFailed])
  return { preview: screenshot || capture, canvasReady, captureFailed, quit, quitError, stopping, canConfirm,
    cancel: () => setQuit(null), confirm: () => { if (quit && !stopping && canConfirm) void stop(quit) } }
}
