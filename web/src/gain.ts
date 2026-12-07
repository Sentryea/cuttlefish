export const MIN_GAIN_DB = -60
export const MAX_GAIN_DB = 24
export const GAIN_STEP_DB = 0.1

export const amplitudeToDb = (amplitude: number) => amplitude > 0 ? 20 * Math.log10(amplitude) : -Infinity
export const dbToAmplitude = (db: number) => db === -Infinity ? 0 : 10 ** (db / 20)
export const formatGainDb = (db: number) => db === -Infinity ? '−∞' : `${db >= 0.05 ? '+' : ''}${(Math.abs(db) < 0.05 ? 0 : db).toFixed(1)}`

export function parseGainDb(text: string): number | null {
  const value = text.trim().replace(/−/g, '-')
  if (/^-(?:∞|inf(?:inity)?)$/i.test(value)) return -Infinity
  if (!value) return null
  const db = Number(value)
  return Number.isFinite(db) && db <= MAX_GAIN_DB ? db : null
}
