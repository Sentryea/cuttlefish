import { useCallback, useEffect, useRef, useState } from 'react'
import { messageOf, request } from './engine'
import type { PluginLibrary } from './protocol'

export function useLibrary(enabled: boolean) {
  const [library, setLibrary] = useState<PluginLibrary | null>(null)
  const [error, setError] = useState('')
  const [pending, setPending] = useState(false)
  const working = useRef(false)
  const load = useCallback(async (op: 'plugins.list' | 'plugins.scan' | 'plugins.probe', id?: string) => {
    if (working.current) return
    working.current = true; setPending(true)
    try { setLibrary(await request(op === 'plugins.probe' ? { op, plugin_id: id! } : { op })); setError('') }
    catch (err) { setError(messageOf(err)); setLibrary(prev => prev && { ...prev, busy: false }) }
    finally { working.current = false; setPending(false) }
  }, [])
  useEffect(() => { if (enabled) void load('plugins.list') }, [enabled, load])
  useEffect(() => {
    if (!enabled || !library?.busy) return
    const timer = window.setTimeout(() => void load('plugins.list'), 400)
    return () => clearTimeout(timer)
  }, [enabled, library, load])
  return { library, error, load, busy: pending || !!library?.busy }
}
