import { nodeName } from './displayNames'
import { t } from './i18n'
import type { CSSProperties, ReactNode } from 'react'
import type { CanvasNode, Level } from './protocol'
import { CHANNEL, channelName } from './graph'
import { amplitudeToDb } from './gain'
import './levels.css'

export const peakDb = amplitudeToDb
const position = (db: number) => Math.max(0, Math.min(100, (db + 60) / 60 * 100))
function peakText(db: number) {
  if (db === -Infinity) return '−∞'
  if (db >= 0) return '≥0.0' // The engine meter saturates at full scale.
  const rounded = Number(db.toFixed(1))
  if ([-18, -6, -3, 0].includes(rounded) && db < rounded - 1e-8) return `<${rounded.toFixed(1)}`
  return db.toFixed(1)
}
export function levelState(levels: Level[]) {
  const peak = Math.max(0, ...levels.map(l => l.peak))
  const db = peakDb(peak)
  const danger = peak >= 1 || levels.some(l => l.clip > 0.1)
  const heldDb = peakDb(Math.max(0, ...levels.map(l => Math.max(l.peak, l.mark > 0 ? l.hold : 0))))
  return { db, state: danger ? 'clip' : heldDb >= -3 ? 'danger' : heldDb >= -6 ? 'hot' : heldDb >= -18 ? 'warm' : 'normal' } as const
}
const labels = { idle: '已停止', unavailable: '等待读数', silent: '静音', warm: '电平偏高', hot: '接近削波', danger: '余量不足', clip: '削波风险', normal: '正常' }
function signalOf(levels: Level[] | undefined, running: boolean) {
  const { db, state } = levelState(levels ?? [])
  return { db, signal: !running ? 'idle' : !levels?.length ? 'unavailable' : state === 'normal' && db === -Infinity ? 'silent' : state } as const
}

export function ChannelLevel({ name, level, rms, running, idleLabel, missingLabel }: { name: string; level?: Level; rms?: number; running: boolean; idleLabel: string; missingLabel: string }) {
  const { db, signal } = signalOf(level ? [level] : undefined, running)
  const available = running && !!level
  const label = signal === 'idle' ? idleLabel : signal === 'unavailable' ? missingLabel : t(labels[signal])
  const value = available ? `${peakText(db)} dBFS · ${label}` : label
  const hold = available && level.hold > 0 && level.mark > 0
  const title = `${name} · ${value}${hold ? t(" · 保持峰值 {value} dBFS", { value: peakText(peakDb(level.hold)) }) : ''}${available && rms !== undefined ? ` · RMS ${peakText(peakDb(rms))} dBFS` : ''}`
  return <div className="channel-meter" data-level={signal} role={available ? 'meter' : 'img'} aria-label={available ? name : `${name} · ${label}`} aria-valuemin={available ? -60 : undefined} aria-valuemax={available ? 0 : undefined}
    aria-valuenow={available ? Math.max(-60, Math.min(0, db)) : undefined} aria-valuetext={available ? value : undefined} title={title}>
    <span className="channel-meter-bed" aria-hidden="true" />
    {available && <span className="channel-meter-fill" aria-hidden="true" style={{ clipPath: `inset(0 ${100 - position(db)}% 0 0)` }} />}
    <span className="channel-meter-threshold" aria-hidden="true" />
    <span className="channel-meter-zero" data-clipped={available && (level.peak >= 1 || level.clip > 0.1)} aria-hidden="true" />
    {hold && <span className="channel-meter-hold" data-level={levelState([{ ...level, peak: level.hold }]).state} aria-hidden="true"
      style={{ left: `${position(peakDb(level.hold))}%`, opacity: level.mark }} />}
  </div>
}

export function NodeLevels({ node, levels, rms, running, idleLabel = t("已停止"), missingLabel = t("等待读数"), ports }: {
  node: CanvasNode; levels?: Level[]; rms?: number[]; running: boolean; idleLabel?: string; missingLabel?: string; ports: (channel: number) => ReactNode
}) {
  const { db, signal } = signalOf(levels, running)
  const label = signal === 'idle' ? idleLabel : signal === 'unavailable' ? missingLabel : t(labels[signal])
  const sidechain = node.kind === 'effect' && node.sidechain
  return <>
    <div className="channel-bank" role="group" aria-label={t("{name}逐声道电平", { name: nodeName(node) })} style={{ '--channel-height': `${CHANNEL}px` } as CSSProperties}>
      {Array.from({ length: node.channels + (sidechain ? 1 : 0) }, (_, ch) => <div className="node-channel" key={ch} data-sidechain={ch === node.channels || undefined}>
        <ChannelLevel name={channelName(node, ch)} level={ch < node.channels ? levels?.[ch] : undefined} rms={rms?.[ch]} running={running} idleLabel={idleLabel} missingLabel={ch === node.channels ? t("未提供侧链读数") : missingLabel} />
        {ports(ch)}
      </div>)}
    </div>
    <div className="channel-meter-summary" data-level={signal} title={t("绿色：低于 −18 dBFS；黄色：−18 至 −6；橙色：−6 至 −3；红色：−3 至 0。达到 0 dBFS 时提示削波。竖线显示保持峰值。")}>
      <span className="channel-meter-readout" aria-label={t("节点峰值")}>{signal === 'idle' || signal === 'unavailable' ? '—' : peakText(db)} dBFS</span><span className="channel-meter-state">{label}</span>
    </div>
  </>
}
