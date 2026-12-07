import { nodeName } from './displayNames'
import { t } from './i18n'
import { useState } from 'react'
import { ArrowDown, Unplug, X } from 'lucide-react'
import type { Commit } from './engine'
import { channelName, ink, wireKey, type Selected } from './graph'
import { RateField } from './RateField'
import type { CanvasNode, Profile, Status, Telemetry } from './protocol'

export function Inspector({ profile: p, selection, select, commit, disabled }: {
  profile: Profile; state: Status; telemetry: Telemetry | null; selection: NonNullable<Selected>; select: (next: Selected) => void; commit: Commit; disabled: boolean
}) {
  const wire = selection.kind === 'wire' ? p.wires.find(w => wireKey(w) === selection.id) : null
  return <aside className="inspector floating-inspector" aria-label={t("检查器")}><div className="inspect-bar"><span>{wire ? t("接线") : t("方案设置")}</span><button aria-label={t("关闭检查器")} className="icon-button" onClick={() => select(null)}><X size={15} /></button></div><div className="inspector-scroll">
    {wire ? <><div className="wire-path">{[wire.from, wire.to].map((port, i) => { const tile = p.nodes.find(n => n.id === port.node)!; return <div key={i}>{i > 0 && <ArrowDown size={14} />}<strong><i className="status-dot" style={{ background: ink(tile) }} />{nodeName(tile)}</strong><small>{i === 0 ? t("输出") : t("输入")} · {channelName(tile, port.channel)}</small></div> })}</div>
      <button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'wire.disconnect', id: p.id, ...wire }).then(s => { if (s) select(null) })}><Unplug size={14} />{t("断开接线")}</button></>
      : <ProfileRate profile={p} disabled={disabled} commit={commit} />}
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
