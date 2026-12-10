import type { CanvasNode, Plugin } from './protocol'
import { t } from './i18n'

export function nodeName(node: CanvasNode) {
  if ('uid' in node && node.uid?.startsWith('cuttlefish:default-')) return t("跟随系统默认")
  if (node.kind === 'bus' || node.kind === 'effect' && ['builtin', 'analyzer'].includes(node.effect_kind)
    || node.kind === 'source' && node.source_kind === 'system'
    || 'pending' in node && node.pending && node.kind !== 'plugin') return t(node.name)
  return node.name
}
export function pluginName(plugin: Plugin) {
  return plugin.kind === 'builtin' || plugin.kind === 'analyzer' ? t(plugin.name) : plugin.name
}
