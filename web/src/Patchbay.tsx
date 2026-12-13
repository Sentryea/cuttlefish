import { nodeName } from './displayNames'
import { t, useLanguage } from './i18n'
import { Analyzer, type Reading } from './Analyzer'
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { Background, BaseEdge, getBezierPath, Handle, Panel, Position, ReactFlow, useNodesInitialized, useReactFlow, useStore, useUpdateNodeInternals, type Connection, type Edge, type EdgeProps, type Node, type NodeProps, type Viewport } from '@xyflow/react'
import { AppWindow, AudioLines, ChevronDown, ChevronUp, Disc3, FileAudio, Headphones, MonitorSpeaker, Activity, Radio, Maximize, Mic, Minus, Plus, Redo2, RotateCcw, Settings2, SlidersHorizontal, Trash2, Undo2, Unplug, Volume2, VolumeX, Waypoints } from 'lucide-react'
import type { CanvasNode, IODevices, Level, Position as Point, Profile, Status, StreamStats, Telemetry } from './protocol'
import { NODE_WIDTH, asioDirection, liveAsioNode, liveAsioWidth, channelName, ink, inputChannels, isAnalyzer, isProcessor, layout, outputChannels, role, wireKey, type Selected } from './graph'
import type { Commit } from './engine'
import { hasWindowsDeviceChoice, NodeControls, NodeDeviceChoice, type NodeContext } from './NodeControls'
import { NodeLevels } from './NodeLevels'
import { NodeInfo } from './NodeInfo'
import { useContextActions, type ContextAction } from './AppContextMenu'
import '@xyflow/react/dist/style.css'

type TileData = { tile: CanvasNode; reading?: Reading; levels?: Level[]; used: Set<string>; failure?: string; context: NodeContext }
type PatchNode = Node<TileData, 'patch'>
const Tile = memo(function Tile({ data: { tile: savedTile, levels, used, failure, reading, context }, selected }: NodeProps<PatchNode>) {
  const [expanded, setExpanded] = useState(true)
  const element = useRef<HTMLDivElement>(null)
  const updateInternals = useUpdateNodeInternals()
  const stream = context.telemetry?.streams.find(item => item.node === savedTile.id)
  const tile = context.profile.enabled ? liveAsioNode(savedTile, stream) : savedTile
  const inputs = inputChannels(tile), outputs = outputChannels(tile)
  useLayoutEffect(() => { updateInternals(tile.id) }, [tile.id, inputs, outputs, updateInternals])
  const Icon = tileIcon(tile)
  const appIcon = (tile.kind === 'source' && tile.source_kind === 'application' || tile.kind === 'plugin' && tile.runtime === 'application_input') && context.io?.applications.find(a => a.id === tile.uid)?.icon
  const off = !isProcessor(tile) && 'muted' in tile && (tile.muted || ('enabled' in tile && !tile.enabled))
  const pendingLabel = tile.kind === 'plugin' && (tile.runtime === 'network_receive' || tile.runtime === 'network_send') ? t("待配置网络") : tile.kind === 'plugin' && tile.runtime === 'application_input' ? t("待选择应用") : t("待选择设备")
  useContextActions(target => {
    if (!element.current?.contains(target)) return null
    const actions: ContextAction[] = [{ label: expanded ? t('折叠参数') : t('展开参数'), icon: expanded ? <ChevronUp /> : <ChevronDown />, onSelect: () => setExpanded(!expanded) }]
    if ('muted' in tile) actions.push({ label: tile.muted ? t('取消静音') : t('静音'), icon: tile.muted ? <Volume2 /> : <VolumeX />, disabled: context.disabled, onSelect: () => context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { muted: !tile.muted } }, context.state.revision) })
    if ('volume' in tile) actions.push({ label: t('恢复 0 dB'), icon: <RotateCcw />, disabled: context.disabled || tile.volume === 1, onSelect: () => context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { volume: 1 } }, context.state.revision) })
    actions.push({ separator: true }, { label: t('移除节点'), icon: <Trash2 />, danger: true, disabled: context.disabled, onSelect: () => context.commit({ op: 'node.remove', id: context.profile.id, node: tile.id }, context.state.revision) })
    return actions
  })
  return <div ref={element} className={`router-node ${selected ? 'selected' : ''} ${off ? 'muted-node' : ''}`} style={{ '--node-color': ink(tile), width: NODE_WIDTH } as CSSProperties}>
    <div className="tile-heading"><div className="tile-caption">{appIcon ? <img width={15} height={15} src={appIcon} alt="" /> : <Icon size={14} />}<span>{role(tile)}</span><NodeInfo node={tile} context={context} used={used} failure={failure} /><button className="icon-button node-remove nodrag nopan" aria-label={t("移除{name}", { name: nodeName(tile) })} title={t("移除节点")} disabled={context.disabled} onClick={() => void context.commit({ op: 'node.remove', id: context.profile.id, node: tile.id })}><Trash2 size={13} /></button></div>
    <div className="tile-title">{hasWindowsDeviceChoice(tile) ? <NodeDeviceChoice {...context} node={tile} /> : <span title={nodeName(tile)}>{nodeName(tile)}</span>}<button className="icon-button node-fold nodrag nopan" aria-label={expanded ? t("折叠{name}参数", { name: nodeName(tile) }) : t("展开{name}参数", { name: nodeName(tile) })} title={expanded ? t("折叠参数") : t("展开参数")} aria-expanded={expanded} onClick={() => setExpanded(!expanded)}><ChevronDown size={14} /></button></div></div>
    <NodeLevels node={tile} levels={levels} rms={reading?.kind === 'level' ? reading.rms : undefined} stream={stream} running={context.profile.enabled && !('enabled' in tile && !tile.enabled) && !('pending' in tile && tile.pending)}
      idleLabel={!context.profile.enabled ? t("已停止") : 'pending' in tile && tile.pending ? pendingLabel : t("已停用")} missingLabel={failure ? t("读取失败") : t("等待读数")}
      ports={ch => <Ports tile={tile} channel={ch} used={used} stream={stream} />} />
    {isAnalyzer(tile) && reading && reading.kind !== 'level' && <div className="node-instrument"><Analyzer reading={reading} /></div>}
    <div className="node-parameters" data-expanded={expanded} inert={!expanded} aria-hidden={!expanded} onTransitionEnd={e => { if (e.target === e.currentTarget) updateInternals(tile.id) }}><div className="node-parameters-inner"><NodeControls {...context} node={tile} /></div></div>
  </div>
})
function tileIcon(tile: CanvasNode) {
  if (tile.kind === 'bus') return AudioLines
  if (tile.kind === 'effect') return tile.effect_kind === 'analyzer' ? Activity : SlidersHorizontal
  if (tile.kind === 'plugin') return { device_input: tile.virtual_device_id === undefined ? Mic : Waypoints, device_output: tile.virtual_device_id === undefined ? Headphones : Waypoints, application_input: AppWindow, system_input: MonitorSpeaker, network_receive: Radio, network_send: Radio, stages: SlidersHorizontal, analyzer: Activity }[tile.runtime]
  if (tile.virtual_device_id !== undefined) return Waypoints
  if (tile.kind === 'monitor') return tile.recorder ? Disc3 : tile.network ? Radio : Headphones
  return { network: Radio, file: FileAudio, system: MonitorSpeaker, application: AppWindow, passthru: Waypoints, device: Mic }[tile.source_kind]
}
function Ports({ tile, channel, used, stream }: { tile: CanvasNode; channel: number; used: Set<string>; stream?: StreamStats }) {
  const sidechain = tile.kind === 'effect' && tile.sidechain && channel === tile.channels
  const name = channelName(tile, channel, stream)
  const direction = asioDirection(tile)
  const live = liveAsioWidth(tile, stream)
  const availability = live !== undefined && channel >= live ? { isConnectable: false } : {}
  const input = `${nodeName(tile)} · ${name} · ${direction === 'output' ? t("ASIO 输出 · 向驱动播放") : sidechain ? t("侧链输入，控制增益") : t("输入")}`
  const output = direction === 'input' ? `${nodeName(tile)} · ${name} · ${t("ASIO 输入 · 从驱动采集")}` : t("{name} · {name2} · 输出", { name: nodeName(tile), name2: name })
  return <>{channel < inputChannels(tile) && <Handle {...availability} type="target" position={Position.Left} id={`i${channel}`} title={input} aria-label={input} className={used.has(`i${channel}`) ? 'port wired' : 'port'} style={{ top:'50%', left:-1 }} />}
    {channel < outputChannels(tile) && !sidechain && <Handle {...availability} type="source" position={Position.Right} id={`o${channel}`} title={output} aria-label={output} className={used.has(`o${channel}`) ? 'port wired' : 'port'} style={{ top:'50%', right:-1 }} />}</>
}
const nodeTypes = { patch: Tile }
const PatchWire = memo(function PatchWire({ selected, style, interactionWidth, ...points }: EdgeProps) {
  const [path] = getBezierPath(points)
  return <><BaseEdge path={path} style={style} interactionWidth={interactionWidth} />
    {selected && <path className="wire-trace" d={path} pathLength={1} aria-hidden="true" />}</>
})
const edgeTypes = { patch: PatchWire }
const fitOptions = { padding: { top: '72px', bottom: '52px', x: '28px' }, maxZoom: 1.16, minZoom: 0.1 } as const
export interface CanvasFocus { fit(): void; reveal(id: string): void; dropPosition(point: Point): Point | undefined }
interface Props {
  state: Status; io: IODevices | null; profile: Profile; telemetry: Telemetry | null; selected: Selected; select: (next: Selected) => void; disabled: boolean; commit: Commit;
  initialView?: Viewport; remember: (v: Viewport) => void; controls: React.RefObject<CanvasFocus | null>; reduced: boolean; revision: number
  onPreviewFit?: () => void; onPreviewError: (error: unknown) => void
}
export function Patchbay({ state, io, profile, telemetry, selected, select, disabled, commit, initialView, remember, controls, reduced, revision, onPreviewFit, onPreviewError }: Props) {
  const { locale } = useLanguage()
  const [drag, setDrag] = useState<{ id: string; x: number; y: number } | null>(null)
  const [dimensions, setDimensions] = useState(new Map<string, { width: number; height: number }>())
  const [zoom, setZoom] = useState(initialView?.zoom ?? 1)
  const gestureRevision = useRef<number | undefined>(undefined)
  const host = useRef<HTMLDivElement>(null)
  const positions = useMemo(() => layout(profile, dimensions), [profile, dimensions])
  const route = useMemo(() => {
    const ports = new Map(profile.nodes.map(n => [n.id, new Set<string>()]))
    const tiles = new Map(profile.nodes.map(n => [n.id, n]))
    const streams = new Map(telemetry?.streams.map(stream => [stream.node, stream]))
    const edges: Edge[] = profile.wires.map(w => {
      const source = tiles.get(w.from.node)!, target = tiles.get(w.to.node)!
      ports.get(w.from.node)!.add(`o${w.from.channel}`); ports.get(w.to.node)!.add(`i${w.to.channel}`)
      return { id: wireKey(w), type: 'patch', source: w.from.node, target: w.to.node, sourceHandle: `o${w.from.channel}`, targetHandle: `i${w.to.channel}`, interactionWidth: 18,
        ariaLabel: `${nodeName(source)} ${channelName(source, w.from.channel, streams.get(source.id))} → ${nodeName(target)} ${channelName(target, w.to.channel, streams.get(target.id))}`,
        selected: selected?.kind === 'wire' && selected.id === wireKey(w), style: { stroke: ink(source), strokeWidth: 2 } }
    })
    return { ports, edges }
  }, [profile, selected, locale, telemetry?.streams])
  const nodes: PatchNode[] = profile.nodes.map(tile => ({
    id: tile.id, type: 'patch', position: drag?.id === tile.id ? { x: drag.x, y: drag.y } : positions.get(tile.id)!, selected: selected?.kind === 'node' && selected.id === tile.id,
    width: NODE_WIDTH, dragHandle: '.tile-heading', measured: dimensions.get(tile.id), ariaLabel: `${role(tile)}：${nodeName(tile)}`, data: { tile, context: { profile, state, telemetry, io, commit, disabled, selectNode: id => select({ kind: 'node', id }) }, reading: telemetry?.analyzers?.find(s => s.node === tile.id)?.reading, used: route.ports.get(tile.id)!,
      levels: telemetry?.node_levels?.find(s => s.node === tile.id)?.levels,
      failure: telemetry?.effect_errors.find(e => e.node === tile.id)?.error || telemetry?.streams.find(s => s.node === tile.id)?.error },
  }))
  function connect(c: Connection) {
    if (disabled || !c.sourceHandle || !c.targetHandle) return
    const wire = { from: { node: c.source, channel: Number(c.sourceHandle.slice(1)) }, to: { node: c.target, channel: Number(c.targetHandle.slice(1)) } }
    void commit({ op: 'wire.connect', id: profile.id, ...wire }, gestureRevision.current).then(next => { if (next) select({ kind: 'wire', id: wireKey(wire) }) })
  }
  useContextActions((target, point) => {
    if (!host.current?.contains(target) || target.closest('.router-node')) return null
    const edge = target.closest('.react-flow__edge')?.getAttribute('data-id')
    const wire = edge && profile.wires.find(w => wireKey(w) === edge)
    if (wire) return [{ label: t('断开接线'), icon: <Unplug />, disabled, danger: true, onSelect: () => commit({ op: 'wire.disconnect', id: profile.id, ...wire }, revision) }]
    if (target.closest('.react-flow__panel')) return null
    const position = controls.current?.dropPosition(point)
    return [
      { label: t('音频输入'), icon: <Mic />, disabled: disabled || !position, onSelect: () => commit({ op: 'source.add', id: profile.id, source_kind: 'device', position }, revision) },
      { label: t('音频输出'), icon: <Headphones />, disabled: disabled || !position, onSelect: () => commit({ op: 'monitor.add', id: profile.id, position }, revision) },
      { separator: true },
      { label: t('撤销'), icon: <Undo2 />, disabled: disabled || !state.history?.can_undo, onSelect: () => commit({ op: 'history.undo', id: profile.id }, revision) },
      { label: t('重做'), icon: <Redo2 />, disabled: disabled || !state.history?.can_redo, onSelect: () => commit({ op: 'history.redo', id: profile.id }, revision) },
      { separator: true },
      { label: t('适合窗口'), icon: <Maximize />, onSelect: () => controls.current?.fit() },
      { label: t('自动布局'), icon: <Waypoints />, disabled, onSelect: () => commit({ op: 'canvas.reset', id: profile.id }, revision).then(next => { if (next) requestAnimationFrame(() => controls.current?.fit()) }) },
      { label: t('方案设置'), icon: <Settings2 />, onSelect: () => select({ kind: 'profile' }) },
    ]
  })
  return <ReactFlow<PatchNode> ref={host} nodes={nodes} edges={route.edges} nodeTypes={nodeTypes} edgeTypes={edgeTypes} fitView={!initialView && !onPreviewFit} defaultViewport={initialView}
    fitViewOptions={fitOptions} minZoom={0.1} maxZoom={2}
    onMoveEnd={(_, view) => { remember(view); setZoom(view.zoom) }} onNodeClick={(_, n) => select({ kind: 'node', id: n.id })}
    onEdgesChange={changes => { for (const c of changes) if (c.type === 'select' && c.selected) select({ kind: 'wire', id: c.id }) }}
    onNodesChange={changes => { for (const c of changes) {
      if (c.type === 'dimensions' && c.dimensions) { const size = c.dimensions; setDimensions(prev => { const old = prev.get(c.id); return old?.width === size.width && old.height === size.height ? prev : new Map(prev).set(c.id, size) }) }
      if (c.type === 'position' && c.position && !disabled) setDrag({ id: c.id, ...c.position })
      if (c.type === 'select' && c.selected) select({ kind: 'node', id: c.id })
    } }}
    onNodeDragStart={() => { gestureRevision.current = revision }}
    onNodeDragStop={(_, n) => { if (!disabled) void commit({ op: 'node.move', id: profile.id, node: n.id, position: n.position }, gestureRevision.current).finally(() => setDrag(null)) }}
    onConnectStart={() => { gestureRevision.current = revision }} onClickConnectStart={() => { gestureRevision.current = revision }}
    onConnect={connect} onEdgeClick={(_, e) => select({ kind: 'wire', id: e.id })} onPaneClick={() => select(null)}
    onKeyDown={e => {
      if (e.target instanceof Element && e.target.closest('input,textarea,button,summary,dialog,[role=listbox],[contenteditable=true]')) return
      if (e.target instanceof HTMLElement || e.target instanceof SVGElement) {
        if (e.key === 'Enter' || e.key === ' ') {
          const item = e.target.closest('.react-flow__node,.react-flow__edge'); const id = item?.getAttribute('data-id')
          if (item && id) { e.preventDefault(); select({ kind: item.classList.contains('react-flow__node') ? 'node' : 'wire', id }); return }
        }
      }
      if (e.key === 'Escape') { select(null); return }
      if (e.target instanceof HTMLInputElement || disabled || (e.key !== 'Backspace' && e.key !== 'Delete')) return
      if (selected?.kind === 'node') { e.preventDefault(); void commit({ op: 'node.remove', id: profile.id, node: selected.id }) }
      if (selected?.kind === 'wire') { const w = profile.wires.find(w => wireKey(w) === selected.id); if (w) { e.preventDefault(); void commit({ op: 'wire.disconnect', id: profile.id, ...w }) } }
    }}
    nodesDraggable={!disabled} nodesConnectable={!disabled} connectOnClick selectNodesOnDrag={false} multiSelectionKeyCode={null} nodesFocusable edgesFocusable deleteKeyCode={null}
    selectionKeyCode={null} disableKeyboardA11y zoomOnDoubleClick={false} proOptions={{ hideAttribution: true }}>
    <Background gap={18} size={1} color="var(--grid)" />
    {!profile.nodes.length && <div className="canvas-empty"><Waypoints size={26} /><strong>{t("空白画布")}</strong><p>{t("从右侧拖入第一个节点")}</p></div>}
    <CanvasView empty={!profile.nodes.length} zoom={zoom} controls={controls} reduced={reduced} host={host} onPreviewFit={onPreviewFit} onPreviewError={onPreviewError} />
  </ReactFlow>
}
function CanvasView({ empty, zoom, controls, reduced, host, onPreviewFit, onPreviewError }: Pick<Props, 'controls' | 'reduced' | 'onPreviewFit' | 'onPreviewError'> & { empty: boolean; zoom: number; host: React.RefObject<HTMLDivElement | null> }) {
  const flow = useReactFlow()
  const measured = useNodesInitialized()
  const motion = reduced ? 0 : 150
  const [revealId, reveal] = useState<string | null>(null)
  const revealHeight = useStore(s => revealId ? s.nodeLookup.get(revealId)?.measured.height : undefined)
  useLayoutEffect(() => {
    controls.current = {
      fit: () => { void flow.fitView({ ...fitOptions, duration: motion }) },
      reveal,
      dropPosition: point => {
        const target = document.elementFromPoint(point.x, point.y)
        if (target && host.current?.contains(target) && !target.closest('.react-flow__panel')) return flow.screenToFlowPosition(point)
      },
    }
    return () => { controls.current = null }
  }, [flow, motion, controls, host])
  useLayoutEffect(() => {
    if (!revealId || !revealHeight || !flow.viewportInitialized || !host.current) return
    const n = flow.getNode(revealId)
    if (!n) return
    const v = flow.getViewport(), canvas = host.current
    // Move just far enough to expose the new tile. Subsequent parameter edits preserve the viewport.
    const keep = (start: number, size: number, limit: number, inset: number) => Math.max(inset - start, Math.min(0, limit - 16 - start - size))
    const dx = keep(n.position.x * v.zoom + v.x, NODE_WIDTH * v.zoom, canvas.clientWidth, 16)
    const dy = keep(n.position.y * v.zoom + v.y, revealHeight * v.zoom, canvas.clientHeight, 62)
    if (dx || dy) void flow.setViewport({ ...v, x: v.x + dx, y: v.y + dy }, { duration: motion })
    reveal(null)
  }, [revealId, revealHeight, flow, host, motion])
  useEffect(() => {
    if ((!measured && !empty) || !flow.viewportInitialized || !onPreviewFit) return
    if (empty) { onPreviewFit(); return }
    let active = true
    void flow.fitView(fitOptions).then(ok => { if (active) { if (ok) onPreviewFit(); else onPreviewError(t("无法将方案适配到截图画布。")) } }, onPreviewError)
    return () => { active = false }
  }, [flow, measured, empty, onPreviewFit, onPreviewError])
  return <Panel position="bottom-left"><div className="view-controls"><button title={t("缩小")} aria-label={t("缩小")} onClick={() => void flow.zoomOut({ duration: motion })}><Minus size={14} /></button><output>{Math.round(zoom * 100)}%</output>
    <button aria-label={t("放大")} title={t("放大")} onClick={() => void flow.zoomIn({ duration: motion })}><Plus size={14} /></button><button title={t("适合窗口")} aria-label={t("适合窗口")} onClick={() => controls.current?.fit()}><Maximize size={14} /></button></div></Panel>
}
