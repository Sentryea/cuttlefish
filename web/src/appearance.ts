import { useEffect, useLayoutEffect, useState } from 'react'

export const palette = {
  indigo: ['靛紫', '#4f46e5', '#a5b4fc'], blue: ['蓝色', '#245fd1', '#92b5ff'],
  teal: ['青色', '#087c75', '#66d7c8'], green: ['绿色', '#167641', '#78dba1'],
  orange: ['橙色', '#b4490b', '#ffb17d'], pink: ['玫红', '#b52d70', '#ffa3d1'],
  graphite: ['石墨', '#555661', '#c6c7ce'],
} as const
export type Appearance = { layout: 'auto' | 'side' | 'top'; theme: 'system' | 'light' | 'dark'; accent: keyof typeof palette; reduced: boolean }
const key = 'soundrouter.appearance.v1'
const defaults: Appearance = { layout: 'auto', theme: 'system', accent: 'teal', reduced: false }
function load(): Appearance {
  try {
    const stored = JSON.parse(localStorage.getItem(key) || '{}') as Partial<Appearance>
    return { layout: ['side','top'].includes(stored.layout ?? '') ? stored.layout! : 'auto',
      theme: ['light','dark'].includes(stored.theme ?? '') ? stored.theme! : 'system',
      accent: Object.hasOwn(palette, stored.accent ?? '') ? stored.accent! : defaults.accent, reduced: stored.reduced === true }
  } catch { return defaults }
}
function useMedia(query: string) {
  const [matches, setMatches] = useState(() => matchMedia(query).matches)
  useEffect(() => {
    const media = matchMedia(query)
    const update = () => setMatches(media.matches)
    media.addEventListener('change', update)
    return () => media.removeEventListener('change', update)
  }, [query])
  return matches
}
export function useAppearance() {
  const [prefs, setPrefs] = useState<Appearance>(load)
  const darkSystem = useMedia('(prefers-color-scheme: dark)')
  const wide = useMedia('(min-width: 1024px)')
  const reducedSystem = useMedia('(prefers-reduced-motion: reduce)')
  const dark = prefs.theme === 'dark' || (prefs.theme === 'system' && darkSystem)
  const side = prefs.layout === 'side' || (prefs.layout === 'auto' && wide)
  const reduced = reducedSystem || prefs.reduced
  useLayoutEffect(() => {
    const root = document.documentElement
    root.dataset.theme = dark ? 'dark' : 'light'
    root.dataset.reduced = String(reduced)
    root.style.setProperty('--accent', palette[prefs.accent][dark ? 2 : 1])
  }, [dark, reduced, prefs.accent])
  function change(patch: Partial<Appearance>) {
    const next = { ...prefs, ...patch }
    try { localStorage.setItem(key, JSON.stringify(next)) } catch { /* preferences still apply to this window */ }
    setPrefs(next)
  }
  return { prefs, side, reduced, change }
}
