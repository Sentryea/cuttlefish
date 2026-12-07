import { t } from './i18n'
import { useState } from 'react'
import { BookmarkPlus, Trash2 } from 'lucide-react'
import { Dialog } from './controls'
import { ChoiceSelect } from './ChoiceSelect'
import type { Commit } from './engine'
import type { CanvasNode, Status } from './protocol'

export function EffectPresets({ id, node, state, disabled, commit }: { id: number; node: Extract<CanvasNode, { kind: 'effect' }>; state: Status; disabled: boolean; commit: Commit }) {
  const [mode, setMode] = useState<'save'|'delete'|null>(null)
  const [name, setName] = useState('')
  const names = state.effect_presets?.filter(p => p.plugin_id === node.plugin_id).map(p => p.name) ?? []
  const target = { id, node: node.id }
  return <div className="effect-presets"><div className="preset-actions"><ChoiceSelect label={t("效果预设")} value={null} placeholder={t("应用预设…")} disabled={disabled}
    onChange={v => void commit(v === 'factory' ? { ...target, op: 'effect.preset.factory' } : { ...target, op: 'effect.preset.apply', name: v.slice(6) })}
    options={[{ value: 'factory', label: t("出厂设置") }, ...names.map(label => ({ value: `saved:${label}`, label }))]} />
    <button className="icon-button" aria-label={t("保存效果预设")} title={t("保存效果预设")} disabled={disabled} onClick={() => { setName(''); setMode('save') }}><BookmarkPlus size={15} /></button>
    {!!names.length && <button className="icon-button" aria-label={t("管理效果预设")} title={t("删除效果预设")} disabled={disabled} onClick={() => { setName(names[0]); setMode('delete') }}><Trash2 size={14} /></button>}</div>
    {mode && <Dialog title={mode === 'save' ? t("保存效果预设") : t("删除效果预设")} close={() => setMode(null)}><form onSubmit={async e => { e.preventDefault(); if (await commit({ ...target, op: mode === 'save' ? 'effect.preset.save' : 'effect.preset.delete', name: name.trim() })) setMode(null) }}>
      <label className="form-field">{mode === 'save' ? t("预设名称") : t("选择预设")}{mode === 'save' ? <input autoFocus value={name} maxLength={64} onChange={e => setName(e.target.value)} /> : <ChoiceSelect autoFocus label={t("选择预设")} value={name} onChange={setName} options={names.map(n => ({ value: n, label: n }))} />}</label>
      <p className="help-text">{mode === 'save' ? t("可在其他方案的「{name}」节点中使用。", { name: node.name }) : t("已经应用此预设的节点保留当前参数。")}</p>
      <div className="dialog-actions"><button type="button" className="button" onClick={() => setMode(null)}>{t("取消")}</button><button className={`button ${mode === 'save' ? 'primary' : 'danger'}`} disabled={disabled || !name.trim()}>{mode === 'save' ? t("保存") : t("删除")}</button></div></form></Dialog>}
  </div>
}
