import { t } from './i18n'
import type { AsioChannels, CanvasNode, Profile, StreamStats, Wire } from './protocol'

export type Selected =
  | { kind: 'node'; id: string }
  | { kind: 'wire'; id: string }
  | { kind: 'multi'; nodes: string[]; wires: string[] }
  | { kind: 'profile' }
  | null

export function selectedNodeIds(selected: Selected): string[] {
  if (!selected) return []
  if (selected.kind === 'node') return [selected.id]
  if (selected.kind === 'multi') return selected.nodes
  return []
}

export function selectedWireIds(selected: Selected): string[] {
  if (!selected) return []
  if (selected.kind === 'wire') return [selected.id]
  if (selected.kind === 'multi') return selected.wires
  return []
}

export function normalizeSelection(nodes: string[], wires: string[]): Selected {
  const uniqueNodes = [...new Set(nodes)]
  const uniqueWires = [...new Set(wires)]
  if (uniqueNodes.length === 0 && uniqueWires.length === 0) return null
  if (uniqueNodes.length === 1 && uniqueWires.length === 0) return { kind: 'node', id: uniqueNodes[0] }
  if (uniqueNodes.length === 0 && uniqueWires.length === 1) return { kind: 'wire', id: uniqueWires[0] }
  return { kind: 'multi', nodes: uniqueNodes, wires: uniqueWires }
}
export const wireKey = (w: Wire) => JSON.stringify([w.from.node, w.from.channel, w.to.node, w.to.channel])
export function asioDirection(node: CanvasNode): 'input' | 'output' | null {
  if (!('uid' in node) || !node.uid?.startsWith('asio:')) return null
  if (node.kind === 'source' && node.source_kind === 'device' || node.kind === 'plugin' && node.runtime === 'device_input') return 'input'
  if (node.kind === 'monitor' && !node.recorder && !node.network || node.kind === 'plugin' && node.runtime === 'device_output') return 'output'
  return null
}
// Driver labels may survive a disconnect. Only a negotiated, running stream
// can expose new ports. Keep the saved width as a floor for existing wires.
export function liveAsioWidth(node: CanvasNode, stream?: StreamStats) {
  const direction = asioDirection(node)
  if (!direction || !('enabled' in node) || !node.enabled || stream?.node !== node.id ||
      stream.state !== 'running' || stream.direction !== (direction === 'input' ? 'source' : 'monitor')) return
  const width = stream.channels
  return width && width > 0 && width <= 32 && Number.isInteger(width) ? width : undefined
}
export function liveAsioNode(node: CanvasNode, stream?: StreamStats): CanvasNode {
  const width = liveAsioWidth(node, stream)
  if (!width || width <= node.channels) return node
  if (node.kind === 'plugin') return node.runtime === 'device_input'
    ? { ...node, channels: width, output_channels: width }
    : { ...node, channels: width, input_channels: width }
  return { ...node, channels: width }
}
export function channelName(node: CanvasNode, channel: number, metadata?: StreamStats | AsioChannels) {
  if (node.kind === 'effect' && node.sidechain && channel === node.channels) return t('侧链')
  const direction = asioDirection(node)
  if (direction && metadata) {
    const channels = 'input' in metadata ? metadata : metadata.asio_channels
    const name = channels?.[direction][channel]
    if (name?.trim()) return t('通道 {channel} · {name}', { channel: channel + 1, name })
  }
  if (node.kind === 'bus') {
    const name = node.channel_names[channel]
    if (name) {
      const generated = /^Channel (\d+)(?: \((L|R|Mono)\))?$/.exec(name)
      if (!generated) return name
      const label = generated[2] === 'L' ? '通道 {channel}（左）' : generated[2] === 'R' ? '通道 {channel}（右）' : generated[2] === 'Mono' ? '通道 {channel}（单声道）' : '通道 {channel}'
      return t(label, { channel: generated[1] })
    }
  }
  return t('通道 {channel}', { channel: channel + 1 })
}
// Extra buses share the engine's processing slots with effects.
export const processingSlotsFull = (profile: Profile) =>
  profile.nodes.filter(n => n.kind === 'effect' || n.kind === 'bus' && n.id !== 'bus').length >= 32
export const nodeCategories = { inputs: '输入', outputs: '输出', monitors: '监测', network: '网络', effects: '效果' } as const
export const isProcessor = (n: CanvasNode) => n.kind === 'effect' || n.kind === 'plugin' && (n.runtime === 'stages' || n.runtime === 'analyzer')
export const isAnalyzer = (n: CanvasNode) => n.kind === 'effect' && n.effect_kind === 'analyzer' || n.kind === 'plugin' && n.runtime === 'analyzer'
export const inputChannels = (n: CanvasNode) => n.kind === 'plugin' ? n.input_channels : n.kind === 'source' ? 0 : n.channels + (n.kind === 'effect' && n.sidechain ? 1 : 0)
export const outputChannels = (n: CanvasNode) => n.kind === 'plugin' ? n.output_channels : n.kind === 'monitor' ? 0 : n.channels
export function role(n: CanvasNode) {
  if (n.kind === 'bus') return t("混音总线")
  if (n.kind === 'plugin') return t("{value}扩展", { value: t(nodeCategories[n.category]) })
  if (n.kind === 'monitor') {
    if (n.recorder) return t("录音输出")
    if (n.network) return t("网络发送")
    return n.virtual_device_id === undefined ? t("音频输出") : t("虚拟设备输出")
  }
  if (n.kind === 'source') {
    if (n.virtual_device_id !== undefined) return t("虚拟设备输入")
    return { device: t("音频输入"), application: t("应用音频"), passthru: t("虚拟设备输入"), file: t("音频文件"), network: t("网络接收"), system: t("系统音频") }[n.source_kind]
  }
  return { analyzer: t("信号分析"), voice_changer: t("RVC 变声"), clap: t("CLAP 效果"), au: t("Audio Unit 效果"), vst3: t("VST3 效果"), extension: t("效果扩展"), builtin: t("内建效果") }[n.effect_kind]
}
export const ink = (n: CanvasNode) => {
  if (n.kind === 'plugin') return `var(--${{ inputs: 'input', outputs: 'monitor', monitors: 'green', network: 'bus', effects: 'effect' }[n.category]})`
  if (n.kind === 'effect' && n.effect_kind === 'analyzer') return 'var(--green)'
  if (n.kind === 'effect' && n.effect_kind === 'voice_changer') return 'var(--accent)'
  return `var(--${n.kind === 'source' ? 'input' : n.kind === 'bus' ? 'bus' : n.kind})`
}
export const NODE_WIDTH = 252
export const HEADER = 60
export const CHANNEL = 20
export const nodeHeight = (node: CanvasNode) => 210 + HEADER + CHANNEL * Math.max(node.channels, inputChannels(node), outputChannels(node)) + 8 + (isAnalyzer(node) ? 43 : 0)

/** Longest upstream path gives each stage room; repeated channels don't add columns. */
export function layout(profile: Profile, dimensions = new Map<string, { width: number; height: number }>()) {
  const links = new Map<string, Set<string>>()
  for (const { from, to } of profile.wires) {
    if (!links.has(to.node)) links.set(to.node, new Set())
    links.get(to.node)!.add(from.node)
  }
  const columns = new Map<string, number>()
  const nodes = new Map(profile.nodes.map(n => [n.id, n]))
  const buses = profile.nodes.filter(n => n.kind === 'bus')
  function column(n: CanvasNode): number {
    if (columns.has(n.id)) return columns.get(n.id)!
    const parents = links.get(n.id)
    const result = parents?.size ? 1 + Math.max(...[...parents].map(id => column(nodes.get(id)!))) : !inputChannels(n) ? 0 : !outputChannels(n) ? 1 + Math.max(1, ...buses.map(column)) : 1
    columns.set(n.id, result)
    return result
  }
  const heights = new Map<number, number>()
  const rows = new Map<string, number>()
  for (const n of profile.nodes) {
    const col = column(n), top = heights.get(col) ?? 0
    rows.set(n.id, top); heights.set(col, top + (dimensions.get(n.id)?.height ?? nodeHeight(n)) + 34)
  }
  return new Map(profile.nodes.map(n => {
    const col = column(n)
    return [n.id, n.position ?? { x: col * (NODE_WIDTH + 68), y: rows.get(n.id)! }]
  }))
}
