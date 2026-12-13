import { nodeName } from './displayNames'
import { t } from './i18n'
import { useState } from 'react'
import { ArrowDown, Unplug, X } from 'lucide-react'
import type { Commit } from './engine'
import { asioDirection, channelName, ink, wireKey, type Selected } from './graph'
import { RateField } from './RateField'
import { ChoiceSelect } from './ChoiceSelect'
import type { CanvasNode, Profile, Status, Telemetry } from './protocol'

export function Inspector({ profile: p, telemetry, selection, select, commit, disabled }: {
  profile: Profile; state: Status; telemetry: Telemetry | null; selection: NonNullable<Selected>; select: (next: Selected) => void; commit: Commit; disabled: boolean
}) {
  const wire = selection.kind === 'wire' ? p.wires.find(w => wireKey(w) === selection.id) : null
  return <aside className="inspector floating-inspector" aria-label={t("检查器")}><div className="inspect-bar"><span>{wire ? t("接线") : t("方案设置")}</span><button aria-label={t("关闭检查器")} className="icon-button" onClick={() => select(null)}><X size={15} /></button></div><div className="inspector-scroll">
    {wire ? <><div className="wire-path">{[wire.from, wire.to].map((port, i) => {
      const tile = p.nodes.find(n => n.id === port.node)!
      const direction = asioDirection(tile)
      const name = channelName(tile, port.channel, telemetry?.streams.find(stream => stream.node === tile.id))
      const label = direction === 'input' ? t("ASIO 输入 · 从驱动采集") : direction === 'output' ? t("ASIO 输出 · 向驱动播放") : i === 0 ? t("输出") : t("输入")
      return <div key={i}>{i > 0 && <ArrowDown size={14} />}<strong><i className="status-dot" style={{ background: ink(tile) }} />{nodeName(tile)}</strong><small title={`${label} · ${name}`}>{label} · {name}</small></div>
    })}</div>
      <button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'wire.disconnect', id: p.id, ...wire }).then(s => { if (s) select(null) })}><Unplug size={14} />{t("断开接线")}</button></>
      : <><ProfileRate profile={p} disabled={disabled} commit={commit} />
        {p.clock_outputs && <ProfileClock profile={p} telemetry={telemetry} disabled={disabled} commit={commit} />}</>}
  </div></aside>
}
export function newNode(before: Profile, after: Status): CanvasNode | undefined {
  return after.profiles.find(p => p.id === before.id)?.nodes.find(n => !before.nodes.some(old => old.id === n.id))
}

function ProfileRate({ profile: p, disabled, commit }: { profile: Profile; disabled: boolean; commit: Commit }) {
  const [draft, setDraft] = useState<string | null>(null)
  if (p.sample_rate === undefined) return null
  return <><RateField label={t("方案采样率 · Hz")} min={44100} max={192000} rates={[44100,48000,88200,96000,176400,192000]}
    disabled={disabled || p.enabled} value={draft ?? String(p.sample_rate)} onChange={setDraft} onCommit={text => {
      setDraft(null)
      const rate = Number(text)
      if (Number.isInteger(rate) && rate >= 44100 && rate <= 192000 && rate !== p.sample_rate) void commit({ op: 'profile.rate', id: p.id, sample_rate: rate })
    }} />
    {p.enabled && <p className="help-text">{t("停止方案后可调整采样率。")}</p>}</>
}

function ProfileClock({ profile: p, telemetry, disabled, commit }: {
  profile: Profile; telemetry: Telemetry | null; disabled: boolean; commit: Commit
}) {
  const selected = p.output_clock ?? ''
  const outputs = p.clock_outputs ?? []
  const options = [{ value: '', label: t("自动") }, ...outputs.map(output => ({ value: output.uid, label: output.name }))]
  if (selected && !outputs.some(output => output.uid === selected)) {
    options.push({ value: selected, label: t("已选输出不在方案中") })
  }
  return <section className="node-section"><label className="form-field">{t("主输出时钟")}
    <ChoiceSelect<string> label={t("主输出时钟")} value={selected} disabled={disabled || p.enabled}
      options={options} onChange={uid => void commit({ op: 'profile.clock', id: p.id, uid: uid || null })} />
  </label>
    <p className="help-text">{t("选定输出为混音定节奏；设备不可用时自动回退。")}</p>
    {p.enabled && selected && <p className="help-text">{telemetry?.output_clock_active ? t("正在跟随主输出") : t("主输出尚未就绪，使用自动时钟")}</p>}
    {p.enabled && <p className="help-text">{t("停止方案后可调整主输出时钟。")}</p>}
  </section>
}
