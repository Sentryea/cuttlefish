import { useContext, useEffect, useRef, useState, type KeyboardEvent } from 'react'
import { Popover } from '@base-ui/react/popover'
import { Tabs } from '@base-ui/react/tabs'
import { Check, ChevronDown, ChevronRight, RefreshCw } from 'lucide-react'
import { ChoiceHost } from './ChoiceSelect'
import { deviceFormat, deviceTitle } from './deviceChoices'
import { messageOf, request } from './engine'
import { t } from './i18n'
import { message } from './messages'
import type { AsioProbe, IODevices, LegacyIO, PhysicalDevice, StreamStats, VirtualDevice } from './protocol'

export function windowsBackend(uid?: string) {
  const prefix = uid?.split(':', 1)[0]
  return prefix === 'asio' ? 'ASIO' : prefix === 'ks' ? 'KS' : prefix === 'mme' ? 'MME' : null
}

const categories = ['WASAPI', 'KS', 'MME', 'ASIO', 'virtual'] as const
type Category = typeof categories[number]
type Option = { uid: string; name: string; detail?: string; disabled?: boolean }

function categoryOf(uid?: string): Category {
  if (uid?.startsWith('cuttlefish:virtual:')) return 'virtual'
  return windowsBackend(uid) ?? 'WASAPI'
}

function categoryName(category: Category) {
  return category === 'virtual' ? t("虚拟设备") : category
}

function deviceOption(device: PhysicalDevice): Option {
  return { uid: device.id, name: deviceTitle(device), detail: deviceFormat(device) }
}

function navigate(event: KeyboardEvent<HTMLDivElement>) {
  if (!(event.target instanceof HTMLElement)) return
  const panel = event.target.closest('[role=tabpanel]')
  const tab = event.target.closest('[role=tab]')
  const activePanel = event.currentTarget.querySelector<HTMLElement>('[role=tabpanel]:not([inert])')
  let next: HTMLElement | null | undefined
  if (tab && event.key === 'ArrowRight') {
    next = activePanel?.querySelector<HTMLElement>('.device-option[aria-current=true]:enabled')
      ?? activePanel?.querySelector<HTMLElement>('.device-option:enabled') ?? activePanel
  } else if (panel && event.key === 'ArrowLeft') {
    next = event.currentTarget.querySelector<HTMLElement>('[role=tab][aria-selected=true]')
  } else if (panel && ['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key)) {
    const choices = Array.from(panel.querySelectorAll<HTMLButtonElement>('.device-option:enabled'))
    const current = choices.indexOf(event.target as HTMLButtonElement)
    if (event.target !== panel && current < 0) return
    const last = choices.length - 1
    const index = event.key === 'Home' ? 0 : event.key === 'End' ? last
      : event.key === 'ArrowDown' ? Math.min(current + 1, last) : current <= 0 ? last : current - 1
    next = choices[index]
  }
  if (next) {
    event.preventDefault()
    event.stopPropagation()
    next.focus()
  }
}

export function WindowsDeviceSelect({ io, devices, input, uid, name, label, placeholder, disabled, stream, onChange, noDeviceLabel, minimumChannels = 1 }: {
  io: IODevices | null; devices: VirtualDevice[]; input: boolean; uid?: string; name?: string; label: string; placeholder?: string
  disabled?: boolean; stream?: StreamStats; onChange: (uid: string) => Promise<unknown> | void; noDeviceLabel?: string; minimumChannels?: number
}) {
  const host = useContext(ChoiceHost)
  const selectedCategory = categoryOf(uid)
  const [open, setOpen] = useState(false)
  const [category, setCategory] = useState<Category>(selectedCategory)
  const [scan, setScan] = useState(0)
  const [legacy, setLegacy] = useState<Extract<LegacyIO, { busy: false }> | null>(null)
  const [legacyError, setLegacyError] = useState('')
  const [checking, setChecking] = useState<string | null>(null)
  const [asioError, setAsioError] = useState('')
  const [asio, setAsio] = useState<Record<string, Extract<AsioProbe, { busy: false }>>>({})
  const probe = useRef<AbortController | null>(null)
  const popup = useRef<HTMLDivElement>(null)
  const legacySupported = io?.legacy_io === true

  useEffect(() => {
    if (!open || !scan || !legacySupported) return
    let active = true
    let timer: ReturnType<typeof setTimeout> | undefined
    const deadline = performance.now() + 8000
    setLegacy(null)
    setLegacyError('')
    async function poll(refresh: boolean) {
      try {
        const result = await request({ op: 'io.legacy', refresh })
        if (!active) return
        if (!result.busy) setLegacy(result)
        else if (performance.now() < deadline) timer = setTimeout(() => void poll(false), 200)
        else setLegacyError(t("等待 KS 和 MME 设备超时。请稍后重试。"))
      } catch (error) {
        if (active) setLegacyError(messageOf(error))
      }
    }
    void poll(scan > 1)
    return () => { active = false; clearTimeout(timer) }
  }, [open, scan, legacySupported])
  useEffect(() => () => probe.current?.abort(), [])

  function cancelProbe() {
    probe.current?.abort()
    probe.current = null
    setChecking(null)
  }

  function browse(next: Category) {
    if (category === 'ASIO' && next !== category) cancelProbe()
    setCategory(next)
    if (next === 'KS' || next === 'MME') setScan(current => current || 1)
  }

  function show(next: boolean) {
    if (next) {
      setScan(selectedCategory === 'KS' || selectedCategory === 'MME' ? 1 : 0)
      setCategory(selectedCategory)
      setAsioError('')
    } else cancelProbe()
    setOpen(next)
  }

  async function choose(option: Option) {
    if (probe.current) return
    if (category !== 'ASIO') {
      show(false)
      if (option.uid !== uid) await onChange(option.uid)
      return
    }
    const task = new AbortController()
    probe.current = task
    setChecking(option.uid)
    setAsioError('')
    try {
      const deadline = performance.now() + 8000
      while (!task.signal.aborted && performance.now() < deadline) {
        const result = await request({ op: 'io.asio', uid: option.uid })
        if (task.signal.aborted) return
        if (!result.busy) {
          setAsio(current => ({ ...current, [option.uid]: result }))
          const device = input ? result.input : result.output
          if (!device) setAsioError(input ? t("此 ASIO 驱动未提供输入通道。") : t("此 ASIO 驱动未提供输出通道。"))
          else if (device.channels < minimumChannels) setAsioError(t("此模板需要至少两个输入通道。"))
          else {
            show(false)
            await onChange(device.id)
          }
          return
        }
        await new Promise(resolve => setTimeout(resolve, 200))
      }
      if (!task.signal.aborted) setAsioError(t("等待 ASIO 驱动超时。请检查驱动控制面板后重试。"))
    } catch (error) {
      if (!task.signal.aborted) setAsioError(messageOf(error))
    } finally {
      if (probe.current === task) {
        probe.current = null
        setChecking(null)
      }
    }
  }

  const compatible = (options: PhysicalDevice[]) => options.filter(option => option.channels >= minimumChannels).map(deviceOption)
  const legacyOptions = (input ? legacy?.inputs : legacy?.outputs) ?? []
  const options: Record<Category, Option[]> = {
    WASAPI: [...(noDeviceLabel ? [{ uid: '', name: noDeviceLabel }] : []), ...compatible((input ? io?.inputs : io?.outputs) ?? [])],
    KS: compatible(legacyOptions.filter(device => windowsBackend(device.id) === 'KS')),
    MME: compatible(legacyOptions.filter(device => windowsBackend(device.id) === 'MME')),
    ASIO: (io?.asio_drivers ?? []).map(driver => {
      const tested = asio[driver.id]
      const channels = (driver.id === uid ? stream?.asio_channels : undefined) ?? tested?.channel_names
      const detail = channels ? t("输入 {input} · 输出 {output}", { input: channels.input.length, output: channels.output.length })
        : tested ? t("输入 {input} · 输出 {output}", { input: tested.input?.channels ?? 0, output: tested.output?.channels ?? 0 })
        : driver.id === uid && stream?.sample_rate && stream.channels ? deviceFormat({ sample_rate: stream.sample_rate, channels: stream.channels }) : undefined
      return { uid: driver.id, name: driver.name, detail }
    }),
    virtual: devices.flatMap(device => device.io_uid && device.channels >= minimumChannels ? [{ uid: device.io_uid, name: device.name,
      detail: device.enabled ? deviceFormat({ sample_rate: device.format.sample_rate, channels: device.channels }) : t("已关闭") }] : []),
  }
  const ready = selectedCategory === 'KS' || selectedCategory === 'MME' ? !!legacy
    : selectedCategory === 'ASIO' ? !!io?.asio_drivers : selectedCategory === 'virtual' || !!io
  if (uid && !options[selectedCategory].some(option => option.uid === uid)) {
    options[selectedCategory].unshift({ uid, name: name || (selectedCategory === 'ASIO' ? uid.slice(5) : uid),
      detail: ready ? t("离线") : undefined, disabled: true })
  }
  const selected = options[selectedCategory].find(option => option.uid === uid)
  const text = selected ? [selected.name, selected.disabled && ready ? t("离线") : selectedCategory !== 'WASAPI' ? categoryName(selectedCategory) : ''].filter(Boolean).join(' · ') : placeholder
  const isLegacy = category === 'KS' || category === 'MME'
  const driverError = asioError || (selectedCategory === 'ASIO' ? stream?.error : '')
  const empty = category === 'ASIO' ? io?.asio_drivers ? t("没有找到已安装的 64 位 ASIO 驱动。") : t("此构建未包含 ASIO 支持。")
    : isLegacy && !legacySupported ? t("此构建未包含 KS 或 MME 支持。") : t("无可用设备")

  return <Popover.Root open={open} onOpenChange={(next, details) => {
    if (details.reason === 'escape-key') details.event.preventDefault()
    show(next)
  }}>
    <Popover.Trigger type="button" className="choice-trigger nodrag nopan" aria-label={label} disabled={disabled} title={text}>
      <span className="choice-value" data-placeholder={!selected ? '' : undefined}>{text}</span><ChevronDown size={13} aria-hidden="true" />
    </Popover.Trigger>
    <Popover.Portal container={host}>
      <Popover.Positioner className="choice-positioner nodrag nopan nowheel" positionMethod="fixed" align="start" sideOffset={4} collisionPadding={8} onClick={event => event.stopPropagation()}>
        <Popover.Popup className="choice-popup device-popup" aria-label={label} ref={popup}
          initialFocus={() => popup.current?.querySelector<HTMLElement>('[role=tab][aria-selected=true]') ?? true} onKeyDown={navigate}>
          <Tabs.Root className="device-browser" orientation="vertical" value={category} onValueChange={value => browse(value as Category)}>
            <Tabs.List className="device-types" aria-label={t("设备类型")} activateOnFocus>
              {categories.map(type => <Tabs.Tab key={type} value={type} className="device-type" onPointerEnter={event => {
                if (event.pointerType !== 'mouse' || type === category) return
                if (popup.current?.contains(document.activeElement)) event.currentTarget.focus({ preventScroll: true })
                browse(type)
              }}><span>{categoryName(type)}</span><ChevronRight size={12} aria-hidden="true" /></Tabs.Tab>)}
            </Tabs.List>
            {categories.map(type => <Tabs.Panel key={type} value={type} className="device-panel">
              {type === category && <>
                {isLegacy && legacySupported && <div className="device-panel-header"><span>{type === 'KS' ? 'Kernel Streaming' : 'Multimedia'}</span>
                  <button type="button" className="icon-button" aria-label={t("刷新设备")} title={t("刷新设备")} disabled={!legacy && !legacyError}
                    onClick={() => setScan(current => current + 1)}><RefreshCw size={14} /></button></div>}
                {isLegacy && legacySupported && !legacy && <p className={legacyError ? 'warning' : 'help-text'} role="status">{legacyError ? message(legacyError) : t("正在检测 KS 和 MME 设备…")}</p>}
                {type === 'ASIO' && (checking ? <p className="help-text" role="status">{t("正在检测 ASIO 通道…")}</p>
                  : driverError && <p className="warning" role="status">{message(driverError)}</p>)}
                {options[type].map(option => <button key={option.uid} type="button" className="choice-item device-option" aria-current={option.uid === uid ? true : undefined}
                  disabled={disabled || option.disabled} aria-disabled={!!checking || undefined} onClick={() => void choose(option)}>
                  <span>{option.name}{option.detail && <small>{option.detail}</small>}</span>
                  {option.uid === uid && <Check className="choice-check" size={14} aria-hidden="true" />}
                </button>)}
                {!options[type].length && !(isLegacy && legacySupported && !legacy) && <p className="help-text" role="status">{empty}</p>}
                {type === 'virtual' && options.virtual.length > 0 && <p className="help-text">{input ? t("虚拟设备 · 接收应用播放") : t("虚拟设备 · 供应用录音")}</p>}
                {type === 'ASIO' && options.ASIO.length > 0 && <p className="help-text device-asio-help">{t("输入从 ASIO 驱动采集，输出向驱动播放。在驱动控制面板启用所需设备并设置缓冲区，修改后重新运行方案。")}</p>}
              </>}
            </Tabs.Panel>)}
          </Tabs.Root>
        </Popover.Popup>
      </Popover.Positioner>
    </Popover.Portal>
  </Popover.Root>
}
