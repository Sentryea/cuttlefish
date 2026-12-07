import { locale } from './i18n'
import { en } from './locales/en'
import { errors } from './locales/errors'

// The engine and OS retain their diagnostic strings. Adapt application-owned
// legacy messages at the display boundary, leaving paths and external details intact.
const catalog = { ...en, ...errors }
const escape = (value: string) => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
function normalized(value: string) {
  let index = 0
  return value.replace(/\{\}/g, () => `{arg${index++}}`)
}
function pattern(value: string) {
  const names: string[] = []
  let expression = '', cursor = 0
  for (const match of value.matchAll(/\{(\w+)\}/g)) {
    expression += escape(value.slice(cursor, match.index)) + '([\\s\\S]*?)'
    names.push(match[1]); cursor = match.index! + match[0].length
  }
  return { regex: new RegExp('^' + expression + escape(value.slice(cursor)) + '$'), names }
}
const entries = Object.entries(catalog).flatMap(([source, translation]) => {
  const chinese = normalized(source)
  const english = (typeof translation === 'string' ? [translation] : [translation.one, translation.other]).map(normalized)
  return english.map(value => ({ chinese, english: value, zh: pattern(chinese), en: pattern(value) }))
}).sort((a, b) => b.chinese.replace(/\{\w+\}/g, '').length - a.chinese.replace(/\{\w+\}/g, '').length)

export function message(value: string, depth = 0): string {
  if (!value || depth > 3) return value
  const chinese = locale() === 'zh-CN'
  for (const entry of entries) {
    const from = chinese ? entry.en : entry.zh
    const match = from.regex.exec(value)
    if (!match) continue
    const values = Object.fromEntries(from.names.map((name, i) => [name,
      name === 'error' || name === 'e' ? message(match[i + 1], depth + 1) : match[i + 1]]))
    return (chinese ? entry.chinese : entry.english).replace(/\{(\w+)\}/g, (token, name: string) => values[name] ?? token)
  }
  return value
}
