import type { CanvasNode, Plugin } from './protocol'
import { t } from './i18n'

export function nodeName(node: CanvasNode) {
  if ('uid' in node && node.uid?.startsWith('cuttlefish:default-')) return t("跟随系统默认")
  if (node.kind === 'bus') {
    const generated = /^混音总线 (\d+)$/.exec(node.name)
    return generated ? t("混音总线 {number}", { number: generated[1] }) : node.name === '混音总线' ? t("混音总线") : node.name
  }
  if (node.kind === 'effect' && ['builtin', 'analyzer', 'voice_changer'].includes(node.effect_kind)
    || node.kind === 'source' && node.source_kind === 'system'
    || 'pending' in node && node.pending && node.kind !== 'plugin') return t(node.name)
  return node.name
}
export function pluginName(plugin: Plugin) {
  return plugin.kind === 'builtin' || plugin.kind === 'analyzer' || plugin.kind === 'voice_changer' ? t(plugin.name) : plugin.name
}
