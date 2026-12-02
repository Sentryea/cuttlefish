import { useEffect, useState } from 'react'
import { AppWindow, AudioLines, Check, Headphones, Mic, Plus, RefreshCw, SlidersHorizontal, Waypoints } from 'lucide-react'
import { Dialog, Notice } from './controls'
import { messageOf, request, type Commit, type Edit } from './engine'
import { newNode } from './Inspector'
import { useLibrary } from './library'
import type { IODevices, Profile } from './protocol'

export function AddNode({ profile, commit, disabled, close, added }: { profile: Profile; commit: Commit; disabled: boolean; close: () => void; added: (id: string) => void }) {
  const [tab, setTab] = useState<'source' | 'app' | 'monitor' | 'effect'>('source')
  const [io, setIO] = useState<IODevices | null>(null)
  const [attempt, refresh] = useState(0)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(true)
  const plugins = useLibrary(tab === 'effect')
  useEffect(() => {
    let active = true
    setLoading(true)
    void request({ op: 'io.list' }).then(v => { if (active) { setIO(v); setError('') } }).catch(e => { if (active) setError(messageOf(e)) }).finally(() => { if (active) setLoading(false) })
    return () => { active = false }
  }, [attempt])
  const id = profile.id
  const add = async (edit: Edit) => { const state = await commit(edit); if (state) { const n = newNode(profile, state); if (n) added(n.id); close() } }
  const row = (key: string, name: string, detail: string, Icon: typeof Mic, edit: Edit, exists = false, blocked = false) => <button key={key} className="pick-row" disabled={disabled || exists || blocked} onClick={() => void add(edit)}><Icon size={16} /><span><strong>{name}</strong><small>{detail}</small></span>{exists ? <Check size={15} /> : <Plus size={15} />}</button>
  const tabs = [['source','音频输入'], ['app','应用音频'], ['effect','效果'], ['monitor','实体监听']] as const
  return <Dialog title="添加节点" close={close}><div className="dialog-tools"><div className="segmented">{tabs.map(([v,label]) => <button key={v} aria-pressed={tab === v} className={v === tab ? 'active' : ''} onClick={() => setTab(v)}>{label}</button>)}</div>
    <button className="icon-button" title="刷新可用节点" aria-label="刷新可用节点" disabled={tab === 'effect' ? plugins.busy : loading} onClick={() => tab === 'effect' ? void plugins.load('plugins.scan') : refresh(n => n + 1)}><RefreshCw size={15} /></button></div>
    {error && tab !== 'effect' && <Notice message={error} />}{plugins.error && tab === 'effect' && <Notice message={plugins.error} />}
    <div className="pick-list">
      {tab === 'source' && <>{row('pass', 'Pass-Thru', profile.device_id === null ? '请先在方案设置中绑定虚拟设备' : '虚拟设备播放', Waypoints, { op: 'source.add', id, source_kind: 'passthru' }, profile.nodes.some(n => n.kind === 'source' && n.source_kind === 'passthru'), profile.device_id === null)}
        {io?.inputs.map(d => row(d.id, d.name, `${d.channels} 通道 · ${d.sample_rate / 1000} kHz`, Mic, { op: 'source.add', id, source_kind: 'device', uid: d.id }, profile.nodes.some(n => n.kind === 'source' && n.source_kind === 'device' && n.uid === d.id)))}</>}
      {tab === 'app' && io?.applications.map(a => row(a.id, a.name, '应用音频', AppWindow, { op: 'source.add', id, source_kind: 'application', uid: a.id }, profile.nodes.some(n => n.kind === 'source' && n.source_kind === 'application' && n.uid === a.id)))}
      {tab === 'monitor' && io?.outputs.map(d => row(d.id, d.name, `${d.channels} 通道 · ${d.sample_rate / 1000} kHz`, Headphones, { op: 'monitor.add', id, uid: d.id }, profile.nodes.some(n => n.kind === 'monitor' && n.uid === d.id)))}
      {tab === 'effect' && plugins.library?.entries.filter(p => p.can_insert).map(p => row(p.id, p.name, p.kind === 'builtin' ? '内建效果' : p.kind === 'vst3' ? 'VST3' : '效果扩展', p.kind === 'builtin' ? SlidersHorizontal : AudioLines, { op: 'effect.add', id, plugin_id: p.id, insert_before_bus: true }, false, profile.nodes.filter(n => n.kind === 'effect').length >= 32))}
      {tab === 'effect' && !plugins.library?.entries.some(p => p.can_insert) && <p>{plugins.busy ? '正在读取效果…' : '没有可插入的效果。'}</p>}
      {tab !== 'effect' && loading && <p>正在读取音频端点…</p>}
      {tab === 'app' && io && !io.applications.length && <p>没有正在播放的应用。应用音频需要 macOS 14.4 或更新版本。</p>}
      {tab === 'monitor' && io && !io.outputs.length && <p>没有连接的播放设备。</p>}
    </div><div className="dialog-actions"><button className="button" onClick={close}>关闭</button></div></Dialog>
}
