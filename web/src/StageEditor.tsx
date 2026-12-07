import { t } from './i18n'
import { useState } from 'react'
import { ButtonToggle, ValueControl } from './controls'
import type { BandGains, Stage } from './stages'

type Range = { label: string; min: number; max: number; step?: number; unit?: string; log?: boolean }
type ScalarStage = Exclude<Stage, { Mute: unknown } | { GraphicEq: unknown } | { ChannelBalance: unknown }>
type StageSpec = { [S in ScalarStage as keyof S & string]: { title: string; fields: Record<keyof S[keyof S], Range> } }

const db = (label: string, min: number, max: number, step = 0.1): Range => ({ label, min, max, step, unit: 'dB' })
const ms = (label: string, min: number, max: number, step: number): Range => ({ label, min, max, step, unit: 'ms' })
const hz = (label: string, min: number, max: number): Range => ({ label, min, max, unit: 'Hz', log: true })
const ratio = (max: number): Range => ({ label: '压缩比', min: 1, max, step: 0.1, unit: '∶1' })
const percent = (label: string, max = 100): Range => ({ label, min: 0, max, unit: '%' })
const mix = percent('湿声比例')

const specs: StageSpec = {
  HighPass: { title: '高通滤波', fields: { hz: hz('截止频率', 20, 2000) } },
  PeakEq: { title: '参数均衡', fields: { hz: hz('中心频率', 20, 18000), db: db('增益', -24, 24), q: { label: 'Q 值', min: 0.2, max: 12, step: 0.1 } } },
  Gain: { title: '增益', fields: { db: db('增益', -48, 18) } },
  NoiseSuppressor: { title: '自适应降噪', fields: { attenuation_limit_db: db('最大衰减', 0, 100, 1) } },
  Compressor: { title: '压缩器', fields: {
    threshold_db: db('阈值', -60, 0, 0.5), ratio: ratio(20), attack_ms: ms('起音时间', 0.1, 100, 0.1),
    release_ms: ms('释放时间', 10, 1000, 5), knee_db: db('拐点宽度', 0, 24, 0.5), makeup_db: db('补偿增益', 0, 24),
  } },
  Limiter: { title: '限制器', fields: {
    ceiling_db: db('峰值上限', -12, 0), lookahead_ms: ms('前瞻时间', 1, 20, 0.5), release_ms: ms('释放时间', 10, 500, 5),
  } },
  NoiseGate: { title: '噪声门', fields: {
    threshold_db: db('开启阈值', -80, 0, 0.5), range_db: db('关门增益', -80, 0, 0.5), attack_ms: ms('开启时间', 0.1, 50, 0.1),
    hold_ms: ms('保持时间', 0, 500, 5), release_ms: ms('关闭时间', 10, 1000, 5),
  } },
  Delay: { title: '延迟', fields: { time_ms: ms('回声间隔', 1, 2000, 1), feedback: percent('反馈', 95), mix } },
  Reverb: { title: '混响', fields: { room_size: percent('房间大小'), damping: percent('高频阻尼'), width: percent('立体声宽度'), mix } },
  Saturator: { title: '饱和器', fields: { threshold_db: db('峰值上限', -24, 0), drive_db: db('驱动增益', 0, 24) } },
  DeEsser: { title: '去齿音', fields: { frequency: hz('分频点', 2000, 16000), threshold_db: db('高频阈值', -80, 0, 0.5), ratio: ratio(12) } },
  Declick: { title: '去点击', fields: { sensitivity: percent('灵敏度'), max_width_ms: ms('最大脉冲宽度', 0.3, 5, 0.1) } },
}

type Props = {
  stage: Stage; title: boolean; apply: (stage: Stage) => Promise<unknown>; disabled: boolean
}

function BalanceEditor({ value, title, apply, disabled }: Omit<Props, 'stage'> & { value: { left_gain_db: number; right_gain_db: number } }) {
  const [linked, setLinked] = useState(false)
  return <div className="stage-editor">{title && <strong>{t("声道平衡")}</strong>}
    <ValueControl {...db(t("左声道"), -24, 24)} disabled={disabled} value={value.left_gain_db}
      commit={v => apply({ ChannelBalance: { left_gain_db: v, right_gain_db: linked ? -v : value.right_gain_db } })} />
    <ValueControl {...db(t("右声道"), -24, 24)} disabled={disabled} value={value.right_gain_db}
      commit={v => apply({ ChannelBalance: { left_gain_db: linked ? -v : value.left_gain_db, right_gain_db: v } })} />
    <ButtonToggle label={t("反向联动")} checked={linked} disabled={disabled} onChange={setLinked} />
  </div>
}

const bands = ['32 Hz', '64 Hz', '125 Hz', '250 Hz', '500 Hz', '1 kHz', '2 kHz', '4 kHz', '8 kHz', '16 kHz'] as const

export function StageEditor({ stage, title, apply, disabled }: Props) {
  if ('Mute' in stage) return <div className="stage-editor">{title && <strong>{t("静音")}</strong>}
    <ButtonToggle label={t("静音输出")} checked={stage.Mute.muted} disabled={disabled} onChange={muted => void apply({ Mute: { muted } })} />
  </div>
  if ('ChannelBalance' in stage) return <BalanceEditor value={stage.ChannelBalance} {...{ title, apply, disabled }} />
  if ('GraphicEq' in stage) return <div className="stage-editor">{title && <strong>{t("十段均衡")}</strong>}
    {bands.map((label, i) => <ValueControl key={label} {...db(label, -18, 18)} disabled={disabled} value={stage.GraphicEq.gains_db[i]}
      commit={v => {
        const gains_db: BandGains = [...stage.GraphicEq.gains_db]
        gains_db[i] = v
        return apply({ GraphicEq: { gains_db } })
      }} />)}
  </div>
  const kind = Object.keys(stage)[0] as keyof StageSpec
  const values: Record<string, number> = Object.values(stage)[0]
  const spec = specs[kind]
  return <div className="stage-editor">{title && <strong>{t(spec.title)}</strong>}
    {Object.entries<Range>(spec.fields).map(([key, range]) => {
      const pct = range.unit === '%'
      const value = pct ? Number((values[key] * 100).toFixed(4)) : values[key]
      return <ValueControl key={`${kind}.${key}`} {...range} label={t(range.label)} value={value} disabled={disabled}
        commit={v => apply({ [kind]: { ...values, [key]: pct ? v / 100 : v } } as ScalarStage)} />
    })}
  </div>
}
