import { useSyncExternalStore } from 'react'
import { en } from './locales/en'
import { filePreferences, preference, savePreference } from './preferences'

export type Language = 'system' | 'zh-CN' | 'en'
export type Locale = Exclude<Language, 'system'>
type Values = Record<string, string | number>
const storageKey = 'cuttlefish.language'
const listeners = new Set<() => void>()
const valid = (value: unknown): value is Language => value === 'system' || value === 'zh-CN' || value === 'en'
function savedLanguage(): Language {
  try { const value = preference('language', () => { const value = localStorage.getItem(storageKey); return valid(value) ? value : null }); return valid(value) ? value : 'system' } catch { return 'system' }
}
let language = savedLanguage()
export function systemLocale(languages: readonly string[]): Locale {
  for (const value of languages) {
    if (/^zh(?:-|$)/i.test(value)) return 'zh-CN'
    if (/^en(?:-|$)/i.test(value)) return 'en'
  }
  return 'en'
}
export const locale = (): Locale => language === 'system' ? systemLocale(navigator.languages) : language
let snapshot = `${language}:${locale()}`
function publish() {
  snapshot = `${language}:${locale()}`
  document.documentElement.lang = locale()
  for (const listener of listeners) listener()
}
document.documentElement.lang = locale()
window.addEventListener('languagechange', () => { if (language === 'system') publish() })
window.addEventListener('storage', event => {
  if (!filePreferences && (event.key === storageKey || event.key === null)) { language = savedLanguage(); publish() }
})
export function setLanguage(value: Language) {
  language = value
  if (filePreferences) savePreference({ language: value })
  else try { localStorage.setItem(storageKey, value) } catch { /* The selection still applies to this window. */ }
  publish()
}
export function useLanguage() {
  useSyncExternalStore(listener => { listeners.add(listener); return () => { listeners.delete(listener) } }, () => snapshot)
  return { language, locale: locale(), setLanguage }
}

/** Source-language keys keep the Chinese copy beside its use. Named values can be reordered by translators. */
export function t(source: string, values: Values = {}): string {
  const translated = locale() === 'en' && Object.hasOwn(en, source) ? en[source] : undefined
  const message = typeof translated === 'object'
    ? translated[Number(values.count) === 1 ? 'one' : 'other'] : translated ?? source
  return message.replace(/\{(\w+)\}/g, (token, name: string) => Object.hasOwn(values, name) ? String(values[name]) : token)
}
export function number(value: number, digits = 0) {
  return new Intl.NumberFormat(locale(), { minimumFractionDigits: digits, maximumFractionDigits: digits }).format(value)
}
export function dateTime(value: string | number, options?: Intl.DateTimeFormatOptions) {
  const date = new Date(value)
  return Number.isNaN(date.getTime()) ? String(value) : new Intl.DateTimeFormat(locale(), options ?? { dateStyle: 'medium', timeStyle: 'medium', hour12: false }).format(date)
}
