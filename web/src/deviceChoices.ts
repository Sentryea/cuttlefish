import { t } from './i18n'
import type { PhysicalDevice, VirtualDevice } from './protocol'
import type { ChoiceGroup } from './ChoiceSelect'

/** The direction is relative to the canvas. Outside applications see the opposite side. */
export function deviceChoices(system: PhysicalDevice[], virtual: VirtualDevice[], input: boolean): ChoiceGroup<string>[] {
  return [
    { label: t("系统设备"), options: system.map(d => ({ value: d.id, label: d.name })) },
    { label: input ? t("虚拟设备 · 接收应用播放") : t("虚拟设备 · 供应用录音"), options: virtual.flatMap(d => d.io_uid ? [{ value: d.io_uid, label: d.name + (d.enabled ? '' : t(" · 已关闭")) }] : []) },
  ].filter(group => group.options.length)
}
