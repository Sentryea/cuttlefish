import { useEffect, useRef, useState } from 'react'
import { Clock3, Gauge } from 'lucide-react'
import { HoverDetails } from './HoverDetails'
import { nodeName } from './displayNames'
import { t, dateTime, number } from './i18n'
import type { Latency, LatencyExclusion, LatencyUnknown, Profile, ProfileRuntime, Telemetry } from './protocol'

function elapsedTime(ms: number) {
  const seconds = Math.floor(Math.max(0, ms) / 1000)
  const minutes = Math.floor(seconds / 60), hours = Math.floor(minutes / 60)
  return `${hours ? `${hours}:` : ''}${String(minutes % 60).padStart(2, '0')}:${String(seconds % 60).padStart(2, '0')}`
}
const ms = (value: number) => `${number(value, 1)} ms`
function latencyText(latency?: Latency) {
  if (latency?.status === 'estimated' && latency.total_ms !== null) return `≈ ${ms(latency.total_ms)}`
  if (latency?.status === 'partial' && latency.known_ms !== null) return `${ms(latency.known_ms)} + ?`
  return latency?.status === 'no-path' ? t('未接线') : t('计算中…')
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

export function RuntimeMetrics({ profile, telemetry, stale }: { profile: Profile; telemetry: Telemetry | null; stale: boolean }) {
  const runtime = telemetry?.profile_id === profile.id ? telemetry.runtime : null
  const latency = telemetry?.profile_id === profile.id ? telemetry.latency : undefined
  const anchor = useRef<{ runtime: ProfileRuntime; received: number } | null>(null)
  const [now, setNow] = useState(() => performance.now())
  if (runtime && anchor.current?.runtime !== runtime) anchor.current = { runtime, received: performance.now() }
  useEffect(() => {
    if (stale) return
    const timer = window.setInterval(() => setNow(performance.now()), 1000)
    return () => clearInterval(timer)
  }, [stale])
  const elapsed = runtime ? elapsedTime(runtime.elapsed_ms + (stale ? 0 : Math.max(0, now - (anchor.current?.received ?? now)))) : '—:—'
  const started = runtime ? dateTime(runtime.started_at_ms) : t('等待读取')
  const nameOf = (id: string) => { const node = profile.nodes.find(node => node.id === id); return node ? nodeName(node) : t('虚拟设备输出') }
  return <HoverDetails className="runtime-metrics runtime-trigger" popupClassName="runtime-detail" label={t('运行时间与延迟')}
    trigger={<><span className="runtime-elapsed"><Clock3 size={13} /><span>{elapsed}</span></span><span className="runtime-latency" data-status={stale ? 'stale' : latency?.status}><Gauge size={13} /><span>{stale ? t('待同步') : latencyText(latency)}</span></span></>}>
      <dl className="runtime-times"><div><dt>{t('开始时间')}</dt><dd>{started}</dd></div><div><dt>{t('已运行')}</dt><dd>{elapsed}</dd></div></dl>
      <div className="runtime-section"><strong>{t('总延迟估算')}</strong><span>{stale ? t('状态待同步') : latencyText(latency)}</span></div>
      {latency?.known_ms !== null && latency?.known_ms !== undefined && <dl className="runtime-budget">
        <div><dt>{t('输入缓冲')}</dt><dd>{ms(latency.input_ms)}</dd></div>
        <div><dt>{t('处理节点')}</dt><dd>{ms(latency.nodes_ms)}</dd></div>
        <div><dt>{t('输出缓冲')}</dt><dd>{ms(latency.output_ms)}</dd></div>
        <div><dt>{t('引擎调度')}</dt><dd>{ms(latency.scheduling_ms)}</dd></div>
      </dl>}
      {!!latency?.path.length && <p className="runtime-path">{latency.path.map(nameOf).join(' → ')}</p>}
      {!latency && !stale && <p>{t('当前引擎未提供运行统计；停止并退出后重新打开应用即可加载新引擎。')}</p>}
      {latency?.status === 'no-path' && <p>{t('连接输入与输出后显示音频路径延迟。')}</p>}
      {!!latency?.unknowns.length && <ul className="runtime-unknowns">{latency.unknowns.map((item, index) => <li key={`${item.node}:${item.reason}:${index}`}>{nameOf(item.node)} · {t(reasons[item.reason] ?? '节点未上报完整延迟')}</li>)}</ul>}
      {!!latency?.exclusions.length && <p>{t('另有未计入的环节：{items}。', { items: latency.exclusions.map(key => t(exclusions[key] ?? '端点内部处理')).join(t('、')) })}</p>}
      <p className="runtime-method">{t('按连通路径计算软件缓冲预算，并行支路取最长路径。设备内部与实际往返延迟需回环测量。')}</p>
  </HoverDetails>
}
