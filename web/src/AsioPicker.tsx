import { useEffect, useRef, useState } from 'react'
import { ChoiceSelect } from './ChoiceSelect'
import { deviceLabel } from './deviceChoices'
import { messageOf, request } from './engine'
import { t } from './i18n'
import { message } from './messages'
import type { AsioDriver, PhysicalDevice, StreamStats } from './protocol'

export function AsioPicker({ drivers, uid, stream, input, disabled, select }: {
  drivers: AsioDriver[]; uid?: string; stream?: StreamStats; input: boolean; disabled: boolean; select: (uid: string) => Promise<unknown>
}) {
  const [busy, setBusy] = useState<string | null>(null)
  const [error, setError] = useState('')
  const probe = useRef<AbortController | null>(null)
  useEffect(() => () => probe.current?.abort(), [])
  const selected = drivers.find(driver => driver.id === uid)
  const format: PhysicalDevice | null = selected && stream?.sample_rate && stream.channels ? {
    ...selected, sample_rate: stream.sample_rate, channels: stream.channels, is_default: false,
  } : null
  async function choose(driver: string) {
    if (probe.current) return
    const task = new AbortController()
    probe.current = task
    setBusy(driver)
    setError('')
    try {
      const end = performance.now() + 8000
      while (!task.signal.aborted && performance.now() < end) {
        const result = await request({ op: 'io.asio', uid: driver })
        if (task.signal.aborted) return
        if (!result.busy) {
          const device = input ? result.input : result.output
          if (device) await select(device.id)
          else setError(input ? '此 ASIO 驱动未提供输入通道。' : '此 ASIO 驱动未提供输出通道。')
          return
        }
        await new Promise(resolve => setTimeout(resolve, 200))
      }
      if (!task.signal.aborted) setError('等待 ASIO 驱动超时。请检查驱动控制面板后重试。')
    } catch (error) {
      if (!task.signal.aborted) setError(messageOf(error))
    } finally {
      probe.current = null
      if (!task.signal.aborted) setBusy(null)
    }
  }
  return <div className="asio-device">
    {drivers.length ? <label className="form-field">{t("ASIO 驱动")}
      <ChoiceSelect label={t("选择 ASIO 驱动")} value={busy ?? selected?.id ?? null} placeholder={t("选择…")}
        options={drivers.map(driver => ({ value: driver.id, label: format?.id === driver.id ? deviceLabel(format) : driver.name }))}
        onChange={driver => void choose(driver)} disabled={disabled || !!busy} />
    </label> : <p className="help-text">{t("没有找到已安装的 64 位 ASIO 驱动。")}</p>}
    {busy && <p className="help-text" role="status">{t("正在检测 ASIO 通道…")}</p>}
    {error && <p className="warning" role="alert">{message(error)}</p>}
    {selected && <p className="help-text">{t("缓冲区由 ASIO 驱动控制面板设置。修改后重新启动方案。")}</p>}
  </div>
}
