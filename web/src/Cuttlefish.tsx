import { memo, type CSSProperties } from 'react'
import mark from '../../icons/cuttlefish.svg?raw'

export type EngineMode = 'connecting' | 'disconnected' | 'preview' | 'idle' | 'running'

// Inline the packaged icon's own artwork so the fin and arms can respond independently.
const artwork = { __html: mark }
export const Cuttlefish = memo(function Cuttlefish({ mode, peak }: { mode: EngineMode; peak?: number }) {
  // Higher peaks increase stripe contrast in either theme.
  const pigment = peak === undefined ? 1 : .45 + .55 * Math.sqrt(Math.min(1, peak))
  return <span className="cuttlefish" data-mode={mode} style={{ '--pigment': pigment } as CSSProperties} aria-hidden="true" dangerouslySetInnerHTML={artwork} />
})
