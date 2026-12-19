import { t } from './i18n'
import { useCallback, useEffect, useId, useRef, useState } from 'react'
import { ArrowLeft, ChevronRight, Ellipsis, PanelRightClose, PanelRightOpen, Play, Plus, Settings2, Square, Waypoints } from 'lucide-react'
import type { Viewport } from '@xyflow/react'
import { Dialog, Menu, StatusLabel } from './controls'
import { Patchbay, type CanvasFocus } from './Patchbay'
import { Inspector } from './Inspector'
import { AddNode } from './AddNode'
import { normalizeSelection, wireKey, type Selected } from './graph'
import type { AudioApplications, IODevices, Profile, Status, Telemetry } from './protocol'
import { messageOf, request, type Commit } from './engine'
import { CreateProfile } from './CreateProfile'
import { RuntimeMetrics } from './RuntimeMetrics'
import { ApplicationMixer } from './ApplicationMixer'
import { isWindows, screenshot } from './platform'

export interface CanvasMemory { selected: Selected; viewport?: Viewport }
export function Profiles({ state, profile: p, telemetry, commit, disabled, stale, reduced, memory, choose, view, openList, openCanvas, catalogCollapsed, toggleCatalog, onPreviewFit, onPreviewError }: {
  state: Status; profile: Profile; telemetry: Telemetry | null; commit: Commit; disabled: boolean; stale: boolean; reduced: boolean;
  memory: CanvasMemory; choose: (next: Selected) => void
  view: 'canvas' | 'list'; openList: () => void; openCanvas: () => void
  catalogCollapsed: boolean; toggleCatalog: () => void
  onPreviewFit?: () => void; onPreviewError: (error: unknown) => void
}) {
  const [dialog, setDialog] = useState<'rename' | 'save' | 'remove' | null>(null)
  const [name, setName] = useState('')
  const [io, setIO] = useState<IODevices | null>(null)
  const [loading, setLoading] = useState(true)
  const [ioError, setIOError] = useState('')
  const [ioAttempt, refreshIO] = useState(0)
  const [highlightedPath, setHighlightedPath] = useState<string[] | null>(null)
  const catalogId = useId()
  useEffect(() => {
    if (view !== 'canvas') return
    let active = true
    setLoading(true)
    void request({ op: 'io.list' }).then(next => { if (active) { setIO(next); setIOError('') } }).catch(error => { if (active) setIOError(messageOf(error)) }).finally(() => { if (active) setLoading(false) })
    return () => { active = false }
  }, [ioAttempt, view])
  const controls = useRef<CanvasFocus | null>(null)
  const updateApplications = useCallback((next: AudioApplications) => {
    setIO(current => current ? { ...current, ...next } : current)
  }, [])
  function added(id: string, reveal: boolean) {
    choose({ kind: 'node', id })
    if (reveal) controls.current?.reveal(id)
  }
  const selected = memory.selected
  const selection: Selected = !selected ? null
    : selected.kind === 'profile' ? selected
    : selected.kind === 'node' ? (p.nodes.some(n => n.id === selected.id) ? selected : null)
    : selected.kind === 'wire' ? (p.wires.some(w => wireKey(w) === selected.id) ? selected : null)
    : normalizeSelection(
        selected.nodes.filter(id => p.nodes.some(n => n.id === id)),
        selected.wires.filter(id => p.wires.some(w => wireKey(w) === id)),
      )
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (view !== 'canvas' || !(event.metaKey || event.ctrlKey) || event.altKey || document.querySelector('dialog[open]')) return
      if (event.target instanceof Element && event.target.closest('input, textarea, [role=combobox], [role=listbox], [contenteditable=true]')) return
      const operation = event.key.toLowerCase() === 'z' ? event.shiftKey ? 'history.redo' : 'history.undo' : null
      if (!operation || disabled || (operation === 'history.undo' ? !state.history?.can_undo : !state.history?.can_redo)) return
      event.preventDefault()
      void commit({ op: operation, id: p.id }).then(next => { if (next) choose(null) })
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [choose, commit, disabled, state.history, view, p.id])
  const restore = (op: 'history.undo' | 'history.redo') => void commit({ op, id: p.id }).then(next => { if (next) choose(null) })
  const canvas = <div className="workspace"><div className="canvas-wrap">
    <div className="canvas-header"><div className="canvas-identity">
      <button className="canvas-back" title={t("返回方案列表")} aria-label={t("返回方案列表")} onClick={openList}><ArrowLeft size={16} /></button>
      <strong title={p.name}>{p.name}</strong><StatusLabel running={p.enabled} stale={stale} /></div>
      <div className="canvas-actions">
        {p.enabled && <RuntimeMetrics profile={p} telemetry={telemetry} stale={stale} onHighlightPath={setHighlightedPath} />}
      <div className="canvas-tools" role="group" aria-label={t("画布工具")}>
        <button className={`button transport ${p.enabled ? '' : 'primary'}`} disabled={disabled} title={p.enabled ? t("停止方案") : t("运行方案")} aria-label={p.enabled ? t("停止方案") : t("运行方案")} onClick={() => void commit({ op: p.enabled ? 'profile.stop' : 'profile.start', id: p.id })}>{p.enabled ? <Square size={11} /> : <Play size={13} />}<span>{p.enabled ? t("停止") : t("运行")}</span></button>
        <button className={`icon-button ${selection?.kind === 'profile' ? 'on' : ''}`} title={t("方案设置")} aria-label={t("方案设置")} aria-pressed={selection?.kind === 'profile'} onClick={() => choose(selection?.kind === 'profile' ? null : { kind: 'profile' })}><Settings2 size={16} /></button>
        <Menu label={t("更多方案操作")} icon={<Ellipsis size={17} />}>{close => <>
          <button disabled={disabled || !state.history?.can_undo} onClick={() => { close(); restore('history.undo') }}>{t("撤销")}</button>
          <button disabled={disabled || !state.history?.can_redo} onClick={() => { close(); restore('history.redo') }}>{t("重做")}</button>
          <button disabled={disabled} onClick={() => { close(); void commit({ op: 'canvas.reset', id: p.id }).then(s => { if (s) requestAnimationFrame(() => controls.current?.fit()) }) }}>{t("自动布局")}</button>
          <hr /><button disabled={disabled} onClick={() => { close(); setName(p.name); setDialog('rename') }}>{t("重命名")}</button>
          <button disabled={disabled || state.profiles.length >= 64} onClick={() => { close(); void commit({ op: 'profile.duplicate', id: p.id }) }}>{t("复制当前方案")}</button>
          <button disabled={disabled || !state.presets} onClick={() => { close(); setName(p.name); setDialog('save') }}>{t("保存为预设…")}</button>
          <button className="danger-text" disabled={disabled || state.profiles.length <= 1} onClick={() => { close(); setDialog('remove') }}>{t("删除方案…")}</button>
        </>}</Menu></div></div></div><Patchbay state={state} io={io} profile={p} telemetry={telemetry} disabled={disabled} selected={selection} select={choose} commit={commit} reduced={reduced}
      highlightedPath={highlightedPath}
      initialView={memory.viewport} remember={v => { memory.viewport = v }} controls={controls} revision={state.revision} onPreviewFit={onPreviewFit} onPreviewError={onPreviewError} />
      {selection && selection.kind !== 'node' && selection.kind !== 'multi' && <Inspector key={selection.kind === 'profile' ? 'profile' : selection.id} profile={p} state={state} telemetry={telemetry} selection={selection} select={choose} commit={commit} disabled={disabled} />}
      <button className="catalog-toggle" aria-label={catalogCollapsed ? t("展开节点库") : t("收起节点库")} title={catalogCollapsed ? t("展开节点库") : t("收起节点库")} aria-expanded={!catalogCollapsed} aria-controls={catalogId} onClick={toggleCatalog}>
        {catalogCollapsed ? <PanelRightOpen size={17} /> : <PanelRightClose size={17} />}
      </button></div>
      <AddNode profile={p} modules={state.modules} io={io} loading={loading} error={ioError} refresh={() => refreshIO(n => n + 1)} commit={commit} disabled={disabled} collapsed={catalogCollapsed} contentId={catalogId}
        dropPosition={point => controls.current?.dropPosition(point)} added={added}
        renderMixer={isWindows && !screenshot && (state.modules?.capture ?? true) ? visible => <ApplicationMixer key={p.id} visible={visible} profile={p} telemetry={telemetry}
          commit={commit} disabled={disabled} onApplications={updateApplications} added={added} /> : undefined} /></div>
  const content = view === 'list' ? <ProfileList state={state} active={p.id} disabled={disabled} stale={stale} commit={commit} open={openCanvas} /> : canvas
  return <section className={`profile-page ${view === 'list' ? 'profile-list-page' : 'profile-canvas-page'}`}>{content}
    {dialog === 'remove' && <Dialog title={t("删除「{name}」？", { name: p.name })} close={() => setDialog(null)}><p>{t("此方案和接线将删除，虚拟设备会保留。")}</p><div className="dialog-actions"><button className="button" autoFocus onClick={() => setDialog(null)}>{t("取消")}</button><button className="button danger" disabled={disabled} onClick={() => void commit({ op: 'profile.delete', id: p.id }).then(s => { if (s) setDialog(null) })}>{t("删除方案")}</button></div></Dialog>}
    {(dialog === 'rename' || dialog === 'save') && <Dialog title={dialog === 'save' ? t("保存方案预设") : t("重命名方案")} close={() => setDialog(null)}><form onSubmit={e => { e.preventDefault(); void commit({ op: dialog === 'save' ? 'preset.save' : 'profile.rename', id: p.id, name: name.trim() }).then(s => { if (s) setDialog(null) }) }}><input aria-label={dialog === 'save' ? t("预设名称") : t("方案名称")} autoFocus required maxLength={64} value={name} onChange={e => setName(e.target.value)} /><div className="dialog-actions"><button type="button" className="button" onClick={() => setDialog(null)}>{t("取消")}</button><button className="button primary" disabled={disabled || !name.trim()}>{dialog === 'save' ? t("保存预设") : t("保存名称")}</button></div></form></Dialog>}
  </section>
}

function ProfileList({ state, active, disabled, stale, commit, open }: { state: Status; active: number; disabled: boolean; stale: boolean; commit: Commit; open: () => void }) {
  const [creating, setCreating] = useState(false)
  const select = async (id: number) => {
    if (id === active || await commit({ op: 'profile.select', id })) open()
  }
  return <div className="profile-list-content"><div className="profile-list-actions"><span className="list-summary">{t('{count} 个方案', { count: state.profiles.length })}</span><button className="button primary" disabled={disabled || state.profiles.length >= 64} onClick={() => setCreating(true)}><Plus size={15} />{t("新建方案")}</button></div>
    <div className="profile-list group-list">{state.profiles.map(profile => { return <div key={profile.id} className={`profile-row ${profile.id === active ? 'current' : ''}`}>
      <button className="profile-row-open" aria-label={t("打开方案「{name}」", { name: profile.name })} aria-current={profile.id === active || undefined} disabled={disabled && profile.id !== active} onClick={() => void select(profile.id)}>
        <span className="profile-row-icon"><Waypoints size={18} /></span><span className="row-title"><strong title={profile.name}>{profile.name}</strong><small>{t('{count} 个节点', { count: profile.nodes.length }) + ' · ' + t('{count} 条接线', { count: profile.wires.length })}</small></span><ChevronRight size={15} className="row-glyph" />
      </button>
      <label className="profile-row-switch toggle-row" title={`${profile.enabled ? t("停止") : t("运行")}「${profile.name}」`}>
        <StatusLabel running={profile.enabled} stale={stale} /><input type="checkbox" role="switch" aria-label={t("运行「{name}」", { name: profile.name })} checked={profile.enabled} disabled={disabled} onChange={e => void commit({ op: e.target.checked ? 'profile.start' : 'profile.stop', id: profile.id })} /><span className="toggle" aria-hidden="true" />
      </label>
    </div> })}</div>
    {creating && <CreateProfile state={state} commit={commit} disabled={disabled} close={() => setCreating(false)} created={open} />}
  </div>
}
