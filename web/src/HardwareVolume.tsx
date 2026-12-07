import { t } from './i18n'
import { useEffect, useState } from 'react'
import { messageOf, request } from './engine'
import { Notice, ValueControl } from './controls'

export function HardwareVolume({ id, node, disabled }: { id: number; node: string; disabled: boolean }) {
  const [v, setValue] = useState<{value: number | null; writable: boolean} | null>(null)
  const [error, setError] = useState('')
  useEffect(() => {
    let active = true, timer: ReturnType<typeof setTimeout>
    async function poll() {
      try { const res = await request({ op: 'device.volume', id, node }); if (active) setValue(res) } catch { if (active) setValue({ value: null, writable: false }) }
      if (active) timer = setTimeout(poll, 1200)
    }
    void poll(); return () => { active = false; clearTimeout(timer) }
  }, [id, node])
  if (v?.value == null) return <p className="help-text">{v ? t("设备未提供系统音量控制。") : t("正在读取系统音量…")}</p>
  return <><ValueControl label={t("系统设备音量")} min={0} max={100} value={Math.round(100 * v.value)} unit="%" disabled={disabled || !v.writable} commit={async value => {
    try { setValue(await request({ op: 'device.volume', id, node, volume: value / 100 })); setError('') } catch (e) { setError(messageOf(e)) }
  }} />{error && <Notice message={error} />}</>
}
