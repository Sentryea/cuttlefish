import { t } from './i18n'
import { useEffect, useState } from 'react'
import { messageOf, request, type Commit } from './engine'
import { Notice, ButtonToggle, ValueControl } from './controls'
import type { CanvasNode, PluginParameter } from './protocol'

type PluginNode = Extract<CanvasNode, { kind: 'effect' }>
export function PluginParameters({ id, node, disabled, commit }: { id: number; node: PluginNode; disabled: boolean; commit: Commit }) {
  const [list, setList] = useState<PluginParameter[] | null>(null)
  const [error, setError] = useState('')
  const [filter, setFilter] = useState('')
  useEffect(() => {
    let current = true; let timer: ReturnType<typeof setTimeout>
    async function poll() {
      try {
        const response = await request({ op: 'effect.parameters', id, node: node.id })
        if (!current) return
        if (response.busy) { timer = setTimeout(poll, 140); return }
        setList(response.parameters.filter(p => !(p.flags & 16)))
      } catch (e) { if (current) setError(messageOf(e)) }
    }
    setError(''); setList(null); void poll()
    return () => { current = false; clearTimeout(timer) }
  }, [id, node.id, node.plugin_id])
  return <section className="node-section inspector-section"><h3>{t("插件参数")}</h3><div className="plugin-parameters">
    {error ? <Notice message={error} /> : list === null ? <p className="help-text">{t("正在读取插件参数…")}</p> : !list.length ? <p className="help-text">{t("此类别没有公开参数。")}</p> : <>
      {list.length > 8 && <input className="select" type="search" aria-label={t("筛选参数")} placeholder={t("筛选参数")} value={filter} onChange={e => setFilter(e.target.value)} />}
      {list.filter(p => p.title.toLowerCase().includes(filter.trim().toLowerCase())).map(p => {
        const value = node.parameters?.find(v => v.id === p.id)?.normalized ?? p.normalized_value
        const set = (normalized: number) => commit({ op: 'effect.parameter', id, node: node.id, parameter: p.id, normalized })
        if (p.flags & 2) return <div className="field-row" key={p.id}><span>{p.title}</span><span>{t("{plain_value} {units} · 只读初值", { plain_value: p.plain_value, units: p.units })}</span></div>
        return p.step_count === 1 ? <ButtonToggle key={p.id} label={p.title} checked={value >= 0.5} disabled={disabled} onChange={on => void set(on ? 1 : 0)} />
          : <ValueControl key={p.id} label={p.title} min={0} max={100} step={p.step_count > 0 ? 100 / p.step_count : 0.1} value={Number((value * 100).toFixed(3))} unit="%" disabled={disabled} commit={v => set(v / 100)} />
      })}</>}
  </div></section>
}
