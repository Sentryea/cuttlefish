import type { CanvasNode, Profile, Wire } from './protocol'

export type Selected = { kind: 'node' | 'wire'; id: string } | { kind: 'profile' } | null
export const wireKey = (w: Wire) => JSON.stringify([w.from.node, w.from.channel, w.to.node, w.to.channel])
export const channelName = (node: CanvasNode, channel: number) => node.kind === 'bus' ? node.channel_names[channel]?.replace(/^Channel (\d+)$/, '通道 $1') : `通道 ${channel + 1}`
export const role = (n: CanvasNode) => n.kind === 'source' ? ({ device: '实体输入', application: '应用音频', passthru: '虚拟设备输入' })[n.source_kind] : n.kind === 'monitor' ? '实体监听' : n.kind === 'effect' ? (n.effect_kind === 'vst3' ? 'VST3 效果' : n.effect_kind === 'extension' ? '效果扩展' : '内建效果') : '输出总线'
export const ink = (n: CanvasNode) => `var(--${n.kind === 'source' ? 'input' : n.kind === 'bus' ? 'bus' : n.kind})`
export const NODE_WIDTH = 186
export const HEADER = 60
export const CHANNEL = 24
export const nodeHeight = (node: CanvasNode) => HEADER + CHANNEL * node.channels + 8

/** Longest upstream path gives each stage room; repeated channels don't add columns. */
export function layout(profile: Profile) {
  const links = new Map<string, Set<string>>()
  for (const { from, to } of profile.wires) {
    if (!links.has(to.node)) links.set(to.node, new Set())
    links.get(to.node)!.add(from.node)
  }
  const columns = new Map<string, number>()
  const nodes = new Map(profile.nodes.map(n => [n.id, n]))
  const bus = profile.nodes.find(n => n.kind === 'bus')!
  function column(n: CanvasNode): number {
    if (columns.has(n.id)) return columns.get(n.id)!
    const parents = links.get(n.id)
    const result = parents?.size ? 1 + Math.max(...[...parents].map(id => column(nodes.get(id)!))) : n.kind === 'source' ? 0 : n.kind === 'monitor' ? column(bus) + 1 : 1
    columns.set(n.id, result)
    return result
  }
  const heights = new Map<number, number>()
  const rows = new Map<string, number>()
  for (const n of profile.nodes) {
    const col = column(n), top = heights.get(col) ?? 0
    rows.set(n.id, top); heights.set(col, top + nodeHeight(n) + 34)
  }
  return new Map(profile.nodes.map(n => {
    const col = column(n)
    return [n.id, n.position ?? { x: col * (NODE_WIDTH + 68), y: rows.get(n.id)! - (heights.get(col)! - 34) / 2 }]
  }))
}
