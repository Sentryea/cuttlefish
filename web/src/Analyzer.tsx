import { t } from './i18n'
export type Reading =
  | { kind: 'level'; peaks: number[]; rms: number[] }
  | { kind: 'lufs'; momentary: number | null; short_term: number | null; integrated: number | null }
  | { kind: 'waveform'; envelope: [number,number][]; duration_ms: number }
  | { kind: 'spectrum'; db: number[]; hz_per_bin: number }
const db = (n: number) => n > 0 ? (20*Math.log10(n)).toFixed(1) : '−∞'
export function Analyzer({ reading, short = false }: { reading?: Reading; short?: boolean }) {
  if (!reading) return <span className="instrument-empty">{t("等待读数")}</span>
  if (reading.kind === 'level') return <div className="instrument-level">{reading.peaks.slice(0,short ? 2 : undefined).map((p,i) => <div key={i}><span>CH {i+1}</span><meter min={-60} max={0} low={-12} high={-3} optimum={-18} value={p > 0 ? 20*Math.log10(p) : -60} aria-label={t("通道 {value} 峰值", { value: i+1 })} /><span title={`RMS ${db(reading.rms[i])} dBFS`}>{db(p)} dB</span></div>)}</div>
  if (reading.kind === 'lufs') return <dl className="instrument-loud">{([[t("瞬时"),reading.momentary],[t("短期"),reading.short_term],[t("综合"),reading.integrated]] as const).slice(0,short ? 1 : undefined).map(([label,n])=><div key={label}><dt>{label}</dt><dd>{n?.toFixed(1) ?? '—'} LUFS</dd></div>)}</dl>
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
