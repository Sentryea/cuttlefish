import { useState } from 'react'
import { Activity } from 'lucide-react'
import { activeProfile, busOf, type Commit } from './engine'
import { ProfilePicker } from './controls'
import { channelName } from './graph'
import type { Status, Telemetry } from './protocol'

const db = (v: number) => v > 0 ? `${(20 * Math.log10(v)).toFixed(1)} dBFS` : '−∞ dBFS'
export function Statistics({ state, telemetry: t, commit, disabled }: { state: Status; telemetry: Telemetry | null; commit: Commit; disabled: boolean }) {
  const p = activeProfile(state), bus = busOf(p)
  const [pick, setChannel] = useState(0)
  const ch = Math.min(pick, bus.channels - 1), stats = t?.channels[ch]
  const duration = t && t.sample_rate > 0 ? t.bin_frames * t.max_bins / t.sample_rate : null
  const wave = stats?.wave ?? []
  const metrics = [['峰值',stats?.wave.length ? db(stats.peak) : '—'], ['RMS',stats?.wave.length ? db(stats.rms) : '—'], ['削波样本',stats ? stats.clips.toLocaleString() : '—'], ['处理时长',t && t.frames > 0 ? `${(t.frames / t.sample_rate).toFixed(1)} s` : '—']]
  return <section className="standard-page stats-page"><div className="page-title"><h1>音频统计</h1><ProfilePicker state={state} disabled={disabled} select={id => void commit({ op: 'profile.select', id })} /></div>
    <div className="stats-heading"><h2>主输出波形</h2>{t && t.frames > 0 && <span className="status-label running"><i className="status-dot" />实时</span>}<select className="select" aria-label="统计通道" value={ch} onChange={e => setChannel(Number(e.target.value))}>{bus.channel_names.map((_,i) => <option key={i} value={i}>{channelName(bus,i)}</option>)}</select></div>
    <Wave points={wave} bins={t?.max_bins ?? 0} duration={duration} empty={p.enabled ? '等待方案音频流' : '运行方案后显示音频'} />
    <div className="metrics">{metrics.map(([k,v]) => <div className="metric" key={k}><span>{k}</span><strong>{v}</strong></div>)}</div>
    <h2 className="section-heading">音频流</h2><div className="table-scroll"><table className="stream-table"><thead><tr>{['端点','方向','状态','流格式','传输帧'].map(label => <th key={label}>{label}</th>)}<th title="预填完成后，缓冲区读空或未读样本被覆盖都算中断。从中断到恢复只计一次。">缓冲中断</th></tr></thead><tbody>
      {t?.streams.map((s,i) => <tr key={s.node ?? i}><td>{s.name}</td><td>{{ source: '输入', monitor: '监听', virtual: '系统端点' }[s.direction]}</td><td><span className={s.state === 'running' ? 'green-text' : s.state === 'failed' ? 'warning' : ''}>{{ running: '已连接', idle: '空闲', failed: '流错误' }[s.state]}</span>{s.error && <small className="stream-error">{s.error}</small>}</td>
        <td>{[s.sample_rate && `${s.sample_rate / 1000} kHz`,s.buffer_frames && `${s.buffer_frames} 帧`,s.channels && `${s.channels} 通道`].filter(Boolean).join(' · ') || '—'}</td><td>{s.frames.toLocaleString()}</td><td>{s.dropouts.toLocaleString()}</td></tr>)}
      {!t?.streams.length && <tr><td colSpan={6}>{t ? '没有音频流' : '等待读取音频流'}</td></tr>}
    </tbody></table></div></section>
}
function Wave({ points, bins, duration, empty }: { points: [number,number][]; bins: number; duration: number | null; empty: string }) {
  const peak = points.reduce((v,[lo,hi]) => Math.max(v,Math.abs(lo),Math.abs(hi)),0), scale = peak === 0 || peak > 0.25 ? 1 : peak > 0.05 ? 0.25 : 0.05
  const y = (v: number) => 50 - Math.max(-1,Math.min(1,v/scale))*50
  const coords = (value: 0|1) => points.map((point,i) => `${100 - (points.length - 1 - i)*100/Math.max(1,bins-1)},${y(point[value])}`)
  const top = coords(1), bottom = coords(0)
  return <div className="scope-chart"><div className="amplitudes">{[1,0.5,0,-0.5,-1].map(n => <span key={n}>{n > 0 ? '+' : ''}{n*scale}</span>)}</div><div className="plot"><svg viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label="所选通道最近的主输出波形">
    {[0,25,50,75,100].map(v => <g key={v} className="ticks"><line x1="0" x2="100" y1={v} y2={v}/><line x1={v} x2={v} y1="0" y2="100"/></g>)}
    {points.length > 0 && <><polygon points={[...top,...bottom.slice().reverse()].join(' ')} /><polyline points={top.join(' ')} /><polyline points={bottom.join(' ')} /></>}</svg>
    {!points.length && <div className="wave-empty"><span><Activity size={16} />{empty}</span></div>}</div><div className="times">{[1,0.75,0.5,0.25,0].map(age => <span key={age}>{age === 0 ? '现在' : duration !== null ? `−${(age*duration).toFixed(2)} s` : '—'}</span>)}</div></div>
}
