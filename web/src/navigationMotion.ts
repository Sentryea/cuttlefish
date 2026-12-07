import { useEffect, useLayoutEffect, useRef, useState } from 'react'

const duration = 280
const easing = 'cubic-bezier(.16,1,.3,1)'

// Measure the visible layout before changing it. Only the shell moves; the
// canvas and forms stay mounted, including when a transition is interrupted.
export function useNavigationMotion(desiredSide: boolean, reduced: boolean) {
  const root = useRef<HTMLDivElement>(null)
  const [side, setSide] = useState(desiredSide)
  const before = useRef<Map<string, DOMRect> | null>(null)
  const running = useRef<Animation[]>([])
  const elements = () => Array.from(root.current?.querySelectorAll<HTMLElement>('[data-layout-motion]') ?? []).filter(el => !el.closest('[inert]'))
  const cancel = () => { running.current.forEach(animation => animation.cancel()); running.current = []; if (root.current) delete root.current.dataset.layoutMoving }

  useLayoutEffect(() => {
    if (side !== desiredSide) {
      before.current = reduced ? null : new Map(elements().map(el => [el.dataset.layoutMotion!, el.getBoundingClientRect()]))
      cancel()
      setSide(desiredSide)
    } else if (reduced) cancel()
  }, [desiredSide, side, reduced])

  useLayoutEffect(() => {
    const previous = before.current
    before.current = null
    if (!previous || !root.current) return
    root.current.dataset.layoutMoving = 'true'
    // Read every target before applying transforms to their parents.
    const targets = elements().map(el => ({ el, rect: el.getBoundingClientRect(), old: previous.get(el.dataset.layoutMotion!) }))
    const animations: Animation[] = []
    for (const { el, rect, old } of targets) {
      if (!rect.width || !rect.height) continue
      if (old?.width && old.height) {
        const x = old.left - rect.left, y = old.top - rect.top
        if (Math.abs(x) > .5 || Math.abs(y) > .5) animations.push(el.animate([{ transform: `translate(${x}px,${y}px)` }, { transform: 'translate(0,0)' }], { duration, easing }))
      } else animations.push(el.animate([{ opacity: .25 }, { opacity: 1 }], { duration: 180, easing }))
    }
    running.current = animations
    void Promise.allSettled(animations.map(animation => animation.finished)).then(() => {
      if (running.current === animations) { running.current = []; if (root.current) delete root.current.dataset.layoutMoving }
    })
  }, [side])

  useEffect(() => () => cancel(), [])
  return { root, side }
}
