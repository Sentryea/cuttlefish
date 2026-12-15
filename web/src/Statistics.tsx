import { message as localizeMessage } from './messages'
import { t as tr, number } from './i18n'
import { nodeName } from './displayNames'
import { Analyzer } from './Analyzer'
import { useState } from 'react'
import { Activity } from 'lucide-react'
import { activeProfile, busOf, type Commit } from './engine'
import { ProfilePicker } from './controls'
import { ChoiceSelect } from './ChoiceSelect'
import { channelName } from './graph'
import type { Status, Telemetry } from './protocol'

const db = (v: number) => v > 0 ? `${(20 * Math.log10(v)).toFixed(1)} dBFS` : '−∞ dBFS'
export function Statistics({ state, telemetry: t, commit, disabled }: { state: Status; telemetry: Telemetry | null; commit: Commit; disabled: boolean }) {
  const p = activeProfile(state), bus = busOf(p)
  const [pick, setChannel] = useState(0)
  const ch = bus ? Math.min(pick, bus.channels - 1) : 0, stats = bus ? t?.channels[ch] : undefined
  const duration = t && t.sample_rate > 0 ? t.bin_frames * t.max_bins / t.sample_rate : null
  const wave = stats?.wave ?? []
  const metrics = [[tr("峰值"),stats?.wave.length ? db(stats.peak) : '—'], ['RMS',stats?.wave.length ? db(stats.rms) : '—'], [tr("削波样本"),stats ? number(stats.clips) : '—'], [tr("处理时长"),t && t.frames > 0 ? `${(t.frames / t.sample_rate).toFixed(1)} s` : '—']]
  return <section className="standard-page stats-page"><div className="stats-heading"><h2>{bus ? tr("总线波形 · {name}", { name: nodeName(bus) }) : tr("方案音频流")}</h2>{t && t.frames > 0 && <span className="status-label running"><i className="status-dot" />{tr("实时")}</span>}<ProfilePicker state={state} disabled={disabled} select={id => void commit({ op: 'profile.select', id })} />{bus && <ChoiceSelect className="channel-select" label={tr("统计通道")} value={ch} onChange={setChannel}
    options={bus.channel_names.map((_, value) => ({ value, label: channelName(bus, value) }))} />}</div>
    {bus && <><Wave points={wave} bins={t?.max_bins ?? 0} duration={duration} empty={p.enabled ? tr("等待方案音频流") : tr("运行方案后显示音频")} />
    <div className="metrics">{metrics.map(([k,v]) => <div className="metric" key={k}><span>{k}</span><strong>{v}</strong></div>)}</div></>}
    {!!t?.analyzers?.length && <><h2 className="section-heading">{tr("接线上的分析器")}</h2><div className="analysis-grid">{t.analyzers.map(a => <section key={a.node}><h3>{p.nodes.find(n => n.id === a.node) ? nodeName(p.nodes.find(n => n.id === a.node)!) : a.node}</h3><Analyzer reading={a.reading} /></section>)}</div></>}
    {bus && <h2 className="section-heading">{tr("音频流")}</h2>}<div className="table-scroll"><table className="stream-table"><thead><tr>{[tr("端点"),tr("方向"),tr("状态"),tr("流格式"),tr("传输帧")].map(label => <th key={label}>{label}</th>)}<th title={tr("预填完成后，缓冲区读空或未读样本被覆盖都算中断。从中断到恢复只计一次。")}>{tr("缓冲中断")}</th></tr></thead><tbody>
      {t?.streams.map((s,i) => <tr key={s.node ?? i}><td>{p.nodes.some(n => n.id === s.node) ? nodeName(p.nodes.find(n => n.id === s.node)!) : s.name}</td><td>{{ source: tr("输入"), monitor: tr("监听"), virtual: tr("系统端点") }[s.direction]}</td><td><span className={s.state === 'running' ? 'green-text' : s.state === 'failed' ? 'warning' : ''}>{{ running: tr("已连接"), idle: tr("空闲"), starting: tr("等待音频流"), failed: tr("流错误") }[s.state]}</span>{s.error && <small className="stream-error">{localizeMessage(s.error)}</small>}</td>
        <td>{[s.sample_rate && `${s.sample_rate / 1000} kHz`,s.buffer_frames && tr("{buffer_frames} 帧{value}", { buffer_frames: s.buffer_frames, value: s.sample_rate ? `（${(1000*s.buffer_frames/s.sample_rate).toFixed(1)} ms）` : '' }),s.channels && tr("{channels} 通道", { channels: s.channels })].filter(Boolean).join(' · ') || '—'}</td><td>{number(s.frames)}</td><td>{number(s.dropouts)}</td></tr>)}
      {!t?.streams.length && <tr><td colSpan={6}>{t ? tr("没有音频流") : tr("等待读取音频流")}</td></tr>}
    </tbody></table></div></section>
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
