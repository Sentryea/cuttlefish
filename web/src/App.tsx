import { useReducer, useRef, useState } from 'react'
import { Activity, Boxes, ChevronRight, CircuitBoard, Layers2, PanelLeft, PanelTop, Radio, Settings, Waypoints } from 'lucide-react'
import { palette, useAppearance, type Appearance } from './appearance'
import { Dialog, EditError, Notice, Toggle } from './controls'
import { activeProfile, desktop, useEngine } from './engine'
import { useDesktop } from './desktop'
import { isMac } from './platform'
import { Profiles, type CanvasMemory } from './Profiles'
import type { Selected } from './graph'
import { Devices } from './Devices'
import { Plugins } from './Plugins'
import { Statistics } from './Statistics'
import { Cuttlefish, type EngineMode } from './Cuttlefish'
import './styles.css'

const pages = [ ['profiles','方案',Waypoints], ['devices','虚拟设备',CircuitBoard], ['plugins','插件',Boxes], ['stats','统计',Activity] ] as const
type Page = typeof pages[number][0] | 'settings'
export default function App() {
  const e = useEngine()
  const lifecycle = useDesktop(e.disconnected, e.setIssue)
  const appearance = useAppearance()
  const [page, setPage] = useState<Page>('profiles')
  const [last, setLast] = useState<Page>('profiles')
  const memory = useRef(new Map<number,CanvasMemory>())
  const [,redraw] = useReducer(v => v + 1, 0)
  const profile = e.state && activeProfile(e.state)
  function view(id: number) { if (!memory.current.has(id)) memory.current.set(id, { selected: null }); return memory.current.get(id)! }
  const choose = (id: number, selected: Selected) => { view(id).selected = selected; redraw() }
  const nav = (p: Page) => { if (p === 'settings' && page !== p) setLast(page); setPage(p); e.setIssue('') }
  const disabled = e.busy || lifecycle.preview || !!e.disconnected || e.connecting
  const title = page === 'settings' ? '设置' : pages.find(([id]) => id === page)![1]
  const settings = <button className={`settings-button ${page === 'settings' ? 'current' : ''}`} aria-label="设置" title="设置" aria-current={page === 'settings' ? 'page' : undefined} onClick={() => nav(page === 'settings' ? last : 'settings')}><Settings size={16} /><span>设置</span></button>
  const running = e.state?.profiles.filter(p => p.enabled).length ?? 0
  const mode: EngineMode = e.connecting ? 'connecting' : e.disconnected ? 'disconnected' : lifecycle.preview ? 'preview' : !e.state ? 'connecting' : running ? 'running' : 'idle'
  const peak = mode === 'running' && profile?.enabled && e.telemetry?.profile_id === profile.id && !appearance.reduced ? e.telemetry.bus.reduce((max, level) => Math.max(max, level.peak), 0) : undefined
  const statusText = { connecting: '正在连接', disconnected: '引擎未连接', preview: '只读预览', idle: '引擎空闲', running: `${running} 个方案运行中` }[mode]
  const status = <div className="engine-line" role="status" data-mode={mode} title={e.state && (mode === 'idle' || mode === 'running') ? `PID ${e.state.pid}` : undefined}><i className="status-dot" /><span>{statusText}</span></div>
  return <div className={`shell ${appearance.side ? 'side-layout' : 'top-layout'} ${isMac ? 'mac' : ''} ${lifecycle.preview ? 'preview' : ''}`}>
    <div className="brand-bar" data-tauri-drag-region><button className="icon-button" aria-label="切换导航布局" title={appearance.side ? '使用顶部导航' : '使用侧栏导航'} onClick={() => appearance.change({ layout: appearance.side ? 'top' : 'side' })}>{appearance.side ? <PanelLeft size={16} /> : <PanelTop size={16} />}</button><div className="brand" data-tauri-drag-region><Cuttlefish mode={mode} peak={peak} /><strong>cuttlefish</strong></div></div>
    <nav className="navigation" data-tauri-drag-region aria-label="主导航">{pages.map(([id,label,Icon]) => <button key={id} className={`nav-item ${id === page ? 'current' : ''}`} aria-current={id === page ? 'page' : undefined} onClick={() => nav(id)}><Icon size={16} /><span>{label}</span></button>)}</nav>
    <div className="side-foot">{settings}{status}</div>
    <header className="titlebar" data-tauri-drag-region><div className="breadcrumb" data-tauri-drag-region><Layers2 size={14} /><span>工作区</span><ChevronRight size={12} /><strong>{title}</strong></div></header>
    <main className="main-content"><EditError.Provider value={e.issue}>
      {e.disconnected && e.state && <div className="connection-warning" role="alert"><span>{e.disconnected}</span><button className="button" disabled={e.connecting} onClick={() => void e.reconnect()}>重新连接</button></div>}
      {e.issue && <Notice message={e.issue} close={() => e.setIssue('')} />}
      {page === 'settings' ? <SettingsPage appearance={appearance} /> : !e.state || !profile ? <div className="connection-screen"><Radio size={25} /><h1>{e.disconnected ? '未连接到本机引擎' : '正在连接引擎…'}</h1>{e.disconnected && <p>{e.disconnected}</p>}{desktop && e.disconnected && <button className="button" disabled={e.connecting} onClick={() => void e.reconnect()}>重新连接</button>}</div>
        : page === 'profiles' ? <Profiles key={`${e.state.pid}:${profile.id}`} state={e.state} profile={profile} telemetry={e.telemetry} commit={e.commit} disabled={disabled} stale={!!e.disconnected} reduced={appearance.reduced} memory={view(profile.id)} choose={s => choose(profile.id,s)} onPreviewFit={lifecycle.preview ? lifecycle.canvasReady : undefined} onPreviewError={lifecycle.captureFailed} />
        : page === 'devices' ? <Devices state={e.state} telemetry={e.telemetry} commit={e.commit} disabled={disabled} />
        : page === 'plugins' ? <Plugins state={e.state} disabled={disabled} commit={e.commit} report={e.setIssue} inserted={(id,node) => { choose(id,{ kind: 'node', id: node }); view(id).viewport = undefined; nav('profiles') }} />
        : <Statistics key={profile.id} state={e.state} telemetry={e.telemetry} commit={e.commit} disabled={disabled} />}
    </EditError.Provider></main>
    {lifecycle.quit && <Dialog title="停止音频并退出？" close={lifecycle.cancel} locked={lifecycle.stopping}>
      {lifecycle.quit.profiles.some(p => p.enabled) && <><p>以下方案的路由和监听将停止。</p><ul className="running-list">{lifecycle.quit.profiles.filter(p => p.enabled).map(p => <li key={p.id}><i className="status-dot live" />{p.name}</li>)}</ul></>}
      {lifecycle.quitError && <Notice message={lifecycle.quitError} />}
      <div className="dialog-actions">{lifecycle.quitError && <button className="button first" disabled={lifecycle.stopping} onClick={() => { lifecycle.cancel(); void e.reconnect() }}>重新连接</button>}
        <button className="button" disabled={lifecycle.stopping} autoFocus onClick={lifecycle.cancel}>取消</button><button className="button danger" disabled={lifecycle.stopping || !lifecycle.canConfirm} onClick={lifecycle.confirm}>{lifecycle.stopping ? '正在释放设备…' : '停止并退出'}</button></div>
    </Dialog>}
  </div>
}
function SettingsPage({ appearance: { prefs, change } }: { appearance: ReturnType<typeof useAppearance> }) {
  return <section className="standard-page"><div className="page-title"><h1>设置</h1></div><div className="settings-list group-list"><div className="setting-row"><span>外观</span><div className="segmented">{([['system','跟随系统'],['light','浅色'],['dark','深色']] as const).map(([v,label]) => <button aria-pressed={prefs.theme === v} className={prefs.theme === v ? 'active' : ''} key={v} onClick={() => change({ theme:v })}>{label}</button>)}</div></div>
    <div className="setting-row"><span>强调色</span><div className="swatches">{Object.entries(palette).map(([id,[label,color]]) => <button className={`swatch ${prefs.accent === id ? 'active' : ''}`} key={id} title={label} aria-label={label} aria-pressed={prefs.accent === id} style={{ backgroundColor: color }} onClick={() => change({ accent: id as Appearance['accent'] })} />)}</div></div>
    <div className="setting-row"><span>导航位置</span><div className="segmented">{([['auto','按窗口宽度'],['side','侧栏'],['top','顶部']] as const).map(([v,label]) => <button key={v} aria-pressed={prefs.layout === v} className={prefs.layout === v ? 'active' : ''} onClick={() => change({ layout:v })}>{v === 'top' ? <PanelTop size={13} /> : v === 'side' ? <PanelLeft size={13} /> : null}{label}</button>)}</div></div>
    <div className="setting-row"><Toggle label="减弱动态效果" checked={prefs.reduced} onChange={reduced => change({ reduced })} /></div></div></section>
}
