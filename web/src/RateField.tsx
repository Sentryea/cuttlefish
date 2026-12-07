import { t } from './i18n'
import { useId, useRef } from 'react'
import { ChoiceSelect } from './ChoiceSelect'

export function RateField({ label, value, onChange, onCommit, rates, min, max, disabled, placeholder }: {
  label: string; value: string; onChange: (text: string) => void; onCommit?: (text: string) => void
  rates: number[]; min: number; max: number; disabled?: boolean; placeholder?: string
}) {
  const id = useId()
  const field = useRef<HTMLDivElement>(null)
  const input = useRef<HTMLInputElement>(null)
  return <div className="form-field"><label htmlFor={id}>{label}</label>
    <div ref={field} className="rate-field" onBlur={e => {
      const next = e.relatedTarget
      if (next instanceof Element && (e.currentTarget.contains(next) || next.closest('.choice-positioner'))) return
      if (input.current) onCommit?.(input.current.value)
    }}>
      <input id={id} ref={input} type="number" min={min} max={max} step={1} value={value} placeholder={placeholder} disabled={disabled}
        onChange={e => onChange(e.target.value)} onKeyDown={e => { if (onCommit && e.key === 'Enter') e.currentTarget.blur() }} />
      <ChoiceSelect label={t("{label} · 常用值", { label })} value={rates.includes(Number(value)) ? Number(value) : null} fieldAnchor={field} disabled={disabled}
        options={rates.map(rate => ({ value: rate, label: `${rate / 1000} kHz` }))} onChange={rate => { onChange(String(rate)); onCommit?.(String(rate)) }} />
    </div>
  </div>
}
