import { createContext, useContext, useRef, type RefObject } from 'react'
import { Select } from '@base-ui/react/select'
import { Check, ChevronDown } from 'lucide-react'

type Value = string | number
export type Choice<V extends Value> = { value: V; label: string; disabled?: boolean }
export type ChoiceGroup<V extends Value> = { label: string; options: Choice<V>[] }
type Entry<V extends Value> = Choice<V> | ChoiceGroup<V>

// A modal dialog is in the browser's top layer. Its popups must be descendants of it.
// Elsewhere, the default body portal keeps popup text outside the canvas zoom transform.
export const ChoiceHost = createContext<RefObject<HTMLDialogElement | null> | undefined>(undefined)

export function ChoiceSelect<V extends Value>({ label, value, options, onChange, placeholder, disabled, autoFocus, className = '', fieldAnchor }: {
  label: string; value: V | null; options: Entry<V>[]; onChange: (value: V) => void
  placeholder?: string; disabled?: boolean; autoFocus?: boolean; className?: string
  fieldAnchor?: RefObject<HTMLDivElement | null>
}) {
  const host = useContext(ChoiceHost)
  const flatItems = options.flatMap(entry => 'options' in entry ? entry.options : [entry])
  const itemsRef = useRef<Choice<V>[]>(flatItems)
  if (
    itemsRef.current.length !== flatItems.length ||
    itemsRef.current.some((prev, index) => {
      const next = flatItems[index]
      return prev.value !== next.value || prev.label !== next.label || prev.disabled !== next.disabled
    })
  ) {
    itemsRef.current = flatItems
  }
  const items = itemsRef.current
  const item = (option: Choice<V>) => <Select.Item key={option.value} value={option.value} label={option.label} disabled={option.disabled} className="choice-item">
    <Select.ItemText>{option.label}</Select.ItemText><Select.ItemIndicator className="choice-check"><Check size={14} /></Select.ItemIndicator>
  </Select.Item>
  return <Select.Root<V> items={items} value={value} disabled={disabled || !items.length} modal={false}
    onValueChange={next => { if (next !== null) onChange(next) }}
    onOpenChange={(_, details) => { if (details.reason === 'escape-key') details.event.preventDefault() }}>
    <Select.Trigger className={`choice-trigger ${className}`} aria-label={label} autoFocus={autoFocus} title={fieldAnchor ? label : items.find(i => i.value === value)?.label ?? placeholder}>
      {!fieldAnchor && <Select.Value className="choice-value" placeholder={placeholder} />}<ChevronDown size={13} aria-hidden="true" />
    </Select.Trigger>
    <Select.Portal container={host}>
      <Select.Positioner className="choice-positioner nodrag nopan nowheel" positionMethod="fixed" anchor={fieldAnchor} alignItemWithTrigger={false} align="start" sideOffset={4} collisionPadding={8} onClick={e => e.stopPropagation()}>
        <Select.Popup className="choice-popup"><Select.List className="choice-list" aria-label={label}>
          {options.map(entry => 'options' in entry ? <Select.Group key={entry.label} className="choice-group">
            <Select.GroupLabel className="choice-group-label">{entry.label}</Select.GroupLabel>{entry.options.map(item)}
          </Select.Group> : item(entry))}
        </Select.List></Select.Popup>
      </Select.Positioner>
    </Select.Portal>
  </Select.Root>
}
