import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { Background, BaseEdge, getBezierPath, Handle, Panel, Position, ReactFlow, useNodesInitialized, useReactFlow, type Connection, type Edge, type EdgeProps, type Node, type NodeProps, type Viewport } from '@xyflow/react'
import { AppWindow, AudioLines, CircleAlert, Headphones, Maximize, Mic, Minus, Plus, SlidersHorizontal, VolumeX, Waypoints } from 'lucide-react'
import type { CanvasNode, Level, Profile, Telemetry } from './protocol'
import { CHANNEL, HEADER, NODE_WIDTH, channelName, ink, layout, nodeHeight, role, wireKey, type Selected } from './graph'
import type { Commit } from './engine'
import '@xyflow/react/dist/style.css'

type TileData = { tile: CanvasNode; levels?: Level[]; used: Set<string>; failure?: string }
type PatchNode = Node<TileData, 'patch'>
const Tile = memo(function Tile({ data: { tile, levels, used, failure }, selected }: NodeProps<PatchNode>) {
  const Icon = tile.kind === 'bus' ? AudioLines : tile.kind === 'effect' ? SlidersHorizontal : tile.kind === 'monitor' ? Headphones : tile.source_kind === 'application' ? AppWindow : tile.source_kind === 'passthru' ? Waypoints : Mic
  const off = tile.kind !== 'effect' && (tile.muted || ('enabled' in tile && !tile.enabled))
  const stateIcon = failure ? <CircleAlert size={13} className="warning" /> : off ? <VolumeX size={13} /> : null
  return <div className={`router-node ${selected ? 'selected' : ''} ${off ? 'muted-node' : ''}`} style={{ '--node-color': ink(tile), width: NODE_WIDTH } as CSSProperties}>
    <div className="tile-caption"><Icon size={14} /><span>{role(tile)}</span>{tile.kind === 'effect' && (tile.bypass || failure) ? <small>旁通</small> : stateIcon}</div>
    <div className="tile-title" title={tile.name}>{tile.name}</div>
    <div className="channel-bank">{Array.from({ length: tile.channels }, (_, ch) => <div className="node-channel" key={ch}>
      <span>{channelName(tile, ch)}</span>{levels?.[ch] && <span className="mini-meter"><i style={{ width: `${Math.min(1, Math.max(0, 1 + Math.log10(levels[ch].peak) / 3)) * 100}%`, background: levels[ch].clip > 0.1 ? 'var(--red)' : ink(tile) }} /></span>}
    </div>)}</div>
    {Array.from({ length: tile.channels }, (_, ch) => <Ports key={ch} tile={tile} channel={ch} used={used} />)}
  </div>
})
function Ports({ tile, channel, used }: { tile: CanvasNode; channel: number; used: Set<string> }) {
  const style = { top: HEADER + CHANNEL * (channel + 0.5) - 1 }
  return <>{tile.kind !== 'source' && <Handle type="target" position={Position.Left} id={`i${channel}`} title={`${tile.name} · 输入 ${channel + 1}`} className={used.has(`i${channel}`) ? 'port wired' : 'port'} style={style} />}
    {tile.kind !== 'monitor' && <Handle type="source" position={Position.Right} id={`o${channel}`} title={`${tile.name} · 输出 ${channel + 1}`} className={used.has(`o${channel}`) ? 'port wired' : 'port'} style={style} />}</>
}
const nodeTypes = { patch: Tile }
const PatchWire = memo(function PatchWire({ selected, style, interactionWidth, ...points }: EdgeProps) {
  const [path] = getBezierPath(points)
  return <><BaseEdge path={path} style={style} interactionWidth={interactionWidth} />
    {selected && <path className="wire-trace" d={path} pathLength={1} aria-hidden="true" />}</>
})
const edgeTypes = { patch: PatchWire }
const fitOptions = { padding: 0.12, maxZoom: 1.16, minZoom: 0.1 }
export interface CanvasFocus { fit(): void; reveal(id: string): void }
interface Props {
  profile: Profile; telemetry: Telemetry | null; selected: Selected; select: (next: Selected) => void; disabled: boolean; commit: Commit;
  initialView?: Viewport; remember: (v: Viewport) => void; controls: React.RefObject<CanvasFocus | null>; reduced: boolean; revision: number
  onPreviewFit?: () => void; onPreviewError: (error: unknown) => void
}
export function Patchbay({ profile, telemetry, selected, select, disabled, commit, initialView, remember, controls, reduced, revision, onPreviewFit, onPreviewError }: Props) {
  const [drag, setDrag] = useState<{ id: string; x: number; y: number } | null>(null)
  const [dimensions, setDimensions] = useState(new Map<string, { width: number; height: number }>())
  const [zoom, setZoom] = useState(initialView?.zoom ?? 1)
  const gestureRevision = useRef<number | undefined>(undefined)
  const host = useRef<HTMLDivElement>(null)
  const positions = useMemo(() => layout(profile), [profile])
  const route = useMemo(() => {
    const ports = new Map(profile.nodes.map(n => [n.id, new Set<string>()]))
    const tiles = new Map(profile.nodes.map(n => [n.id, n]))
    const edges: Edge[] = profile.wires.map(w => {
      const source = tiles.get(w.from.node)!, target = tiles.get(w.to.node)!
      ports.get(w.from.node)!.add(`o${w.from.channel}`); ports.get(w.to.node)!.add(`i${w.to.channel}`)
      return { id: wireKey(w), type: 'patch', source: w.from.node, target: w.to.node, sourceHandle: `o${w.from.channel}`, targetHandle: `i${w.to.channel}`, interactionWidth: 18,
        ariaLabel: `${source.name} ${channelName(source, w.from.channel)} → ${target.name} ${channelName(target, w.to.channel)}`,
        selected: selected?.kind === 'wire' && selected.id === wireKey(w), style: { stroke: ink(source), strokeWidth: 2 } }
    })
    return { ports, edges }
  }, [profile, selected])
  const nodes: PatchNode[] = profile.nodes.map(tile => ({
    id: tile.id, type: 'patch', position: drag?.id === tile.id ? { x: drag.x, y: drag.y } : positions.get(tile.id)!, selected: selected?.kind === 'node' && selected.id === tile.id,
    width: NODE_WIDTH, height: nodeHeight(tile), measured: dimensions.get(tile.id), ariaLabel: `${role(tile)}：${tile.name}`, data: { tile, used: route.ports.get(tile.id)!,
      levels: tile.kind === 'bus' ? telemetry?.bus : telemetry?.streams.find(s => s.node === tile.id)?.levels,
      failure: telemetry?.effect_errors.find(e => e.node === tile.id)?.error || telemetry?.streams.find(s => s.node === tile.id)?.error },
  }))
  function connect(c: Connection) {
    if (disabled || !c.sourceHandle || !c.targetHandle) return
    const wire = { from: { node: c.source, channel: Number(c.sourceHandle.slice(1)) }, to: { node: c.target, channel: Number(c.targetHandle.slice(1)) } }
    void commit({ op: 'wire.connect', id: profile.id, ...wire }, gestureRevision.current).then(next => { if (next) select({ kind: 'wire', id: wireKey(wire) }) })
  }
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
      if (e.target instanceof HTMLElement || e.target instanceof SVGElement) {
        if (e.key === 'Enter' || e.key === ' ') {
          const item = e.target.closest('.react-flow__node,.react-flow__edge'); const id = item?.getAttribute('data-id')
          if (item && id) { e.preventDefault(); select({ kind: item.classList.contains('react-flow__node') ? 'node' : 'wire', id }); return }
        }
      }
      if (e.key === 'Escape') { select(null); return }
      if (e.target instanceof HTMLInputElement || disabled || (e.key !== 'Backspace' && e.key !== 'Delete')) return
      if (selected?.kind === 'node' && profile.nodes.find(n => n.id === selected.id)?.kind !== 'bus') { e.preventDefault(); void commit({ op: 'node.remove', id: profile.id, node: selected.id }) }
      if (selected?.kind === 'wire') { const w = profile.wires.find(w => wireKey(w) === selected.id); if (w) { e.preventDefault(); void commit({ op: 'wire.disconnect', id: profile.id, ...w }) } }
    }}
    nodesDraggable={!disabled} nodesConnectable={!disabled} connectOnClick selectNodesOnDrag={false} multiSelectionKeyCode={null} nodesFocusable edgesFocusable deleteKeyCode={null}
    selectionKeyCode={null} disableKeyboardA11y zoomOnDoubleClick={false} proOptions={{ hideAttribution: true }}>
    <Background gap={18} size={1} color="var(--grid)" />
    <CanvasView zoom={zoom} controls={controls} reduced={reduced} selected={selected} host={host} onPreviewFit={onPreviewFit} onPreviewError={onPreviewError} />
  </ReactFlow>
}
function CanvasView({ zoom, controls, reduced, selected, host, onPreviewFit, onPreviewError }: Pick<Props, 'controls' | 'reduced' | 'selected' | 'onPreviewFit' | 'onPreviewError'> & { zoom: number; host: React.RefObject<HTMLDivElement | null> }) {
  const flow = useReactFlow()
  const measured = useNodesInitialized()
  const motion = reduced ? 0 : 150
  useLayoutEffect(() => {
    controls.current = {
      fit: () => { void flow.fitView({ ...fitOptions, duration: motion }) },
      reveal: id => { const n = flow.getNode(id); if (n) void flow.fitView({ nodes: [n], maxZoom: Math.max(1, flow.getZoom()), padding: 0.25, duration: motion }) },
    }
    return () => { controls.current = null }
  }, [flow, motion, controls])
  const nodeId = selected?.kind === 'node' ? selected.id : null
  useLayoutEffect(() => {
    if (!nodeId || !measured || !host.current) return
    // Opening the inspector narrows the graph. Pan only as far as the selected tile needs.
    const n = flow.getNodesBounds([nodeId]), v = flow.getViewport()
    const adjust = (start: number, size: number, limit: number) => size > limit - 32 || start < 16 ? 16 - start : Math.min(0, limit - 16 - start - size)
    const dx = adjust(n.x * v.zoom + v.x, n.width * v.zoom, host.current.clientWidth)
    const dy = adjust(n.y * v.zoom + v.y, n.height * v.zoom, host.current.clientHeight)
    if (dx || dy) void flow.setViewport({ ...v, x: v.x + dx, y: v.y + dy })
  }, [flow, measured, host, nodeId])
  useEffect(() => {
    if (!measured || !flow.viewportInitialized || !onPreviewFit) return
    let active = true
    void flow.fitView(fitOptions).then(ok => { if (active) { if (ok) onPreviewFit(); else onPreviewError('无法将方案适配到截图画布。') } }, onPreviewError)
    return () => { active = false }
  }, [flow, measured, onPreviewFit, onPreviewError])
  return <Panel position="bottom-left"><div className="view-controls"><button title="缩小" aria-label="缩小" onClick={() => void flow.zoomOut({ duration: motion })}><Minus size={14} /></button><output>{Math.round(zoom * 100)}%</output>
    <button aria-label="放大" title="放大" onClick={() => void flow.zoomIn({ duration: motion })}><Plus size={14} /></button><button title="适合窗口" aria-label="适合窗口" onClick={() => controls.current?.fit()}><Maximize size={14} /></button></div></Panel>
}
