import { useContext, useRef, useState, type ReactNode } from 'react'
import { PreviewCard } from '@base-ui/react/preview-card'
import { ChoiceHost } from './ChoiceSelect'

/** Hover and keyboard focus share the same information, outside the canvas transform. */
export function HoverDetails({ label, trigger, children, className = '', popupClassName = '', align = 'end', onOpenChange }: {
  label: string; trigger: ReactNode; children: ReactNode; className?: string; popupClassName?: string; align?: 'start' | 'center' | 'end'
  onOpenChange?: (open: boolean) => void
}) {
  const host = useContext(ChoiceHost)
  const [open, setOpen] = useState(false)
  const panel = useRef<HTMLDivElement>(null)
  return <PreviewCard.Root open={open} onOpenChange={(next, details) => { setOpen(next); onOpenChange?.(next); if (details.reason === 'escape-key') details.event.stopPropagation() }}>
    <PreviewCard.Trigger render={<button type="button" />} className={`hover-trigger nodrag nopan ${className}`} aria-label={label} delay={180} closeDelay={180} onClick={e => e.stopPropagation()} onKeyDown={e => {
      if (e.key === 'ArrowDown') { e.preventDefault(); setOpen(true); requestAnimationFrame(() => panel.current?.focus()) }
    }}>{trigger}</PreviewCard.Trigger>
    <PreviewCard.Portal container={host}>
      <PreviewCard.Positioner className="hover-positioner nodrag nopan nowheel" positionMethod="fixed" align={align} sideOffset={7} collisionPadding={10} onClick={e => e.stopPropagation()}>
        <PreviewCard.Popup ref={panel} className={`hover-detail ${popupClassName}`} role="region" aria-label={label} tabIndex={0}>{children}</PreviewCard.Popup>
      </PreviewCard.Positioner>
    </PreviewCard.Portal>
  </PreviewCard.Root>
}
