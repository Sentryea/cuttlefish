import { message as localizeMessage } from './messages'
import { t as tr, number } from './i18n'
import { nodeName } from './displayNames'
import { Analyzer } from './Analyzer'
import { useState } from 'react'
import { Activity, ChevronRight, Clock3, Usb } from 'lucide-react'
import { activeProfile, busOf, type Commit } from './engine'
import { ProfilePicker } from './controls'
import { ChoiceSelect } from './ChoiceSelect'
import { channelName } from './graph'
import type { ClockReport, Profile, RunSummary, Status, StreamDiagnostics, StreamStats, Telemetry, UsbStats } from './protocol'

const db = (v: number) => v > 0 ? `${(20 * Math.log10(v)).toFixed(1)} dBFS` : '−∞ dBFS'
export function Statistics({ state, telemetry: t, commit, disabled }: { state: Status; telemetry: Telemetry | null; commit: Commit; disabled: boolean }) {
  const p = activeProfile(state), bus = busOf(p)
  const [pick, setChannel] = useState(0)
  const ch = bus ? Math.min(pick, bus.channels - 1) : 0, stats = bus ? t?.channels[ch] : undefined
  const duration = t && t.sample_rate > 0 ? t.bin_frames * t.max_bins / t.sample_rate : null
  const wave = stats?.wave ?? []
  const metrics = [[tr("峰值"),stats?.wave.length ? db(stats.peak) : '—'], ['RMS',stats?.wave.length ? db(stats.rms) : '—'], [tr("削波样本"),stats ? number(stats.clips) : '—'], [tr("处理时长"),t && t.frames > 0 && t.sample_rate > 0 ? `${number(t.frames / t.sample_rate, 1)} s` : '—']]
  return <section className="standard-page stats-page"><div className="stats-heading"><h2>{bus ? tr("总线波形 · {name}", { name: nodeName(bus) }) : tr("方案音频流")}</h2>{t && t.frames > 0 && <span className="status-label running"><i className="status-dot" />{tr("实时")}</span>}<ProfilePicker state={state} disabled={disabled} select={id => void commit({ op: 'profile.select', id })} />{bus && <ChoiceSelect className="channel-select" label={tr("统计通道")} value={ch} onChange={setChannel}
    options={bus.channel_names.map((_, value) => ({ value, label: channelName(bus, value) }))} />}</div>
    {bus && <><Wave points={wave} bins={t?.max_bins ?? 0} duration={duration} empty={p.enabled ? tr("等待方案音频流") : tr("运行方案后显示音频")} />
    <div className="metrics">{metrics.map(([k,v]) => <div className="metric" key={k}><span>{k}</span><strong>{v}</strong></div>)}</div></>}
    {!!t?.analyzers?.length && <><h2 className="section-heading">{tr("接线上的分析器")}</h2><div className="analysis-grid">{t.analyzers.map(a => <section key={a.node}><h3>{p.nodes.find(n => n.id === a.node) ? nodeName(p.nodes.find(n => n.id === a.node)!) : a.node}</h3><Analyzer reading={a.reading} /></section>)}</div></>}
    {bus && <h2 className="section-heading">{tr("音频流")}</h2>}
    {p.enabled && t?.clock?.mode && <MixClock clock={t.clock} />}
    {!p.enabled && t?.last_run && <LastRun report={t.last_run} />}
    <Streams profile={p} streams={t?.streams} />
  </section>
}

const timing = (us: number) => us > 0 ? us < 1000 ? `${number(us)} µs` : `${number(us / 1000, 3)} ms` : '—'
function lastEvent(ms: number | null) {
  if (ms == null) return '—'
  const age = ms < 1000 ? `${number(ms)} ms` : ms < 60000 ? `${number(ms / 1000, 1)} s` : `${number(ms / 60000, 1)} min`
  return tr("{age} 前", { age })
}

function clockMode(mode: ClockReport['mode']) {
  return { timer: tr("定时器"), capture: tr("采集回调"), output: tr("输出回调"), coasting: tr("短时保持"), fallback: tr("自动回退") }[mode]
}

function LastRun({ report }: { report: RunSummary }) {
  return <section className="last-run">
    <h3>{tr("上次运行摘要")}</h3>
    <dl className="group-list mix-clock">
      <div><dt>{tr("驱动 Xrun")}</dt><dd>{number(report.xruns)}</dd></div>
      <div><dt>{tr("环缓冲中断")}</dt><dd>{number(report.dropouts)}</dd></div>
      <div><dt>{tr("重连次数")}</dt><dd>{number(report.reconnects)}</dd></div>
      <div><dt>{tr("削波样本")}</dt><dd>{number(report.clipped_samples)}</dd></div>
      <div><dt>USB · {tr("补零帧数")}</dt><dd>{number(report.usb_zero_filled_frames)}</dd></div>
      <div><dt>USB · {tr("覆写帧数")}</dt><dd>{number(report.usb_overwritten_frames)}</dd></div>
      <div><dt>{tr("混音迟到次数")}</dt><dd>{number(report.clock.late_ticks)}</dd></div>
      <div><dt>{tr("最长混音耗时")}</dt><dd>{timing(report.clock.max_mix_us)}</dd></div>
    </dl>
  </section>
}

function MixClock({ clock }: { clock: ClockReport }) {
  const mode = clockMode(clock.mode)
  return <dl className="group-list mix-clock">
    <div><dt><Clock3 size={13} />{clock.components > 1 ? tr("首组时钟") : tr("混音时钟")}</dt><dd>{mode}</dd></div>
    <div><dt>{tr("混音帧数")}</dt><dd>{number(clock.frames)}</dd></div>
    <div><dt title={tr("两次混音间隔达到 10 毫秒的次数，不等于爆音次数。")}>{tr("混音迟到次数")}</dt><dd>{number(clock.late_ticks)}</dd></div>
    <div><dt>{tr("最长间隔")}</dt><dd>{timing(clock.max_interval_us)}</dd></div>
    <div><dt title={tr("P99.9 取最近 1,024 次，样本不足时不显示。峰值为累计最大值。")}>{tr("混音 P99.9 / 峰值")}</dt><dd>{timing(clock.mix_p999_us ?? 0)} / {timing(clock.max_mix_us)}</dd></div>
    <div><dt>{tr("跳过帧数")}</dt><dd>{number(clock.skipped_frames)}</dd></div>
    <div><dt>{tr("时钟切换")}</dt><dd>{number(clock.switches)}</dd></div>
    <div><dt>{tr("独立时钟组")}</dt><dd>{number(clock.components)}</dd></div>
  </dl>
}

type StreamColumn = { label: string; hint?: string; value: (stream: StreamStats) => number | undefined; warn?: boolean }

function Streams({ profile, streams }: { profile: Profile; streams?: StreamStats[] }) {
  if (!streams?.length) return <p className="help-text">{streams ? tr("没有音频流") : tr("等待读取音频流")}</p>
  const diagnostics = streams.some(stream => stream.diagnostics)
  const columns: StreamColumn[] = [{ label: tr("传输帧"), value: stream => stream.frames }]
  if (diagnostics) columns.push({ label: tr("队列深度（帧）"), value: stream => stream.diagnostics?.capacity_frames ? stream.diagnostics.depth_frames : undefined })
  columns.push({ label: tr("环缓冲中断"), value: stream => stream.dropouts, warn: true, hint: tr("预填完成后，缓冲区读空或未读样本被覆盖都算中断。从中断到恢复只计一次。") })
  if (diagnostics) columns.push(
    { label: tr("驱动 Xrun"), value: stream => stream.diagnostics?.xruns, warn: true },
    { label: tr("重连次数"), value: stream => stream.diagnostics && Math.max(0, stream.diagnostics.opens - 1), hint: tr("成功打开音频流的次数，不含首次打开。") },
  )
  return <div className="table-scroll"><table className="stream-table" aria-label={tr("音频流")}>
    <thead><tr><th scope="col">{tr("端点")}</th><th scope="col">{tr("流格式")}</th>
      {columns.map(column => <th scope="col" key={column.label} title={column.hint}>{column.label}</th>)}
    </tr></thead>
    {streams.map((stream, index) => {
      const node = profile.nodes.find(node => node.id === stream.node)
      return <StreamRow key={profile.id + ':' + (stream.node ?? index)} stream={stream} name={node ? nodeName(node) : stream.name} columns={columns} />
    })}
  </table></div>
}

function StreamRow({ stream, name, columns }: { stream: StreamStats; name: string; columns: StreamColumn[] }) {
  const [expanded, setExpanded] = useState(false)
  const { diagnostics, usb, sample_rate, buffer_frames, channels, state, error } = stream
  const direction = { source: tr("输入"), monitor: tr("监听"), virtual: tr("系统端点") }[stream.direction]
  const status = { running: tr("已连接"), idle: tr("空闲"), starting: tr("等待音频流"), failed: tr("流错误") }[state]
  const format = [sample_rate && `${sample_rate / 1000} kHz`, channels && tr("{channels} 通道", { channels })].filter(Boolean).join(' · ')
  const buffer = buffer_frames ? tr("{buffer_frames} 帧{value}", { buffer_frames: number(buffer_frames), value: sample_rate ? ` (${number(1000 * buffer_frames / sample_rate, 1)} ms)` : '' }) : ''
  return <tbody>
    <tr className="stream-summary">
      <td>
        {diagnostics || usb ? <button type="button" className="stream-toggle" aria-expanded={expanded} aria-label={tr("{name} 的音频流诊断", { name })} onClick={() => setExpanded(!expanded)}>
          <ChevronRight size={14} /><span>{name}</span>
        </button> : <strong>{name}</strong>}
        <span className="stream-meta">{direction} · <span className={state === 'running' ? 'green-text' : state === 'failed' ? 'warning' : ''}>{status}</span></span>
        {!!diagnostics?.component && diagnostics.clock_mode && <span className="stream-meta">{tr("组 {group}", { group: diagnostics.component })} · {clockMode(diagnostics.clock_mode)}</span>}
      </td>
      <td>{format || buffer || '—'}{format && buffer && <span className="stream-meta">{buffer}</span>}</td>
      {columns.map(column => {
        const value = column.value(stream)
        return <td key={column.label} data-label={column.label} title={column.hint} className={column.warn && value ? 'warning' : undefined}>{value == null ? '—' : number(value)}</td>
      })}
    </tr>
    {error && <tr><td colSpan={columns.length + 2} className="stream-error">{localizeMessage(error)}</td></tr>}
    {usb && <tr><td colSpan={columns.length + 2} className="stream-usb"><UsbSummary usb={usb} /></td></tr>}
    {expanded && (diagnostics || usb) && <tr><td colSpan={columns.length + 2} className="stream-detail">
      {diagnostics && <StreamDetails diagnostics={diagnostics} error={error} />}
      {usb && <dl className="usb-details">
        <div><dt>{tr("USB 队列代次")}</dt><dd>{number(usb.generation)}</dd></div>
        <div><dt>{tr("USB 帧数")}</dt><dd>{number(usb.usb_frames)}</dd></div>
        <div><dt>{tr("PCM 帧数")}</dt><dd>{number(usb.pcm_frames)}</dd></div>
        <div><dt>{tr("USB 预填帧数")}</dt><dd>{number(usb.prefill_frames)}</dd></div>
        <div><dt>{tr("USB 水位范围（帧）")}</dt><dd>{usb.min_queued_frames != null && usb.max_queued_frames != null ? `${number(usb.min_queued_frames)} – ${number(usb.max_queued_frames)}` : '—'}</dd></div>
      </dl>}
    </td></tr>}
  </tbody>
}

function UsbSummary({ usb }: { usb: UsbStats }) {
  return <dl className="usb-summary">
    <div><dt><Usb size={14} />USB</dt><dd className={usb.usb_active && usb.primed ? 'green-text' : undefined}>{usb.usb_active ? usb.primed ? tr("活跃") : tr("预填中") : tr("空闲")}</dd></div>
    <div><dt>{tr("当前水位（帧）")}</dt><dd>{usb.capacity_frames ? `${number(usb.queued_frames)} / ${number(usb.capacity_frames)}` : '—'}</dd></div>
    <div><dt>{tr("补零帧数")}</dt><dd className={usb.zero_filled_frames ? 'warning' : undefined}>{number(usb.zero_filled_frames)}</dd></div>
    <div><dt>{tr("覆写帧数")}</dt><dd className={usb.overwritten_frames ? 'warning' : undefined}>{number(usb.overwritten_frames)}</dd></div>
    <div><dt>{tr("迟到次数")}</dt><dd>{number(usb.late_exchanges)}</dd></div>
    <div><dt>{tr("追赶次数")}</dt><dd>{number(usb.catch_up_exchanges)}</dd></div>
  </dl>
}

function StreamDetails({ diagnostics, error }: { diagnostics: StreamDiagnostics; error: string }) {
  const { capacity_frames, target_frames, peak_block, drift_ppm, last_error } = diagnostics
  return <div className="stream-diagnostics">
    <dl>
      <div><dt>{tr("成功打开")}</dt><dd>{number(diagnostics.opens)}</dd></div>
      <div><dt>{tr("警告次数")}</dt><dd>{number(diagnostics.warnings)}</dd></div>
      <div><dt>{tr("最长回调间隔")}</dt><dd>{timing(diagnostics.max_gap_us)}</dd></div>
      <div><dt title={tr("P99.9 取最近 1,024 次，样本不足时不显示。峰值为累计最大值。")}>{tr("回调 P99.9 / 峰值")}</dt><dd>{timing(diagnostics.callback_p999_us ?? 0)} / {timing(diagnostics.max_callback_us)}</dd></div>
    </dl>
    <dl>
      <div><dt>{tr("欠载次数")}</dt><dd>{number(diagnostics.underruns)}</dd></div>
      <div><dt>{tr("被覆盖帧数")}</dt><dd>{number(diagnostics.overwritten_frames)}</dd></div>
      <div><dt>{tr("缺失帧数")}</dt><dd>{number(diagnostics.missing_frames)}</dd></div>
      <div><dt>{tr("最近异常")}</dt><dd>{lastEvent(diagnostics.last_event_ms)}</dd></div>
      {!!diagnostics.discarded_frames && <div><dt>{tr("过期丢弃帧")}</dt><dd>{number(diagnostics.discarded_frames)}</dd></div>}
    </dl>
    <dl>
      <div><dt>{tr("目标深度")}</dt><dd>{capacity_frames ? tr("{frames} 帧", { frames: number(target_frames) }) : '—'}</dd></div>
      <div><dt>{tr("队列容量")}</dt><dd>{capacity_frames ? tr("{frames} 帧", { frames: number(capacity_frames) }) : '—'}</dd></div>
      <div><dt>{tr("最大块长")}</dt><dd>{peak_block ? tr("{frames} 帧", { frames: number(peak_block) }) : '—'}</dd></div>
      <div><dt title={tr("重采样器为稳定队列所做的调整，不是实测硬件频差。")}>{tr("漂移校正")}</dt><dd>{capacity_frames ? `${number(drift_ppm)} ppm` : '—'}</dd></div>
    </dl>
    {last_error && last_error !== error && <p>{tr("最近错误")} · {localizeMessage(last_error)}</p>}
  </div>
}

function Wave({ points, bins, duration, empty }: { points: [number,number][]; bins: number; duration: number | null; empty: string }) {
  const peak = points.reduce((v,[lo,hi]) => Math.max(v,Math.abs(lo),Math.abs(hi)),0), scale = peak === 0 || peak > 0.25 ? 1 : peak > 0.05 ? 0.25 : 0.05
  const y = (v: number) => 50 - Math.max(-1,Math.min(1,v/scale))*50
  const coords = (value: 0|1) => points.map((point,i) => `${100 - (points.length - 1 - i)*100/Math.max(1,bins-1)},${y(point[value])}`)
  const top = coords(1), bottom = coords(0)
  return <div className="scope-chart"><div className="amplitudes">{[1,0.5,0,-0.5,-1].map(n => <span key={n}>{n > 0 ? '+' : ''}{n*scale}</span>)}</div><div className="plot"><svg viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label={tr("所选通道最近的总线波形")}>
    {[0,25,50,75,100].map(v => <g key={v} className="ticks"><line x1="0" x2="100" y1={v} y2={v}/><line x1={v} x2={v} y1="0" y2="100"/></g>)}
    {points.length > 0 && <><polygon points={[...top,...bottom.slice().reverse()].join(' ')} /><polyline points={top.join(' ')} /><polyline points={bottom.join(' ')} /></>}</svg>
    {!points.length && <div className="wave-empty"><span><Activity size={16} />{empty}</span></div>}</div><div className="times">{[1,0.75,0.5,0.25,0].map(age => <span key={age}>{age === 0 ? tr("现在") : duration !== null ? `−${(age*duration).toFixed(2)} s` : '—'}</span>)}</div></div>
}
