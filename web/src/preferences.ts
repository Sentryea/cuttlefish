import { invoke, isTauri } from '@tauri-apps/api/core'
import type { Appearance } from './appearance'
import type { Language } from './i18n'
import { screenshot } from './platform'

type Preferences = { version: 1; appearance: Partial<Appearance> | null; language: Language | null }
type Patch = Partial<Pick<Preferences, 'appearance' | 'language'>>
declare global {
  interface Window { __CUTTLEFISH_PREFERENCES__?: { value: Preferences | null; error: string | null } }
}
export const filePreferences = isTauri() && !screenshot
const initial = window.__CUTTLEFISH_PREFERENCES__
const listeners = new Set<(error: string) => void>()
let imported = false
let pending: Patch = {}
let timer: ReturnType<typeof setTimeout> | undefined
let saving: Promise<void> | undefined
const message = (error: unknown) => error instanceof Error ? error.message : String(error)
const report = (error: unknown) => { for (const listener of listeners) listener(message(error)) }

/** File values win; legacy browser storage supplies only a missing section. */
export function preference<K extends keyof Patch>(key: K, legacy: () => Preferences[K]): Preferences[K] {
  return filePreferences && initial?.value?.[key] != null ? initial.value[key] : legacy()
}

export function savePreference(patch: Patch) {
  if (!filePreferences) return
  if (initial?.error) { report(initial.error); return }
  pending = { ...pending, ...patch }
  clearTimeout(timer)
  // Resizing the sidebar should write the final width rather than every pointer move.
  timer = setTimeout(() => { void flushPreferences().catch(() => {}) }, 180)
}

export async function flushPreferences(): Promise<void> {
  clearTimeout(timer)
  if (saving) return saving
  if (!Object.keys(pending).length) return
  saving = (async () => {
    while (Object.keys(pending).length) {
      const patch = pending
      pending = {}
      try { await invoke<Preferences>('save_desktop_preferences', { patch }) }
      catch (error) { pending = { ...patch, ...pending }; report(error); throw error }
    }
  })().finally(() => { saving = undefined })
  return saving
}

export function initializePreferences(appearance: Appearance, language: Language, listener: (error: string) => void) {
  listeners.add(listener)
  if (filePreferences && initial?.error) listener(initial.error)
  else if (filePreferences && !imported) {
    imported = true
    const patch: Patch = {}
    if (initial?.value?.appearance == null) patch.appearance = appearance
    if (initial?.value?.language == null) patch.language = language
    if (Object.keys(patch).length) savePreference(patch)
  }
  return () => { listeners.delete(listener) }
}
