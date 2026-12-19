import { useEffect, useMemo, useRef, useState } from 'react'
import { ArrowRight, Clock3, Gauge, GitBranch, Pin, PinOff } from 'lucide-react'
import { HoverDetails } from './HoverDetails'
import { nodeName } from './displayNames'
import { ink } from './graph'
import { t, dateTime, number } from './i18n'
import type { Latency, LatencyExclusion, LatencyRoute, LatencyUnknown, NodeId, Profile, ProfileRuntime, Telemetry } from './protocol'

function elapsedTime(ms: number) {
  const seconds = Math.floor(Math.max(0, ms) / 1000)
  const minutes = Math.floor(seconds / 60), hours = Math.floor(minutes / 60)
  return `${hours ? `${hours}:` : ''}${String(minutes % 60).padStart(2, '0')}:${String(seconds % 60).padStart(2, '0')}`
}
const ms = (value: number) => `${number(value, 1)} ms`
function latencyText(latency?: Pick<Latency, 'status' | 'total_ms' | 'known_ms'>) {
  if (latency?.status === 'estimated' && latency.total_ms !== null) return `≈ ${ms(latency.total_ms)}`
  if (latency?.status === 'partial' && latency.known_ms !== null) return `${ms(latency.known_ms)} + ?`
  return latency?.status === 'no-path' ? t('未接线') : t('计算中…')
}
function routeKey(route: Pick<LatencyRoute, 'path'>) {
  return route.path.join('->')
}
const reasons: Record<LatencyUnknown, string> = {
  'stream-unavailable': '端点未就绪', 'stream-failed': '音频流打开失败',
  'stream-not-ready': '等待音频流启动', 'callback-unobserved': '等待设备回调',
  'processor-not-ready': '等待处理节点启动', 'network-packets-unobserved': '等待网络数据包',
  'plugin-latency-unreported': '插件未上报延迟',
  'processor-failed': '处理节点启动失败', 'effect-dependent-delay': '效果延迟随信号变化',
  'remote-codec-latency-unreported': '远端未上报编码延迟',
}
const exclusions: Record<LatencyExclusion, string> = {
  'device-and-system-queues': '设备硬件与系统内部队列',
  'network-transit-and-remote-endpoint': '网络传输与远端设备',
  'file-codec-and-storage': '文件编解码与磁盘读写',
  'effect-tail-and-frequency-dependent-phase': '混响尾音、回声与滤波相位',
}

export function RuntimeMetrics({ profile, telemetry, stale, onHighlightPath }: {
  profile: Profile
  telemetry: Telemetry | null
  stale: boolean
  onHighlightPath?: (path: NodeId[] | null) => void
}) {
  const runtime = telemetry?.profile_id === profile.id ? telemetry.runtime : null
  const latency = telemetry?.profile_id === profile.id ? telemetry.latency : undefined
  const anchor = useRef<{ runtime: ProfileRuntime; received: number } | null>(null)
  const [now, setNow] = useState(() => performance.now())
  const [hoveredKey, setHoveredKey] = useState<string | null>(null)
  const [pinnedKey, setPinnedKey] = useState<string | null>(null)
  if (runtime && anchor.current?.runtime !== runtime) anchor.current = { runtime, received: performance.now() }
  useEffect(() => {
    if (stale) return
    const timer = window.setInterval(() => setNow(performance.now()), 1000)
    return () => clearInterval(timer)
  }, [stale])
  const routes = useMemo<LatencyRoute[]>(() => {
    if (latency?.routes?.length) return latency.routes
    if (latency?.path.length && latency.status !== 'idle' && latency.status !== 'no-path') {
      return [{
        status: latency.status,
        total_ms: latency.total_ms,
        known_ms: latency.known_ms ?? 0,
        input_ms: latency.input_ms,
        nodes_ms: latency.nodes_ms,
        output_ms: latency.output_ms,
        scheduling_ms: latency.scheduling_ms,
        path: latency.path,
        hops: latency.path.map(node => ({ node, delay_ms: null })),
        unknowns: latency.unknowns,
        exclusions: latency.exclusions,
      }]
    }
    return []
  }, [latency])
  const activeKey = hoveredKey ?? pinnedKey
  const activeRoute = useMemo(() => routes.find(route => routeKey(route) === activeKey) ?? null, [routes, activeKey])
  useEffect(() => {
    if (pinnedKey && !routes.some(route => routeKey(route) === pinnedKey)) setPinnedKey(null)
  }, [pinnedKey, routes])
  useEffect(() => {
    onHighlightPath?.(activeRoute ? activeRoute.path : null)
  }, [activeRoute, onHighlightPath])
  useEffect(() => () => { onHighlightPath?.(null) }, [onHighlightPath])
  const elapsed = runtime ? elapsedTime(runtime.elapsed_ms + (stale ? 0 : Math.max(0, now - (anchor.current?.received ?? now)))) : '—:—'
  const started = runtime ? dateTime(runtime.started_at_ms) : t('等待读取')
  const nodeOf = (id: string) => profile.nodes.find(node => node.id === id)
  const nameOf = (id: string) => { const node = nodeOf(id); return node ? nodeName(node) : t('虚拟设备输出') }
  const colorOf = (id: string) => { const node = nodeOf(id); return node ? ink(node) : 'var(--monitor)' }
  const maxKnown = Math.max(1, ...routes.map(route => route.known_ms))
  const displayBudget = activeRoute ?? latency
  return <HoverDetails className="runtime-metrics runtime-trigger" popupClassName="runtime-detail" label={t('运行时间与延迟')}
    onOpenChange={open => { if (!open) setHoveredKey(null) }}
    trigger={<><span className="runtime-elapsed"><Clock3 size={13} /><span>{elapsed}</span></span><span className="runtime-latency" data-status={stale ? 'stale' : latency?.status}><Gauge size={13} /><span>{stale ? t('待同步') : latencyText(latency)}</span>{routes.length > 1 && !stale && <small className="runtime-route-badge">{t('{count} 路', { count: routes.length })}</small>}</span></>}>
      <dl className="runtime-times"><div><dt>{t('开始时间')}</dt><dd>{started}</dd></div><div><dt>{t('已运行')}</dt><dd>{elapsed}</dd></div></dl>
      <div className="runtime-section">
        <strong>{activeRoute ? t('当前链路延迟') : t('最长链路延迟')}</strong>
        <span>{stale ? t('状态待同步') : latencyText(displayBudget)}</span>
      </div>
      {displayBudget?.known_ms !== null && displayBudget?.known_ms !== undefined && <dl className="runtime-budget">
        <div><dt>{t('输入缓冲')}</dt><dd>{ms(displayBudget.input_ms)}</dd></div>
        <div><dt>{t('处理节点')}</dt><dd>{ms(displayBudget.nodes_ms)}</dd></div>
        <div><dt>{t('输出缓冲')}</dt><dd>{ms(displayBudget.output_ms)}</dd></div>
        <div><dt>{t('引擎调度')}</dt><dd>{ms(displayBudget.scheduling_ms)}</dd></div>
      </dl>}
      {routes.length > 0 && <div className="runtime-topology">
        <div className="runtime-topology-head">
          <span><GitBranch size={12} />{t('信号拓扑链路 ({count})', { count: routes.length })}</span>
          <small>{pinnedKey ? t('已固定高亮') : t('悬停高亮画布链路')}</small>
        </div>
        <div className="runtime-route-list" role="list">
          {routes.map((route, index) => {
            const key = routeKey(route)
            const highlighted = key === activeKey
            const pinned = key === pinnedKey
            const widthPct = Math.max(8, Math.min(100, (route.known_ms / maxKnown) * 100))
            return <div key={key} role="listitem" className={`runtime-route-card ${highlighted ? 'active' : ''} ${pinned ? 'pinned' : ''}`} data-status={route.status}
              onMouseEnter={() => setHoveredKey(key)}
              onMouseLeave={() => setHoveredKey(cur => cur === key ? null : cur)}
              onFocus={() => setHoveredKey(key)}
              onBlur={() => setHoveredKey(cur => cur === key ? null : cur)}
              onClick={() => setPinnedKey(cur => cur === key ? null : key)}
              tabIndex={0}
              onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); setPinnedKey(cur => cur === key ? null : key) } }}>
              <div className="runtime-route-head">
                <span className="runtime-route-index">{t('链路 {index}', { index: index + 1 })}</span>
                <span className="runtime-route-value">{latencyText(route)}</span>
                <span className="runtime-route-pin" title={pinned ? t('取消固定高亮') : t('点击固定高亮')}>
                  {pinned ? <PinOff size={11} /> : <Pin size={11} />}
                </span>
              </div>
              <div className="runtime-route-bar" aria-hidden="true"><i style={{ width: `${widthPct}%` }} /></div>
              <div className="runtime-route-chain">
                {route.hops.map((hop, hopIndex) => <span key={`${hop.node}:${hopIndex}`} className="runtime-hop-wrap">
                  {hopIndex > 0 && <ArrowRight size={10} className="runtime-hop-arrow" aria-hidden="true" />}
                  <span className="runtime-hop" style={{ '--hop-color': colorOf(hop.node) } as React.CSSProperties}>
                    <i className="runtime-hop-dot" aria-hidden="true" />
                    <span className="runtime-hop-name">{nameOf(hop.node)}</span>
                    {hop.delay_ms !== null && hop.delay_ms > 0.05 && <small>{ms(hop.delay_ms)}</small>}
                    {hop.delay_ms === null && <small className="warning">?</small>}
                  </span>
                </span>)}
              </div>
            </div>
          })}
        </div>
      </div>}
      {!latency && !stale && <p>{t('当前引擎未提供运行统计；停止并退出后重新打开应用即可加载新引擎。')}</p>}
      {latency?.status === 'no-path' && <p>{t('连接输入与输出后显示音频路径延迟。')}</p>}
      {!!latency?.unknowns.length && <ul className="runtime-unknowns">{latency.unknowns.map((item, index) => <li key={`${item.node}:${item.reason}:${index}`}>{nameOf(item.node)} · {t(reasons[item.reason] ?? '节点未上报完整延迟')}</li>)}</ul>}
      {!!latency?.exclusions.length && <p>{t('另有未计入的环节：{items}。', { items: latency.exclusions.map(key => t(exclusions[key] ?? '端点内部处理')).join(t('、')) })}</p>}
      <p className="runtime-method">{t('按连通路径计算软件缓冲预算，并行支路取最长路径。设备内部与实际往返延迟需回环测量。')}</p>
  </HoverDetails>
}
