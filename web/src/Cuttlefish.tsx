import { memo, type CSSProperties } from 'react'
import mark from '../../icons/cuttlefish.svg?raw'

export type EngineMode = 'connecting' | 'disconnected' | 'preview' | 'idle' | 'running'

// Inline the packaged icon's own artwork so the fin and arms can respond independently.
const artwork = { __html: mark }
export const Cuttlefish = memo(function Cuttlefish({ mode, peak }: { mode: EngineMode; peak?: number }) {
  // Ink darkens with the measured signal. No oscillator or animation loop.
  const pigment = peak === undefined ? 1 : .45 + .55 * Math.sqrt(Math.min(1, peak))
  return <span className="cuttlefish" data-mode={mode} style={{ '--pigment': pigment } as CSSProperties} aria-hidden="true" dangerouslySetInnerHTML={artwork} />
})
