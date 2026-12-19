import { t } from './i18n'
import { Channel, invoke, isTauri } from '@tauri-apps/api/core'
import { useCallback, useEffect, useRef, useState } from 'react'
import type { EditRequest, EngineRequest, Profile, ResultFor, Status, Sync, Telemetry } from './protocol'
import { screenshot } from './platform'

export const desktop = isTauri()
export function request<R extends EngineRequest>(request: R): Promise<ResultFor<R>> {
  return invoke('engine_request', { request })
}
export const messageOf = (error: unknown) => error instanceof Error ? error.message : String(error)
type WithoutRevision<T> = T extends unknown ? Omit<T, 'expected_revision'> : never
export type Edit = WithoutRevision<EditRequest> | { op: 'profile.start' | 'profile.stop'; id: number }
export type Commit = (edit: Edit, revision?: number) => Promise<Status | null>
export const activeProfile = (state: Status) => state.profiles.find(p => p.id === state.active_id)!
export const busOf = (profile: Profile) => profile.nodes.filter(n => n.kind === 'bus').find(n => n.id === 'bus')

export function useEngine() {
  const [state, setState] = useState<Status | null>(null)
  const [telemetry, setTelemetry] = useState<Telemetry | null>(null)
  const [disconnected, setDisconnected] = useState('')
  const [issue, setIssue] = useState('')
  const [busy, setBusy] = useState(false)
  const current = useRef<Status | null>(null)
  const editing = useRef(false)
  const generation = useRef(0)
  const [connecting, setConnecting] = useState(false)
  const [attempt, setAttempt] = useState(0)
  const accept = useCallback((next: Status) => {
    const before = current.current
    if (before && (before.pid !== next.pid || before.revision > next.revision)) return
    if (!before || before.active_id !== next.active_id) setTelemetry(null)
    current.current = next
    setState(next)
  }, [])
  useEffect(() => {
    if (!desktop) { setDisconnected(t("打开 cuttlefish 桌面应用即可连接本机引擎。")); return }
    let active = true
    let subscription: number | undefined
    const ticket = generation.current
    const valid = () => active && generation.current === ticket
    const failed = (error: unknown) => {
      if (!valid()) return
      setDisconnected(messageOf(error)); setTelemetry(null); setConnecting(false)
    }
    const receive = (sync: Sync) => {
      if (!valid()) return
      const before = current.current
      if (before && (sync.revision < before.revision || (sync.state && sync.state.pid !== before.pid))) return
      if (sync.state) accept(sync.state)
      if (!current.current) { failed(t("引擎没有返回方案状态。")); return }
      if (sync.revision === current.current.revision && sync.telemetry.profile_id === current.current.active_id) setTelemetry(sync.telemetry)
      setDisconnected(''); setConnecting(false)
    }
    const unsubscribe = (id: number) => void invoke('unsubscribe_engine', { id }).catch(() => {})
    if (screenshot) void request({ op: 'sync' }).then(receive).catch(failed)
    else {
      const onEvent = new Channel<{ data: Sync } | { error: string }>()
      onEvent.onmessage = event => 'error' in event ? failed(event.error) : receive(event.data)
      void invoke<number>('subscribe_engine', { onEvent }).then(id => { if (valid()) subscription = id; else unsubscribe(id) }).catch(failed)
    }
    return () => { active = false; if (subscription !== undefined) unsubscribe(subscription) }
  }, [attempt, accept])
  const reconnect = useCallback(async () => {
    const ticket = ++generation.current
    setConnecting(true)
    try {
      await invoke('reconnect_engine')
      if (generation.current !== ticket) return
      current.current = null; setState(null); setTelemetry(null); setIssue(''); setDisconnected(''); setAttempt(n => n + 1)
    } catch (error) { if (generation.current === ticket) { setDisconnected(messageOf(error)); setConnecting(false) } }
  }, [])
  const commit: Commit = useCallback(async (edit, revision = current.current?.revision) => {
    if (screenshot || revision === undefined || editing.current) return null
    editing.current = true
    const ticket = generation.current
    setBusy(true)
    try {
      const next = await request({ ...edit, expected_revision: revision })
      if (generation.current !== ticket) return null
      accept(next)
      setIssue('')
      return next
    } catch (error) {
      if (generation.current !== ticket) return null
      setIssue(messageOf(error))
      try { const fresh = await request({ op: 'sync' }); if (fresh.state && generation.current === ticket) accept(fresh.state) }
      catch (syncError) { if (generation.current === ticket) setDisconnected(messageOf(syncError)) }
      return null
    } finally {
      editing.current = false
      setBusy(false)
    }
  }, [accept])
  const refreshState = useCallback(async () => {
    if (screenshot) return null
    const ticket = generation.current
    try {
      const next = await request({ op: 'status' })
      if (generation.current !== ticket) return null
      current.current = next
      setState(next)
      return next
    } catch (error) {
      if (generation.current === ticket) setIssue(messageOf(error))
      return null
    }
  }, [])
  return { state, telemetry, busy, connecting, disconnected, issue, setIssue, reconnect, commit, refreshState }
}
