import { useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Boxes, Folder, FolderOpen, Plus, RefreshCw, Search, X } from 'lucide-react'
import { Notice, ProfilePicker } from './controls'
import { activeProfile, messageOf, type Commit } from './engine'
import { useLibrary } from './library'
import { newNode } from './Inspector'
import type { Plugin, Status } from './protocol'

export function Plugins({ state, commit, disabled, inserted, report }: { state: Status; commit: Commit; disabled: boolean; inserted: (profile: number, node: string) => void; report: (s: string) => void }) {
  const [kind, setKind] = useState<'vst3' | 'extension'>('vst3')
  const [search, setSearch] = useState('')
  const [path, setPath] = useState('')
  const { library, error, busy, load } = useLibrary(true)
  const p = activeProfile(state)
  const list = library?.entries.filter(i => i.kind === kind && (i.name + ' ' + (i.vendor ?? '')).toLowerCase().includes(search.trim().toLowerCase())) ?? []
  const add = async (item: Plugin) => { const next = await commit({ op: 'effect.add', id: p.id, plugin_id: item.id, insert_before_bus: true }); if (next) { const n = newNode(p, next); if (n) inserted(p.id, n.id) } }
  return <section className="standard-page"><div className="page-title"><h1>插件</h1><button className="button" disabled={disabled || busy} onClick={() => void load('plugins.scan')}><RefreshCw size={14} className={busy ? 'spin' : ''} />重新扫描</button></div>
    <div className="plugin-toolbar"><div className="segmented">{(['vst3','extension'] as const).map(v => <button key={v} aria-pressed={kind === v} className={v === kind ? 'active' : ''} onClick={() => setKind(v)}>{v === 'vst3' ? 'VST3' : '第三方扩展'}</button>)}</div>
      <label className="search-input"><Search size={14} /><input type="search" aria-label="检索插件" placeholder="检索插件" value={search} onChange={e => setSearch(e.target.value)} /></label>
      <label className="target-profile">添加至方案 <ProfilePicker state={state} label="目标方案" disabled={disabled} select={id => void commit({ op: 'profile.select', id })} /></label></div>
    {error && <Notice message={error} />}
    <div className="group-list plugin-library">{list.map(item => <div key={item.id} className="group-row"><Boxes className="row-glyph" size={17} /><div className="row-title"><strong>{item.name}</strong><small title={item.bundle ?? undefined}>{item.vendor ?? (kind === 'extension' ? '本地效果扩展' : item.class_id ? 'VST3 效果' : '已发现文件')}{item.class_id ? ` · ${item.class_id}` : ''}</small></div>
      {item.discovery === 'bundle' ? <button className="button" disabled={disabled || busy || !item.can_probe} title="读取此 VST3 文件提供的效果类别" onClick={() => void load('plugins.probe', item.id)}>读取类别…</button> : <button className="button" disabled={disabled || !item.can_insert || p.nodes.filter(n => n.kind === 'effect').length >= 32} onClick={() => void add(item)}><Plus size={14} />插入总线前</button>}</div>)}
      {!list.length && <div className="empty-state"><Boxes size={23} /><strong>{busy ? '正在扫描…' : search ? '没有匹配的插件' : kind === 'vst3' ? '没有发现 VST3 效果' : '扩展目录里没有可用的效果'}</strong></div>}</div>
    {library?.errors.map((e,i) => <Notice key={i} message={e} />)}
    {kind === 'vst3' ? <details className="directory-section" open><summary>扫描目录</summary><div className="group-list">{library?.default_paths.map(s => <div className="path-item" key={s}><Folder size={14} /><span>{s}</span><small>默认</small></div>)}{state.plugin_paths.map(s => <div className="path-item" key={s}><Folder size={14} /><span>{s}</span><button className="icon-button" disabled={busy || disabled} title="移除目录" aria-label={`移除目录 ${s}`} onClick={async () => { if (await commit({ op: 'plugins.path.remove', path: s })) void load('plugins.scan') }}><X size={14} /></button></div>)}
      <form className="path-add" onSubmit={async e => { e.preventDefault(); if (await commit({ op: 'plugins.path.add', path: path.trim() })) { setPath(''); void load('plugins.scan') } }}><input aria-label="自定义 VST3 目录" placeholder="自定义 VST3 目录的完整路径" value={path} onChange={e => setPath(e.target.value)} /><button className="button" disabled={busy || disabled || !path.trim()}><Plus size={14} />添加目录</button></form></div></details>
      : <div className="extension-line"><div className="row-title"><strong>扩展目录</strong><small>{state.extensions_dir}</small></div><button className="button" disabled={disabled} onClick={() => void invoke('open_extensions').catch(e => report(messageOf(e)))}><FolderOpen size={14} />打开扩展目录</button></div>}
  </section>
}
