import { t } from './i18n'
import type { PhysicalDevice, VirtualDevice } from './protocol'
import type { ChoiceGroup } from './ChoiceSelect'
import { isWindows } from './platform'

export function deviceLabel(device: PhysicalDevice) {
  const title = deviceTitle(device)
  const format = deviceFormat(device)
  return format ? `${title} · ${format}` : title
}

export function deviceTitle(device: PhysicalDevice) {
  return device.id.startsWith('cuttlefish:default-') ? t("跟随系统默认") : device.name
}

export function deviceFormat({ sample_rate, channels }: Pick<PhysicalDevice, 'sample_rate' | 'channels'>) {
  return sample_rate > 0 ? t("{value} kHz · {channels} 通道", { value: sample_rate / 1000, channels }) : ''
}

/** The direction is relative to the canvas. Outside applications see the opposite side. */
export function deviceChoices(system: PhysicalDevice[], virtual: VirtualDevice[], input: boolean): ChoiceGroup<string>[] {
  return [
    { label: isWindows ? t("系统设备 · WASAPI") : t("系统设备"), options: system.map(d => ({ value: d.id, label: deviceLabel(d) })) },
    { label: input ? t("虚拟设备 · 接收应用播放") : t("虚拟设备 · 供应用录音"), options: virtual.flatMap(d => d.io_uid ? [{ value: d.io_uid, label: d.name + (d.enabled ? '' : t(" · 已关闭")) }] : []) },
  ].filter(group => group.options.length)
}
