import { pluginName } from './displayNames'
import { t } from './i18n'
import { useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Boxes, Folder, FolderOpen, Plus, RefreshCw, Search, X } from 'lucide-react'
import { Notice, ProfilePicker } from './controls'
import { activeProfile, messageOf, type Commit } from './engine'
import { useLibrary } from './library'
import { newNode } from './Inspector'
import { nodeCategories, processingSlotsFull } from './graph'
import type { Plugin, Status } from './protocol'

export const pluginFormats = { vst3: 'VST3', clap: 'CLAP', au: 'Audio Unit', extension: '第三方扩展' } as const
export type PluginKind = keyof typeof pluginFormats
export function Plugins({ state, commit, disabled, inserted, report, kind, side }: { state: Status; commit: Commit; disabled: boolean; inserted: (profile: number, node: string) => void; report: (s: string) => void; kind: PluginKind; side: boolean }) {
  const [search, setSearch] = useState('')
  const [path, setPath] = useState('')
  const { library, error, busy, load } = useLibrary(true)
  const p = activeProfile(state)
  const list = library?.entries.filter(i => (i.kind === kind || kind === 'extension' && i.kind === 'node') && [i.name, i.vendor, i.kind === 'node' ? nodeCategories[i.category] : ''].join(' ').toLowerCase().includes(search.trim().toLowerCase())) ?? []
  const buses = p.nodes.filter(n => n.kind === 'bus')
  const hasBus = buses.length === 1 && buses[0].id === 'bus'
  const add = async (item: Plugin) => { const next = await commit(item.kind === 'node' ? { op: 'plugin.add', id: p.id, plugin_id: item.id } : { op: 'effect.add', id: p.id, plugin_id: item.id, insert_before_bus: hasBus }); if (next) { const n = newNode(p, next); if (n) inserted(p.id, n.id) } }
  return <section id="plugin-panel" className="standard-page" role={side ? 'region' : 'tabpanel'} aria-label={side ? t(pluginFormats[kind]) : undefined} aria-labelledby={side ? undefined : `plugin-tab-${kind}`}><div className="plugin-toolbar">
      <label className="search-input"><Search size={14} /><input type="search" aria-label={t("检索插件")} placeholder={t("检索插件")} value={search} onChange={e => setSearch(e.target.value)} /></label>
      <button className="button" disabled={disabled || busy} onClick={() => void load('plugins.scan')}><RefreshCw size={14} className={busy ? 'spin' : ''} />{t("重新扫描")}</button>
      <label className="target-profile">{t("添加至方案")}<ProfilePicker state={state} label={t("目标方案")} disabled={disabled} select={id => void commit({ op: 'profile.select', id })} /></label></div>
    {error && <Notice message={error} />}
    <div className="group-list plugin-library">{list.map(item => <div key={item.id} className="group-row"><Boxes className="row-glyph" size={17} /><div className="row-title"><strong>{pluginName(item)}</strong><small title={item.bundle ?? undefined}>{item.kind === 'node' ? t("{value} · 节点扩展", { value: t(nodeCategories[item.category]) }) : item.vendor ?? (kind === 'extension' ? t("本地效果扩展") : item.class_id ? t("VST3 效果") : t("已发现文件"))}{item.class_id ? ` · ${item.class_id}` : ''}</small></div>
      {item.discovery === 'bundle' ? <button className="button" disabled={disabled || busy || !item.can_probe} title={t("读取此插件提供的效果类别")} onClick={() => void load('plugins.probe', item.id)}>{t("读取类别…")}</button> : <button className="button" disabled={disabled || !item.can_insert || (item.kind === 'node' ? p.nodes.filter(n => n.kind === 'plugin').length >= 64 : processingSlotsFull(p))} onClick={() => void add(item)}><Plus size={14} />{item.kind !== 'node' && hasBus ? t("插入总线前") : t("添加至画布")}</button>}</div>)}
      {!list.length && <div className="empty-state"><Boxes size={23} /><strong>{busy ? t("正在扫描…") : search ? t("没有匹配的插件") : kind === 'extension' ? t("扩展目录里没有可用的节点或效果") : t("没有发现 {value} 效果", { value: t(pluginFormats[kind]) })}</strong></div>}</div>
    {library?.errors.map((e,i) => <Notice key={i} message={e} />)}
    {kind !== 'au' && (kind !== 'extension' ? <details className="directory-section" open><summary>{t("扫描目录")}</summary><div className="group-list">{library?.default_paths.map(s => <div className="path-item" key={s}><Folder size={14} /><span>{s}</span><small>{t("默认")}</small></div>)}{state.plugin_paths.map(s => <div className="path-item" key={s}><Folder size={14} /><span>{s}</span><button className="icon-button" disabled={busy || disabled} title={t("移除目录")} aria-label={t("移除目录 {s}", { s })} onClick={async () => { if (await commit({ op: 'plugins.path.remove', path: s })) void load('plugins.scan') }}><X size={14} /></button></div>)}
      <form className="path-add" onSubmit={async e => { e.preventDefault(); if (await commit({ op: 'plugins.path.add', path: path.trim() })) { setPath(''); void load('plugins.scan') } }}><input aria-label={t("自定义插件目录")} placeholder={t("自定义插件目录的完整路径")} value={path} onChange={e => setPath(e.target.value)} /><button className="button" disabled={busy || disabled || !path.trim()}><Plus size={14} />{t("添加目录")}</button></form></div></details>
      : <div className="extension-line"><div className="row-title"><strong>{t("扩展目录")}</strong><small>{state.extensions_dir}</small></div><button className="button" disabled={disabled} onClick={() => void invoke('open_extensions').catch(e => report(messageOf(e)))}><FolderOpen size={14} />{t("打开扩展目录")}</button></div>)}
  </section>
}
