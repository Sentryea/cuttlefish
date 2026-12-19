import { useState } from 'react'
import { t } from './i18n'
export type Reading =
  | { kind: 'level'; peaks: number[]; rms: number[] }
  | { kind: 'lufs'; momentary: number | null; short_term: number | null; integrated: number | null }
  | { kind: 'waveform'; envelope: [number,number][]; duration_ms: number }
  | { kind: 'spectrum'; db: number[]; hz_per_bin: number }
  | { kind: 'tuner'; hz: number | null; midi: number | null; cents: number | null; clarity: number; rms_db: number; history: (number | null)[] }
  | { kind: 'phase'; correlation: number; balance: number; mid_rms: number; side_rms: number; points: [number, number][] }
const db = (n: number) => n > 0 ? (20*Math.log10(n)).toFixed(1) : '−∞'

const NOTE_NAMES = ['C', 'C♯', 'D', 'D♯', 'E', 'F', 'F♯', 'G', 'G♯', 'A', 'A♯', 'B'] as const
const TUNING_PRESETS = [
  { id: 'chromatic', label: '十二平均律', strings: [] as { label: string; midi: number }[] },
  { id: 'guitar', label: '吉他标准', strings: [{ label: 'E2', midi: 40 }, { label: 'A2', midi: 45 }, { label: 'D3', midi: 50 }, { label: 'G3', midi: 55 }, { label: 'B3', midi: 59 }, { label: 'E4', midi: 64 }] },
  { id: 'bass', label: '贝斯 4 弦', strings: [{ label: 'E1', midi: 28 }, { label: 'A1', midi: 33 }, { label: 'D2', midi: 38 }, { label: 'G2', midi: 43 }] },
  { id: 'ukulele', label: '尤克里里', strings: [{ label: 'G4', midi: 67 }, { label: 'C4', midi: 60 }, { label: 'E4', midi: 64 }, { label: 'A4', midi: 69 }] },
] as const
const A4_OPTIONS = [440, 442, 432] as const

function noteFromMidi(midi: number) {
  const rounded = Math.round(midi)
  const name = NOTE_NAMES[((rounded % 12) + 12) % 12]
  const octave = Math.floor(rounded / 12) - 1
  return { name, octave, rounded }
}

function TunerView({ reading, short }: { reading: Extract<Reading, { kind: 'tuner' }>; short: boolean }) {
  const [a4, setA4] = useState<number>(440)
  const [presetIndex, setPresetIndex] = useState(0)
  const preset = TUNING_PRESETS[presetIndex]
  const hz = reading.hz
  const midi = hz && hz > 0 ? 69 + 12 * Math.log2(hz / a4) : null
  const targetString = midi !== null && preset.strings.length
    ? preset.strings.reduce((best, item) => Math.abs(item.midi - midi) < Math.abs(best.midi - midi) ? item : best)
    : null
  const note = midi !== null ? noteFromMidi(midi) : null
  const cents = midi !== null
    ? targetString
      ? (midi - targetString.midi) * 100
      : (midi - Math.round(midi)) * 100
    : null
  const clampedCents = cents !== null ? Math.max(-50, Math.min(50, cents)) : 0
  const inTune = cents !== null && Math.abs(cents) <= 5
  const nearTune = cents !== null && Math.abs(cents) <= 15
  const status = cents === null ? 'idle' : inTune ? 'locked' : nearTune ? 'near' : 'off'
  const statusText = cents === null ? t("等待单音输入") : inTune ? t("音准锁定") : cents < 0 ? t("偏低 · 调紧") : t("偏高 · 放松")
  const pointerPct = 50 + clampedCents

  const historyMidis = reading.history.map(v => v && v > 0 ? 69 + 12 * Math.log2(v / a4) : null)
  const validMidis = historyMidis.filter((v): v is number => v !== null)
  let historyPath = ''
  if (validMidis.length >= 2) {
    const center = midi ?? validMidis[validMidis.length - 1]
    const span = Math.max(2, ...validMidis.map(v => Math.abs(v - center)) )
    const segments: string[] = []
    historyMidis.forEach((m, idx) => {
      if (m === null) return
      const x = (idx / Math.max(1, historyMidis.length - 1)) * 100
      const y = 16 - Math.max(-1, Math.min(1, (m - center) / span)) * 12
      const prevNull = idx === 0 || historyMidis[idx - 1] === null
      segments.push(`${prevNull ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`)
    })
    historyPath = segments.join(' ')
  }

  return <div className="instrument-tuner nodrag nopan" data-status={status}>
    <div className="tuner-readout">
      <div className="tuner-note-wrap">
        <strong className="tuner-note">{note ? note.name : '—'}</strong>
        {note && <span className="tuner-octave">{note.octave}</span>}
      </div>
      <div className="tuner-meta">
        <span className="tuner-hz">{hz ? `${hz.toFixed(1)} Hz` : '— Hz'}</span>
        <span className="tuner-cents">{cents !== null ? `${cents >= 0 ? '+' : '−'}${Math.abs(cents).toFixed(1)} ¢` : '— ¢'}</span>
      </div>
      <span className="tuner-badge">{statusText}</span>
    </div>
    <div className="tuner-dial" role="meter" aria-label={t("音分偏移")} aria-valuemin={-50} aria-valuemax={50} aria-valuenow={cents !== null ? Math.round(clampedCents) : 0}>
      <div className="tuner-ticks" aria-hidden="true">
        <span className="tuner-tick major" style={{ left: '0%' }} />
        <span className="tuner-tick" style={{ left: '25%' }} />
        <span className="tuner-tick center" style={{ left: '50%' }} />
        <span className="tuner-tick" style={{ left: '75%' }} />
        <span className="tuner-tick major" style={{ left: '100%' }} />
      </div>
      <div className="tuner-sweet" aria-hidden="true" />
      {cents !== null && <div className="tuner-needle" style={{ left: `${pointerPct}%` }} />}
    </div>
    <div className="tuner-scale" aria-hidden="true"><span>−50¢</span><span>♭</span><span>0</span><span>♯</span><span>+50¢</span></div>
    {!short && <>
      {!!preset.strings.length && <div className="tuner-strings" role="list" aria-label={t("参考定弦")}>
        {preset.strings.map(item => <span key={item.label} role="listitem" className={`tuner-string ${targetString?.label === item.label ? 'active' : ''}`}>{item.label}</span>)}
      </div>}
      <div className="tuner-history" aria-hidden="true">
        <svg viewBox="0 0 100 32" preserveAspectRatio="none">
          <line x1="0" y1="16" x2="100" y2="16" />
          {historyPath && <path d={historyPath} />}
        </svg>
      </div>
      <div className="tuner-controls">
        <button type="button" className="tuner-chip" title={t("切换参考定弦")} onClick={() => setPresetIndex(i => (i + 1) % TUNING_PRESETS.length)}>{t(preset.label)}</button>
        <button type="button" className="tuner-chip" title={t("切换 A4 基准频率")} onClick={() => setA4(cur => A4_OPTIONS[(A4_OPTIONS.indexOf(cur as typeof A4_OPTIONS[number]) + 1) % A4_OPTIONS.length])}>A4={a4}</button>
        <span className="tuner-clarity" title={t("音高置信度")}>{reading.clarity > 0 ? `${Math.round(reading.clarity * 100)}%` : '—'}</span>
      </div>
    </>}
  </div>
}

function PhaseView({ reading, short }: { reading: Extract<Reading, { kind: 'phase' }>; short: boolean }) {
  const corr = reading.correlation
  const corrPct = ((corr + 1) / 2) * 100
  const balPct = ((reading.balance + 1) / 2) * 100
  const midSideTotal = reading.mid_rms + reading.side_rms
  const active = midSideTotal > 1e-4
  const phaseState = !active ? 'idle' : corr < -0.15 ? 'danger' : corr < 0.25 ? 'warn' : 'good'
  const phaseText = !active ? t("等待信号") : corr < -0.15 ? t("反相风险") : corr < 0.25 ? t("声场较宽") : t("相位稳定")
  const widthPct = midSideTotal > 1e-6 ? Math.round((reading.side_rms / midSideTotal) * 100) : 0
  return <div className="instrument-phase" data-phase={phaseState}>
    {!short && <figure className="phase-scope">
      <svg viewBox="-1.05 -1.05 2.1 2.1" role="img" aria-label={t("立体声矢量示波图")}>
        <circle cx="0" cy="0" r="0.96" className="phase-ring" />
        <line x1="-0.96" y1="0" x2="0.96" y2="0" className="phase-axis" />
        <line x1="0" y1="-0.96" x2="0" y2="0.96" className="phase-axis" />
        <line x1="-0.68" y1="-0.68" x2="0.68" y2="0.68" className="phase-diag" />
        <line x1="0.68" y1="-0.68" x2="-0.68" y2="0.68" className="phase-diag" />
        {reading.points.length > 1 && <polyline className="phase-trace" points={reading.points.map(([l, r]) => {
          const x = (r - l) * 0.68
          const y = -(r + l) * 0.68
          return `${x.toFixed(3)},${y.toFixed(3)}`
        }).join(' ')} />}
        <text x="-0.82" y="-0.74" className="phase-label">L</text>
        <text x="0.72" y="-0.74" className="phase-label">R</text>
      </svg>
    </figure>}
    <div className="phase-bars">
      <div className="phase-row">
        <span>{t("相位相关")}</span>
        <strong>{active ? `${corr >= 0 ? `+${corr.toFixed(2)}` : corr.toFixed(2)} · ${phaseText}` : phaseText}</strong>
      </div>
      <div className="phase-meter" aria-label={t("相位相关度")}>
        <span className="phase-mid" />
        <i style={{ left: `${Math.min(50, corrPct)}%`, width: `${Math.abs(corrPct - 50)}%` }} />
        <b style={{ left: `${corrPct}%` }} />
      </div>
      <div className="phase-row">
        <span>{t("声道平衡")}</span>
        <span>{t("宽度 {value}%", { value: widthPct })}</span>
      </div>
      <div className="phase-meter balance" aria-label={t("左右平衡")}>
        <span className="phase-mid" />
        <b style={{ left: `${balPct}%` }} />
      </div>
    </div>
  </div>
}

export function Analyzer({ reading, short = false }: { reading?: Reading; short?: boolean }) {
  if (!reading) return <span className="instrument-empty">{t("等待读数")}</span>
  if (reading.kind === 'level') return <div className="instrument-level">{reading.peaks.slice(0,short ? 2 : undefined).map((p,i) => <div key={i}><span>CH {i+1}</span><meter min={-60} max={0} low={-12} high={-3} optimum={-18} value={p > 0 ? 20*Math.log10(p) : -60} aria-label={t("通道 {value} 峰值", { value: i+1 })} /><span title={`RMS ${db(reading.rms[i])} dBFS`}>{db(p)} dB</span></div>)}</div>
  if (reading.kind === 'lufs') return <dl className="instrument-loud">{([[t("瞬时"),reading.momentary],[t("短期"),reading.short_term],[t("综合"),reading.integrated]] as const).slice(0,short ? 1 : undefined).map(([label,n])=><div key={label}><dt>{label}</dt><dd>{n?.toFixed(1) ?? '—'} LUFS</dd></div>)}</dl>
  if (reading.kind === 'tuner') return <TunerView reading={reading} short={short} />
  if (reading.kind === 'phase') return <PhaseView reading={reading} short={short} />
  const wave = reading.kind === 'waveform'
  let path = ''
  if (reading.kind === 'waveform' && reading.envelope.length) {
    const x=(i:number)=>100*i/Math.max(1,reading.envelope.length-1),y=(n:number)=>24-23*Math.max(-1,Math.min(1,n))
    path='M'+reading.envelope.map((p,i)=>`${x(i)},${y(p[1])}`).join(' L')+' L'+reading.envelope.map((p,i)=>`${x(i)},${y(p[0])}`).reverse().join(' L')+' Z'
  } else if (reading.kind === 'spectrum' && reading.db.length) {
    const hi=(reading.db.length-1)*reading.hz_per_bin
    // Pool bins into logarithmic cells so narrow peaks remain visible at every size.
    const columns=Array<number>(80).fill(-96)
    reading.db.forEach((db,i)=>{const hz=i*reading.hz_per_bin;if(hz<20)return;const j=Math.min(79,Math.floor(80*Math.log(hz/20)/Math.log(hi/20)));columns[j]=Math.max(columns[j],db)})
    path='M0 48 L'+columns.map((v,i)=>`${100*i/79},${48-48*Math.max(0,Math.min(1,(v+96)/96))}`).join(' L')+' L100 48 Z'
  }
  return <figure className="instrument-chart"><svg viewBox="0 0 100 48" preserveAspectRatio="none" role="img" aria-label={wave ? t("通道 1 波形") : t("通道 1 对数频谱")}><line x2="100" y1="24" y2="24"/><path d={path}/></svg>{!short && <figcaption>{wave ? t("通道 1 · 最近 {value} ms", { value: Math.round(reading.duration_ms) }) : t("通道 1 · 20 Hz – {value} kHz · dBFS", { value: ((reading.db.length ? reading.db.length-1 : 1024)*reading.hz_per_bin/1000).toFixed(1) })}</figcaption>}</figure>
}
