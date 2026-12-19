import { nodeName } from './displayNames'
import { t, useLanguage } from './i18n'
import { Analyzer, type Reading } from './Analyzer'
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { Background, BaseEdge, getBezierPath, Handle, Panel, Position, ReactFlow, SelectionMode, useNodesInitialized, useReactFlow, useStore, useUpdateNodeInternals, type Connection, type Edge, type EdgeProps, type Node, type NodeProps, type Viewport } from '@xyflow/react'
import { Activity, AppWindow, AudioLines, BoxSelect, ChevronDown, ChevronUp, Compass, Disc3, FileAudio, Hand, Headphones, Maximize, Mic, Minus, MonitorSpeaker, Music2, Plus, Power, Radio, Redo2, RotateCcw, Settings2, SlidersHorizontal, Sparkles, Trash2, Undo2, Unplug, Volume2, VolumeX, Waypoints, X } from 'lucide-react'
import type { BuiltinModules, CanvasNode, IODevices, Level, Position as Point, Profile, Status, StreamStats, Telemetry } from './protocol'
import { NODE_WIDTH, asioDirection, liveAsioNode, liveAsioWidth, channelName, ink, inputChannels, isAnalyzer, isProcessor, layout, normalizeSelection, outputChannels, role, selectedNodeIds, selectedWireIds, wireKey, type Selected } from './graph'
import type { Commit } from './engine'
import { hasWindowsDeviceChoice, NodeControls, NodeDeviceChoice, type NodeContext } from './NodeControls'
import { NodeLevels } from './NodeLevels'
import { NodeInfo } from './NodeInfo'
import { useContextActions, type ContextAction } from './AppContextMenu'
import '@xyflow/react/dist/style.css'

type FoldCommand = { serial: number; expanded: boolean; ids: Set<string> }
type TileData = {
  tile: CanvasNode; reading?: Reading; levels?: Level[]; used: Set<string>; failure?: string; context: NodeContext
  foldCommand?: FoldCommand | null; moduleDisabled?: boolean; routeHighlight?: 'active' | 'dim' | null
}
type PatchNode = Node<TileData, 'patch'>
type PatchEdgeData = { active?: boolean; routeHighlight?: 'active' | 'dim' | null; signal?: boolean }
type PatchEdge = Edge<PatchEdgeData, 'patch'>

function canToggleEnabled(tile: CanvasNode): tile is Extract<CanvasNode, { enabled: boolean }> {
  return tile.kind === 'source' || (tile.kind === 'monitor' && !tile.recorder) || (tile.kind === 'plugin' && !isProcessor(tile))
}

function clearWindowSelection() {
  const sel = window.getSelection()
  if (sel && !sel.isCollapsed) sel.removeAllRanges()
}

function segmentsIntersectRect(pathEl: SVGPathElement, rect: DOMRect): boolean {
  const bbox = pathEl.getBoundingClientRect()
  if (bbox.right < rect.left || bbox.left > rect.right || bbox.bottom < rect.top || bbox.top > rect.bottom) {
    return false
  }
  const length = pathEl.getTotalLength()
  if (!Number.isFinite(length) || length <= 0) return false
  const ctm = pathEl.getScreenCTM()
  if (!ctm) return true
  const steps = Math.max(12, Math.min(48, Math.ceil(length / 18)))
  const hit = (x: number, y: number) => x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom
  let prevX = 0, prevY = 0
  for (let i = 0; i <= steps; i++) {
    const pt = pathEl.getPointAtLength((length * i) / steps)
    const sx = pt.x * ctm.a + pt.y * ctm.c + ctm.e
    const sy = pt.x * ctm.b + pt.y * ctm.d + ctm.f
    if (hit(sx, sy)) return true
    if (i > 0) {
      const minX = Math.min(prevX, sx), maxX = Math.max(prevX, sx)
      const minY = Math.min(prevY, sy), maxY = Math.max(prevY, sy)
      if (!(maxX < rect.left || minX > rect.right || maxY < rect.top || minY > rect.bottom)) {
        const midX = (prevX + sx) * 0.5, midY = (prevY + sy) * 0.5
        if (hit(midX, midY)) return true
        // Exact Liang-Barsky clip for segment vs rect so fast diagonal crossings are never missed.
        const dx = sx - prevX, dy = sy - prevY
        let t0 = 0, t1 = 1
        const clip = (p: number, q: number) => {
          if (p === 0) return q >= 0
          const r = q / p
          if (p < 0) { if (r > t1) return false; if (r > t0) t0 = r }
          else { if (r < t0) return false; if (r < t1) t1 = r }
          return true
        }
        if (clip(-dx, prevX - rect.left) && clip(dx, rect.right - prevX) && clip(-dy, prevY - rect.top) && clip(dy, rect.bottom - prevY)) {
          return true
        }
      }
    }
    prevX = sx; prevY = sy
  }
  return false
}

function nodeModuleDisabled(tile: CanvasNode, modules?: BuiltinModules): boolean {
  if (!modules) return false
  if (tile.kind === 'source') {
    if (tile.source_kind === 'system' || tile.source_kind === 'application') return !modules.capture
    if (tile.source_kind === 'file') return !modules.media
    if (tile.source_kind === 'network') return !modules.network
    if (tile.virtual_device_id !== undefined) return !modules.virtual_devices
  }
  if (tile.kind === 'monitor') {
    if (tile.recorder) return !modules.media
    if (tile.network) return !modules.network
    if (tile.virtual_device_id !== undefined) return !modules.virtual_devices
  }
  if (tile.kind === 'effect') {
    if (tile.effect_kind === 'builtin') return !modules.builtin_effects
    if (tile.effect_kind === 'analyzer') return !modules.analyzers
    if (tile.effect_kind === 'voice_changer') return !modules.voice_changer
    if (tile.effect_kind === 'extension') return !modules.local_extensions || !modules.builtin_effects
    if (tile.effect_kind === 'vst3') return !modules.vst3_host
    if (tile.effect_kind === 'clap') return !modules.clap_host
    if (tile.effect_kind === 'au') return !modules.au_host
  }
  if (tile.kind === 'plugin') {
    if (!modules.local_extensions) return true
    if (tile.runtime === 'application_input' || tile.runtime === 'system_input') return !modules.capture
    if (tile.runtime === 'network_receive' || tile.runtime === 'network_send') return !modules.network
    if (tile.runtime === 'stages') return !modules.builtin_effects
    if (tile.runtime === 'analyzer') return !modules.analyzers
    if (tile.virtual_device_id !== undefined) return !modules.virtual_devices
  }
  return false
}

const Tile = memo(function Tile({ data: { tile: savedTile, levels, used, failure, reading, context, foldCommand, moduleDisabled, routeHighlight }, selected }: NodeProps<PatchNode>) {
  const [expanded, setExpanded] = useState(true)
  const element = useRef<HTMLDivElement>(null)
  const updateInternals = useUpdateNodeInternals()
  const stream = context.telemetry?.streams.find(item => item.node === savedTile.id)
  const tile = context.profile.enabled ? liveAsioNode(savedTile, stream) : savedTile
  const inputs = inputChannels(tile), outputs = outputChannels(tile)
  useLayoutEffect(() => { updateInternals(tile.id) }, [tile.id, inputs, outputs, updateInternals])
  useEffect(() => {
    if (foldCommand && foldCommand.ids.has(tile.id)) setExpanded(foldCommand.expanded)
  }, [foldCommand, tile.id])
  const Icon = tileIcon(tile)
  const appIcon = (tile.kind === 'source' && tile.source_kind === 'application' || tile.kind === 'plugin' && tile.runtime === 'application_input') && context.io?.applications.find(a => a.id === tile.uid)?.icon
  const processor = isProcessor(tile)
  const bypassed = processor && 'bypass' in tile && tile.bypass
  const poweredOff = !processor && canToggleEnabled(tile) && !tile.enabled
  const muted = !processor && 'muted' in tile && tile.muted
  const off = moduleDisabled || poweredOff || muted || bypassed
  const hasSignal = context.profile.enabled && !off && (levels?.some(l => l.peak > 0.002) ?? false)
  const pendingLabel = moduleDisabled ? t("模块已停用") : tile.kind === 'plugin' && (tile.runtime === 'network_receive' || tile.runtime === 'network_send') ? t("待配置网络") : tile.kind === 'plugin' && tile.runtime === 'application_input' ? t("待选择应用") : t("待选择设备")
  useContextActions(target => {
    if (!element.current?.contains(target)) return null
    const actions: ContextAction[] = [{ label: expanded ? t('折叠参数') : t('展开参数'), icon: expanded ? <ChevronUp /> : <ChevronDown />, onSelect: () => setExpanded(!expanded) }]
    if (canToggleEnabled(tile)) actions.push({ label: tile.enabled ? t('停用节点（关闭音频流）') : t('启用节点'), icon: <Power />, disabled: context.disabled, onSelect: () => context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { enabled: !tile.enabled } }, context.state.revision) })
    if ('muted' in tile) actions.push({ label: tile.muted ? t('取消静音') : t('静音'), icon: tile.muted ? <Volume2 /> : <VolumeX />, disabled: context.disabled, onSelect: () => context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { muted: !tile.muted } }, context.state.revision) })
    if ('volume' in tile) actions.push({ label: t('恢复 0 dB'), icon: <RotateCcw />, disabled: context.disabled || tile.volume === 1, onSelect: () => context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { volume: 1 } }, context.state.revision) })
    if (isProcessor(tile) && 'bypass' in tile) actions.push({ label: tile.bypass ? t('取消旁通') : t('旁通'), icon: <Power />, disabled: context.disabled, onSelect: () => context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { bypass: !tile.bypass } }, context.state.revision) })
    actions.push({ separator: true }, { label: t('移除节点'), icon: <Trash2 />, danger: true, disabled: context.disabled, onSelect: () => context.commit({ op: 'node.remove', id: context.profile.id, node: tile.id }, context.state.revision) })
    return actions
  })
  const powerActive = processor ? !bypassed : canToggleEnabled(tile) ? tile.enabled : !muted
  const powerTitle = processor
    ? (bypassed ? t("已旁通（点击启用效果）") : t("效果已开启（点击旁通直通干声）"))
    : canToggleEnabled(tile)
      ? (tile.enabled ? t("流已启用（点击停用并关闭设备流）") : t("流已停用（点击重新启用）"))
      : (muted ? t("已静音（点击恢复声音）") : t("声音已开启（点击静音，保持流运行）"))
  const togglePower = () => {
    if (context.disabled) return
    if (processor && 'bypass' in tile) {
      void context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { bypass: !tile.bypass } })
    } else if (canToggleEnabled(tile)) {
      void context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { enabled: !tile.enabled } })
    } else if ('muted' in tile) {
      void context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { muted: !tile.muted } })
    }
  }
  const stateClasses = [
    'router-node',
    selected ? 'selected' : '',
    off ? 'muted-node' : '',
    poweredOff ? 'powered-off' : '',
    bypassed ? 'bypassed-node' : '',
    muted && !poweredOff ? 'soft-muted' : '',
    hasSignal ? 'signal-live' : '',
    routeHighlight === 'active' ? 'route-highlighted' : routeHighlight === 'dim' ? 'route-dimmed' : '',
  ].filter(Boolean).join(' ')
  return <div ref={element} className={stateClasses} data-kind={tile.kind} style={{ '--node-color': ink(tile), width: NODE_WIDTH } as CSSProperties}
    onDragStart={e => { if (!(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement)) e.preventDefault() }}>
    <div className="tile-heading"><div className="tile-caption">
      <span className="tile-icon-badge" aria-hidden="true">{appIcon ? <img width={14} height={14} src={appIcon} alt="" /> : <Icon size={13} />}</span>
      <span className="tile-role" title={role(tile)}>{role(tile)}</span>
      {moduleDisabled && <small className="warning">{t("已停用")}</small>}
      {!moduleDisabled && poweredOff && <small className="tile-pill off">{t("已关闭")}</small>}
      {!moduleDisabled && bypassed && <small className="tile-pill bypass">{t("旁通")}</small>}
      {!moduleDisabled && !poweredOff && muted && <small className="tile-pill muted">{t("静音")}</small>}
      <NodeInfo node={tile} context={context} used={used} failure={failure} />
      <div className="tile-quick-actions nodrag nopan">
        {canToggleEnabled(tile) && 'muted' in tile && <button type="button" className={`icon-button tile-mute-toggle ${tile.muted ? 'active' : ''}`}
          aria-label={tile.muted ? t("取消静音{name}", { name: nodeName(tile) }) : t("静音{name}", { name: nodeName(tile) })}
          aria-pressed={tile.muted}
          title={tile.muted ? t("已静音：音量归零但保持音频流运行（点击取消静音）") : t("静音：音量归零但保持音频流运行")}
          disabled={context.disabled}
          onClick={e => { e.stopPropagation(); void context.commit({ op: 'node.update', id: context.profile.id, node: tile.id, patch: { muted: !tile.muted } }) }}>
          {tile.muted ? <VolumeX size={13} /> : <Volume2 size={13} />}
        </button>}
        <button type="button" className={`icon-button tile-power-toggle ${powerActive ? 'on' : 'off'}`}
          aria-label={t("切换{name}开关", { name: nodeName(tile) })}
          aria-pressed={powerActive}
          title={powerTitle}
          disabled={context.disabled || moduleDisabled}
          onClick={e => { e.stopPropagation(); togglePower() }}>
          <Power size={13} />
        </button>
        <button className="icon-button node-remove" aria-label={t("移除{name}", { name: nodeName(tile) })} title={t("移除节点")} disabled={context.disabled} onClick={() => void context.commit({ op: 'node.remove', id: context.profile.id, node: tile.id })}><Trash2 size={13} /></button>
      </div>
    </div>
    <div className="tile-title">{hasWindowsDeviceChoice(tile) ? <NodeDeviceChoice {...context} node={tile} /> : <span title={nodeName(tile)}>{nodeName(tile)}</span>}<button className="icon-button node-fold nodrag nopan" aria-label={expanded ? t("折叠{name}参数", { name: nodeName(tile) }) : t("展开{name}参数", { name: nodeName(tile) })} title={expanded ? t("折叠参数") : t("展开参数")} aria-expanded={expanded} onClick={() => setExpanded(!expanded)}><ChevronDown size={14} /></button></div></div>
    <NodeLevels node={tile} levels={levels} rms={reading?.kind === 'level' ? reading.rms : undefined} stream={stream} running={!moduleDisabled && context.profile.enabled && !('enabled' in tile && !tile.enabled) && !('pending' in tile && tile.pending)}
      idleLabel={moduleDisabled ? t("模块已停用") : !context.profile.enabled ? t("已停止") : 'pending' in tile && tile.pending ? pendingLabel : t("已停用")} missingLabel={failure ? t("读取失败") : t("等待读数")}
      ports={ch => <Ports tile={tile} channel={ch} used={used} stream={stream} />} />
    {isAnalyzer(tile) && reading && reading.kind !== 'level' && <div className="node-instrument"><Analyzer reading={reading} /></div>}
    {isAnalyzer(tile) && !reading && tile.kind === 'effect' && tile.plugin_id !== 'analyzer:level' && <div className="node-instrument"><Analyzer /></div>}
    <div className="node-parameters" data-expanded={expanded} inert={!expanded} aria-hidden={!expanded} onTransitionEnd={e => { if (e.target === e.currentTarget) updateInternals(tile.id) }}><div className="node-parameters-inner"><NodeControls {...context} node={tile} /></div></div>
  </div>
})
function tileIcon(tile: CanvasNode) {
  if (tile.kind === 'bus') return AudioLines
  if (tile.kind === 'effect') {
    if (tile.effect_kind === 'analyzer') return tile.plugin_id === 'analyzer:tuner' ? Music2 : tile.plugin_id === 'analyzer:phase' ? Compass : Activity
    return tile.effect_kind === 'voice_changer' ? Sparkles : SlidersHorizontal
  }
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
  const guardHandle = {
    onMouseDownCapture: () => clearWindowSelection(),
    onPointerDownCapture: () => clearWindowSelection(),
    onDragStart: (e: React.DragEvent) => e.preventDefault(),
  }
  return <>{channel < inputChannels(tile) && <Handle {...availability} {...guardHandle} type="target" position={Position.Left} id={`i${channel}`} title={input} aria-label={input} className={used.has(`i${channel}`) ? 'port wired' : 'port'} style={{ top:'50%', left:-1 }} />}
    {channel < outputChannels(tile) && !sidechain && <Handle {...availability} {...guardHandle} type="source" position={Position.Right} id={`o${channel}`} title={output} aria-label={output} className={used.has(`o${channel}`) ? 'port wired' : 'port'} style={{ top:'50%', right:-1 }} />}</>
}
const nodeTypes = { patch: Tile }
const PatchWire = memo(function PatchWire({ selected, style, interactionWidth, data, ...points }: EdgeProps<PatchEdge>) {
  const [path] = getBezierPath(points)
  const routeActive = data?.routeHighlight === 'active'
  const routeDim = data?.routeHighlight === 'dim'
  const activeFlow = Boolean(data?.active && !routeDim)
  return <g className={`patch-wire ${routeActive ? 'route-highlighted' : ''} ${routeDim ? 'route-dimmed' : ''} ${data?.signal ? 'signal-live' : ''}`}>
    {routeActive && <path className="wire-glow" d={path} style={{ stroke: style?.stroke }} aria-hidden="true" />}
    <BaseEdge path={path} style={style} interactionWidth={interactionWidth} />
    {(activeFlow || routeActive) && <path className={`wire-flow ${routeActive ? 'route-flow' : ''}`} d={path} style={{ stroke: style?.stroke }} aria-hidden="true" />}
    {selected && <path className="wire-trace" d={path} pathLength={1} aria-hidden="true" />}
  </g>
})
const edgeTypes = { patch: PatchWire }
const fitOptions = { padding: { top: '72px', bottom: '52px', x: '28px' }, maxZoom: 1.16, minZoom: 0.1 } as const
export interface CanvasFocus { fit(): void; reveal(id: string): void; dropPosition(point: Point): Point | undefined }
interface Props {
  state: Status; io: IODevices | null; profile: Profile; telemetry: Telemetry | null; selected: Selected; select: (next: Selected) => void; disabled: boolean; commit: Commit;
  initialView?: Viewport; remember: (v: Viewport) => void; controls: React.RefObject<CanvasFocus | null>; reduced: boolean; revision: number
  highlightedPath?: string[] | null
  onPreviewFit?: () => void; onPreviewError: (error: unknown) => void
}
export function Patchbay({ state, io, profile, telemetry, selected, select, disabled, commit, initialView, remember, controls, reduced, revision, highlightedPath, onPreviewFit, onPreviewError }: Props) {
  const { locale } = useLanguage()
  const [drags, setDrags] = useState<Map<string, Point>>(new Map())
  const [dimensions, setDimensions] = useState(new Map<string, { width: number; height: number }>())
  const [zoom, setZoom] = useState(initialView?.zoom ?? 1)
  const [selectMode, setSelectMode] = useState(false)
  const [foldCommand, setFoldCommand] = useState<FoldCommand | null>(null)
  const gestureRevision = useRef<number | undefined>(undefined)
  const host = useRef<HTMLDivElement>(null)
  const selectionRef = useRef(selected)
  selectionRef.current = selected
  const selectRef = useRef(select)
  selectRef.current = select
  const positions = useMemo(() => layout(profile, dimensions), [profile, dimensions])
  const selectedNodes = useMemo(() => new Set(selectedNodeIds(selected)), [selected])
  const selectedWires = useMemo(() => new Set(selectedWireIds(selected)), [selected])
  const selectedNodeList = useMemo(() => profile.nodes.filter(n => selectedNodes.has(n.id)), [profile.nodes, selectedNodes])
  const selectedWireList = useMemo(() => profile.wires.filter(w => selectedWires.has(wireKey(w))), [profile.wires, selectedWires])
  const multiSelected = selectedNodeList.length + selectedWireList.length > 1
  const highlightedNodes = useMemo(() => highlightedPath?.length ? new Set(highlightedPath) : null, [highlightedPath])
  const highlightedPairs = useMemo(() => {
    if (!highlightedPath || highlightedPath.length < 2) return null
    const pairs = new Set<string>()
    for (let i = 0; i < highlightedPath.length - 1; i++) {
      pairs.add(`${highlightedPath[i]}->${highlightedPath[i + 1]}`)
    }
    return pairs
  }, [highlightedPath])
  const marqueeWiresRef = useRef<Set<string>>(new Set())
  const foldNodes = useCallback((ids: string[], expanded: boolean) => {
    setFoldCommand(prev => ({ serial: (prev?.serial ?? 0) + 1, expanded, ids: new Set(ids) }))
  }, [])
  const route = useMemo(() => {
    const ports = new Map(profile.nodes.map(n => [n.id, new Set<string>()]))
    const tiles = new Map(profile.nodes.map(n => [n.id, n]))
    const streams = new Map(telemetry?.streams.map(stream => [stream.node, stream]))
    const levelsMap = new Map(telemetry?.node_levels?.map(item => [item.node, item.levels]))
    const edges: PatchEdge[] = profile.wires.map(w => {
      const source = tiles.get(w.from.node)!, target = tiles.get(w.to.node)!
      ports.get(w.from.node)!.add(`o${w.from.channel}`); ports.get(w.to.node)!.add(`i${w.to.channel}`)
      const id = wireKey(w)
      const sourceOff = nodeModuleDisabled(source, state.modules) || (!isProcessor(source) && 'enabled' in source && !source.enabled) || ('muted' in source && source.muted)
      const targetOff = nodeModuleDisabled(target, state.modules) || (!isProcessor(target) && 'enabled' in target && !target.enabled)
      const sourceLevel = levelsMap.get(source.id)?.[w.from.channel]
      const hasSignal = profile.enabled && !sourceOff && !targetOff && ((sourceLevel?.peak ?? 0) > 0.002)
      const routeHighlight = highlightedPairs
        ? (highlightedPairs.has(`${w.from.node}->${w.to.node}`) ? 'active' : 'dim')
        : null
      return { id, type: 'patch', source: w.from.node, target: w.to.node, sourceHandle: `o${w.from.channel}`, targetHandle: `i${w.to.channel}`, interactionWidth: 18,
        ariaLabel: `${nodeName(source)} ${channelName(source, w.from.channel, streams.get(source.id))} → ${nodeName(target)} ${channelName(target, w.to.channel, streams.get(target.id))}`,
        selected: selectedWires.has(id),
        zIndex: routeHighlight === 'active' ? 12 : selectedWires.has(id) ? 10 : 0,
        data: { active: profile.enabled && !sourceOff && !targetOff, signal: hasSignal, routeHighlight },
        style: { stroke: ink(source), strokeWidth: routeHighlight === 'active' ? 3 : 2 } }
    })
    return { ports, edges }
  }, [profile, selectedWires, locale, telemetry?.streams, telemetry?.node_levels, state.modules, highlightedPairs])
  const nodes: PatchNode[] = profile.nodes.map(tile => ({
    id: tile.id, type: 'patch', position: drags.get(tile.id) ?? positions.get(tile.id)!, selected: selectedNodes.has(tile.id),
    width: NODE_WIDTH, dragHandle: '.tile-heading', measured: dimensions.get(tile.id), ariaLabel: `${role(tile)}：${nodeName(tile)}`,
    data: {
      tile,
      context: { profile, state, telemetry, io, commit, disabled, selectNode: id => select({ kind: 'node', id }) },
      reading: telemetry?.analyzers?.find(s => s.node === tile.id)?.reading,
      used: route.ports.get(tile.id)!,
      levels: telemetry?.node_levels?.find(s => s.node === tile.id)?.levels,
      failure: telemetry?.effect_errors.find(e => e.node === tile.id)?.error || telemetry?.streams.find(s => s.node === tile.id)?.error,
      foldCommand,
      moduleDisabled: nodeModuleDisabled(tile, state.modules),
      routeHighlight: highlightedNodes ? (highlightedNodes.has(tile.id) ? 'active' : 'dim') : null,
    },
  }))
  const removeSelection = useCallback((overrideRevision?: number) => {
    if (disabled) return
    const nodeIds = selectedNodeList.map(n => n.id)
    const wires = selectedWireList
    if (nodeIds.length === 0 && wires.length === 0) return
    if (nodeIds.length === 1 && wires.length === 0) {
      void commit({ op: 'node.remove', id: profile.id, node: nodeIds[0] }, overrideRevision).then(next => { if (next) select(null) })
      return
    }
    if (nodeIds.length === 0 && wires.length === 1) {
      void commit({ op: 'wire.disconnect', id: profile.id, ...wires[0] }, overrideRevision).then(next => { if (next) select(null) })
      return
    }
    void commit({ op: 'selection.remove', id: profile.id, nodes: nodeIds, wires }, overrideRevision).then(next => { if (next) select(null) })
  }, [commit, disabled, profile.id, select, selectedNodeList, selectedWireList])
  const faderNodes = useMemo(() => selectedNodeList.filter(n => !isProcessor(n) && 'muted' in n), [selectedNodeList])
  const powerNodes = useMemo(() => selectedNodeList.filter(canToggleEnabled), [selectedNodeList])
  const processorNodes = useMemo(() => selectedNodeList.filter(n => isProcessor(n) && 'bypass' in n), [selectedNodeList])
  const allFadersMuted = faderNodes.length > 0 && faderNodes.every(n => 'muted' in n && n.muted)
  const allPowerDisabled = powerNodes.length > 0 && powerNodes.every(n => !n.enabled)
  const allProcessorsBypassed = processorNodes.length > 0 && processorNodes.every(n => 'bypass' in n && n.bypass)
  const batchMute = useCallback((muted: boolean, overrideRevision?: number) => {
    if (disabled || !faderNodes.length) return
    void commit({ op: 'nodes.update', id: profile.id, nodes: faderNodes.map(n => n.id), patch: { muted } }, overrideRevision)
  }, [commit, disabled, faderNodes, profile.id])
  const batchEnable = useCallback((enabled: boolean, overrideRevision?: number) => {
    if (disabled || !powerNodes.length) return
    void commit({ op: 'nodes.update', id: profile.id, nodes: powerNodes.map(n => n.id), patch: { enabled } }, overrideRevision)
  }, [commit, disabled, powerNodes, profile.id])
  const batchBypass = useCallback((bypass: boolean, overrideRevision?: number) => {
    if (disabled || !processorNodes.length) return
    void commit({ op: 'nodes.update', id: profile.id, nodes: processorNodes.map(n => n.id), patch: { bypass } }, overrideRevision)
  }, [commit, disabled, processorNodes, profile.id])
  function connect(c: Connection) {
    if (disabled || !c.sourceHandle || !c.targetHandle) return
    const wire = { from: { node: c.source, channel: Number(c.sourceHandle.slice(1)) }, to: { node: c.target, channel: Number(c.targetHandle.slice(1)) } }
    void commit({ op: 'wire.connect', id: profile.id, ...wire }, gestureRevision.current).then(next => { if (next) select({ kind: 'wire', id: wireKey(wire) }) })
  }
  const syncMarqueeWires = useCallback((hitWires: Set<string>, force = false) => {
    const prev = marqueeWiresRef.current
    if (!force && prev.size === hitWires.size && [...hitWires].every(id => prev.has(id))) return
    marqueeWiresRef.current = hitWires
    const currentNodes = selectedNodeIds(selectionRef.current)
    const connectedWires = new Set<string>()
    if (currentNodes.length > 0) {
      const nodeSet = new Set(currentNodes)
      for (const wire of profile.wires) {
        if (nodeSet.has(wire.from.node) || nodeSet.has(wire.to.node)) connectedWires.add(wireKey(wire))
      }
    }
    for (const id of hitWires) connectedWires.add(id)
    const next = normalizeSelection(currentNodes, [...connectedWires])
    if (!next && selectionRef.current?.kind === 'profile') return
    const curWires = selectedWireIds(selectionRef.current)
    if (connectedWires.size === curWires.length && curWires.every(id => connectedWires.has(id))) return
    selectionRef.current = next
    selectRef.current(next)
  }, [profile.wires])
  useContextActions((target, point) => {
    if (!host.current?.contains(target)) return null
    const nodeEl = target.closest('.react-flow__node')
    const nodeId = nodeEl?.getAttribute('data-id')
    if (nodeId && multiSelected && selectedNodes.has(nodeId)) {
      const actions: ContextAction[] = [
        { label: t('折叠所选节点'), icon: <ChevronUp />, onSelect: () => foldNodes(selectedNodeList.map(n => n.id), false) },
        { label: t('展开所选节点'), icon: <ChevronDown />, onSelect: () => foldNodes(selectedNodeList.map(n => n.id), true) },
      ]
      if (powerNodes.length > 0) actions.push({ label: allPowerDisabled ? t('全部启用节点') : t('全部停用节点'), icon: <Power />, disabled, onSelect: () => batchEnable(allPowerDisabled, revision) })
      if (faderNodes.length > 0) actions.push({ label: allFadersMuted ? t('全部取消静音') : t('全部静音'), icon: allFadersMuted ? <Volume2 /> : <VolumeX />, disabled, onSelect: () => batchMute(!allFadersMuted, revision) })
      if (processorNodes.length > 0) actions.push({ label: allProcessorsBypassed ? t('全部取消旁通') : t('全部旁通'), icon: <Power />, disabled, onSelect: () => batchBypass(!allProcessorsBypassed, revision) })
      actions.push({ separator: true }, { label: t('删除所选 ({count})', { count: selectedNodeList.length + selectedWireList.length }), icon: <Trash2 />, danger: true, disabled, onSelect: () => removeSelection(revision) })
      return actions
    }
    if (target.closest('.router-node')) return null
    const edge = target.closest('.react-flow__edge')?.getAttribute('data-id')
    const wire = edge && profile.wires.find(w => wireKey(w) === edge)
    if (wire) {
      if (multiSelected && selectedWires.has(edge)) {
        return [{ label: t('删除所选 ({count})', { count: selectedNodeList.length + selectedWireList.length }), icon: <Trash2 />, danger: true, disabled, onSelect: () => removeSelection(revision) }]
      }
      return [{ label: t('断开接线'), icon: <Unplug />, disabled, danger: true, onSelect: () => commit({ op: 'wire.disconnect', id: profile.id, ...wire }, revision) }]
    }
    if (target.closest('.react-flow__panel')) return null
    const position = controls.current?.dropPosition(point)
    return [
      { label: t('音频输入'), icon: <Mic />, disabled: disabled || !position, onSelect: () => commit({ op: 'source.add', id: profile.id, source_kind: 'device', position }, revision) },
      { label: t('音频输出'), icon: <Headphones />, disabled: disabled || !position, onSelect: () => commit({ op: 'monitor.add', id: profile.id, position }, revision) },
      { separator: true },
      { label: t('全选节点'), icon: <BoxSelect />, disabled: !profile.nodes.length, onSelect: () => select(normalizeSelection(profile.nodes.map(n => n.id), [])) },
      { label: t('撤销'), icon: <Undo2 />, disabled: disabled || !state.history?.can_undo, onSelect: () => commit({ op: 'history.undo', id: profile.id }, revision) },
      { label: t('重做'), icon: <Redo2 />, disabled: disabled || !state.history?.can_redo, onSelect: () => commit({ op: 'history.redo', id: profile.id }, revision) },
      { separator: true },
      { label: t('适合窗口'), icon: <Maximize />, onSelect: () => controls.current?.fit() },
      { label: t('自动布局'), icon: <Waypoints />, disabled, onSelect: () => commit({ op: 'canvas.reset', id: profile.id }, revision).then(next => { if (next) requestAnimationFrame(() => controls.current?.fit()) }) },
      { label: t('方案设置'), icon: <Settings2 />, onSelect: () => select({ kind: 'profile' }) },
    ]
  })
  return <ReactFlow<PatchNode, PatchEdge> ref={host} nodes={nodes} edges={route.edges} nodeTypes={nodeTypes} edgeTypes={edgeTypes} fitView={!initialView && !onPreviewFit} defaultViewport={initialView}
    fitViewOptions={fitOptions} minZoom={0.1} maxZoom={2}
    onMoveEnd={(_, view) => { remember(view); setZoom(view.zoom) }}
    onMouseDownCapture={e => {
      const target = e.target as Element | null
      if (target && !target.closest('input,textarea,[contenteditable=true],.file-path')) clearWindowSelection()
    }}
    onSelectionStart={() => { marqueeWiresRef.current = new Set() }}
    onSelectionEnd={() => {
      if (marqueeWiresRef.current.size > 0) {
        syncMarqueeWires(new Set(marqueeWiresRef.current), true)
        marqueeWiresRef.current = new Set()
      }
    }}
    onEdgesChange={changes => {
      let changed = false
      const nextWires = new Set(selectedWireIds(selectionRef.current))
      for (const c of changes) {
        if (c.type !== 'select') continue
        if (c.selected && !nextWires.has(c.id)) { nextWires.add(c.id); changed = true }
        if (!c.selected && nextWires.has(c.id) && !marqueeWiresRef.current.has(c.id)) { nextWires.delete(c.id); changed = true }
      }
      if (changed) {
        const currentNodes = selectedNodeIds(selectionRef.current)
        const next = normalizeSelection(currentNodes, [...nextWires])
        if (!next && selectionRef.current?.kind === 'profile') return
        selectionRef.current = next
        selectRef.current(next)
      }
    }}
    onNodesChange={changes => {
      let nextDrags: Map<string, Point> | null = null
      let selectionChanged = false
      const nextNodes = new Set(selectedNodeIds(selectionRef.current))
      for (const c of changes) {
        if (c.type === 'dimensions' && c.dimensions) { const size = c.dimensions; setDimensions(prev => { const old = prev.get(c.id); return old?.width === size.width && old.height === size.height ? prev : new Map(prev).set(c.id, size) }) }
        if (c.type === 'position' && c.position && !disabled) {
          if (!nextDrags) nextDrags = new Map(drags)
          nextDrags.set(c.id, c.position)
        }
        if (c.type === 'select') {
          if (c.selected && !nextNodes.has(c.id)) { nextNodes.add(c.id); selectionChanged = true }
          if (!c.selected && nextNodes.has(c.id)) { nextNodes.delete(c.id); selectionChanged = true }
        }
      }
      if (nextDrags) setDrags(nextDrags)
      if (selectionChanged) {
        const currentWires = selectedWireIds(selectionRef.current)
        const next = normalizeSelection([...nextNodes], currentWires)
        if (!next && selectionRef.current?.kind === 'profile') return
        selectionRef.current = next
        selectRef.current(next)
      }
    }}
    onNodeDragStart={() => { gestureRevision.current = revision }}
    onNodeDragStop={(_, n, draggedNodes) => {
      if (disabled) { setDrags(new Map()); return }
      const moved = draggedNodes.length > 0 ? draggedNodes : [n]
      if (moved.length === 1) {
        void commit({ op: 'node.move', id: profile.id, node: moved[0].id, position: moved[0].position }, gestureRevision.current).finally(() => setDrags(new Map()))
      } else {
        void commit({ op: 'nodes.move', id: profile.id, moves: moved.map(item => ({ node: item.id, position: item.position })) }, gestureRevision.current).finally(() => setDrags(new Map()))
      }
    }}
    onConnectStart={() => { clearWindowSelection(); gestureRevision.current = revision }}
    onClickConnectStart={() => { clearWindowSelection(); gestureRevision.current = revision }}
    onConnect={connect} onPaneClick={() => select(null)}
    onKeyDown={e => {
      if (e.target instanceof Element && e.target.closest('input,textarea,button,summary,dialog,[role=listbox],[contenteditable=true]')) return
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'a') {
        if (profile.nodes.length > 0) {
          e.preventDefault()
          select(normalizeSelection(profile.nodes.map(n => n.id), []))
        }
        return
      }
      if (e.target instanceof HTMLElement || e.target instanceof SVGElement) {
        if (e.key === 'Enter' || e.key === ' ') {
          const item = e.target.closest('.react-flow__node,.react-flow__edge'); const id = item?.getAttribute('data-id')
          if (item && id) { e.preventDefault(); select({ kind: item.classList.contains('react-flow__node') ? 'node' : 'wire', id }); return }
        }
      }
      if (e.key === 'Escape') { select(null); return }
      if (e.target instanceof HTMLInputElement || disabled || (e.key !== 'Backspace' && e.key !== 'Delete')) return
      if (selectedNodeList.length > 0 || selectedWireList.length > 0) {
        e.preventDefault()
        removeSelection()
      }
    }}
    nodesDraggable={!disabled} nodesConnectable={!disabled} connectOnClick
    selectNodesOnDrag={false}
    selectionOnDrag={selectMode}
    selectionMode={SelectionMode.Partial}
    panOnDrag={selectMode ? [1, 2] : true}
    selectionKeyCode="Shift"
    multiSelectionKeyCode={['Meta', 'Control']}
    nodesFocusable edgesFocusable deleteKeyCode={null}
    disableKeyboardA11y zoomOnDoubleClick={false} proOptions={{ hideAttribution: true }}>
    <Background gap={18} size={1} color="var(--grid)" />
    {!profile.nodes.length && <div className="canvas-empty"><Waypoints size={26} /><strong>{t("空白画布")}</strong><p>{t("从右侧拖入第一个节点")}</p></div>}
    {multiSelected && <Panel position="bottom-center"><div className="selection-toolbar" role="toolbar" aria-label={t("批量操作")}>
      <span className="selection-count">{selectedNodeList.length > 0 && selectedWireList.length > 0
        ? t("已选 {nodes} 个节点 · {wires} 条接线", { nodes: selectedNodeList.length, wires: selectedWireList.length })
        : selectedNodeList.length > 0
          ? t("已选 {count} 个节点", { count: selectedNodeList.length })
          : t("已选 {count} 条接线", { count: selectedWireList.length })}</span>
      {faderNodes.length > 0 && <button className="button" disabled={disabled} onClick={() => batchMute(!allFadersMuted)}>{allFadersMuted ? <Volume2 size={14} /> : <VolumeX size={14} />}{allFadersMuted ? t("取消静音") : t("静音")}</button>}
      {powerNodes.length > 0 && <button className="button" disabled={disabled} onClick={() => batchEnable(allPowerDisabled)}><Power size={14} />{allPowerDisabled ? t("启用") : t("停用")}</button>}
      {processorNodes.length > 0 && <button className="button" disabled={disabled} onClick={() => batchBypass(!allProcessorsBypassed)}><Power size={14} />{allProcessorsBypassed ? t("取消旁通") : t("旁通")}</button>}
      {selectedNodeList.length > 0 && <button className="icon-button" title={t("折叠所选节点")} aria-label={t("折叠所选节点")} onClick={() => foldNodes(selectedNodeList.map(n => n.id), false)}><ChevronUp size={15} /></button>}
      {selectedNodeList.length > 0 && <button className="icon-button" title={t("展开所选节点")} aria-label={t("展开所选节点")} onClick={() => foldNodes(selectedNodeList.map(n => n.id), true)}><ChevronDown size={15} /></button>}
      <button className="button danger" disabled={disabled} onClick={() => removeSelection()}><Trash2 size={14} />{t("删除")}</button>
      <button className="icon-button" title={t("取消选择")} aria-label={t("取消选择")} onClick={() => select(null)}><X size={14} /></button>
    </div></Panel>}
    <EdgeMarqueeSelector host={host} onHitWires={syncMarqueeWires} />
    <CanvasView empty={!profile.nodes.length} zoom={zoom} controls={controls} reduced={reduced} host={host} onPreviewFit={onPreviewFit} onPreviewError={onPreviewError} selectMode={selectMode} setSelectMode={setSelectMode} />
  </ReactFlow>
}
function EdgeMarqueeSelector({ host, onHitWires }: { host: React.RefObject<HTMLDivElement | null>; onHitWires: (wires: Set<string>) => void }) {
  const active = useStore(s => s.userSelectionActive)
  const rect = useStore(s => s.userSelectionRect)
  useEffect(() => {
    if (!active || !rect || !host.current) return
    if (rect.width < 2 && rect.height < 2) {
      onHitWires(new Set())
      return
    }
    const bounds = host.current.getBoundingClientRect()
    const screenRect = new DOMRect(bounds.left + rect.x, bounds.top + rect.y, rect.width, rect.height)
    const hits = new Set<string>()
    const edgeEls = host.current.querySelectorAll<SVGGElement>('.react-flow__edge[data-id]')
    for (const edgeEl of edgeEls) {
      const id = edgeEl.getAttribute('data-id')
      if (!id) continue
      const pathEl = edgeEl.querySelector<SVGPathElement>('.react-flow__edge-path')
      if (pathEl && segmentsIntersectRect(pathEl, screenRect)) hits.add(id)
    }
    onHitWires(hits)
  }, [active, rect, host, onHitWires])
  return null
}
function CanvasView({ empty, zoom, controls, reduced, host, onPreviewFit, onPreviewError, selectMode, setSelectMode }: Pick<Props, 'controls' | 'reduced' | 'onPreviewFit' | 'onPreviewError'> & { empty: boolean; zoom: number; host: React.RefObject<HTMLDivElement | null>; selectMode: boolean; setSelectMode: (v: boolean) => void }) {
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
  return <Panel position="bottom-left"><div className="canvas-bottom-controls">
    <div className="view-controls interaction-controls" role="group" aria-label={t("画布交互模式")}>
      <button className={!selectMode ? 'active' : ''} aria-pressed={!selectMode} title={t("拖拽画布（按住 Shift 也可框选）")} aria-label={t("拖拽画布模式")} onClick={() => setSelectMode(false)}><Hand size={14} /></button>
      <button className={selectMode ? 'active' : ''} aria-pressed={selectMode} title={t("框选模式（左键直接拖框多选）")} aria-label={t("框选模式")} onClick={() => setSelectMode(true)}><BoxSelect size={14} /></button>
    </div>
    <div className="view-controls"><button title={t("缩小")} aria-label={t("缩小")} onClick={() => void flow.zoomOut({ duration: motion })}><Minus size={14} /></button><output>{Math.round(zoom * 100)}%</output>
      <button aria-label={t("放大")} title={t("放大")} onClick={() => void flow.zoomIn({ duration: motion })}><Plus size={14} /></button><button title={t("适合窗口")} aria-label={t("适合窗口")} onClick={() => controls.current?.fit()}><Maximize size={14} /></button></div>
  </div></Panel>
}
