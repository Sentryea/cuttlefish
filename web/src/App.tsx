import { message as localizeMessage } from './messages'
import { t, useLanguage } from './i18n'
import { invoke } from '@tauri-apps/api/core'
import { useEffect, useReducer, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from 'react'
import { listen } from '@tauri-apps/api/event'
import { Activity, AudioLines, Box, Boxes, ChevronDown, ChevronRight, ChevronUp, CircuitBoard, Component, PanelLeft, PanelTop, Puzzle, Radio, Settings, SlidersHorizontal, Waypoints } from 'lucide-react'
import { useAppearance } from './appearance'
import { initializePreferences } from './preferences'
import { AppContextMenu } from './AppContextMenu'
import { clipboard } from './clipboard'
import { Dialog, EditError, Notice } from './controls'
import { activeProfile, desktop, useEngine } from './engine'
import { useDesktop } from './desktop'
import { isMac, isWindows } from './platform'
import { WindowControls } from './WindowControls'
import { Profiles, type CanvasMemory } from './Profiles'
import type { Selected } from './graph'
import { Devices } from './Devices'
import { Plugins, pluginFormats, type PluginKind } from './Plugins'
import { useNavigationMotion } from './navigationMotion'
import { Statistics } from './Statistics'
import { Cuttlefish, type EngineMode } from './Cuttlefish'
import { useRecordingShortcuts } from './RecordingShortcuts'
import { SettingsPage, SettingsSections, SettingsSearch, settingsSections, type SettingsKind } from './Settings'
import './styles.css'

const pages = [ ['profiles','方案',Waypoints], ['devices','虚拟设备',CircuitBoard], ['plugins','插件',Boxes], ['stats','统计',Activity] ] as const
type Page = typeof pages[number][0] | 'settings'
export default function App() {
  const { locale, language } = useLanguage()
  const e = useEngine()
  useEffect(() => {
    if (desktop) void invoke('set_desktop_language', { language: locale }).catch(error => e.setIssue(String(error)))
  }, [locale, e.setIssue])
  const lifecycle = useDesktop(e.disconnected, e.setIssue)
  const shortcuts = useRecordingShortcuts(lifecycle.preview, e.setIssue)
  const appearance = useAppearance()
  useEffect(() => initializePreferences(appearance.prefs, language, e.setIssue), [e.setIssue])
  const { root: shell, side } = useNavigationMotion(appearance.side, appearance.reduced)
  const [page, setPage] = useState<Page>(() => appearance.prefs.launchPage === 'devices' || appearance.prefs.launchPage === 'stats' ? appearance.prefs.launchPage : 'profiles')
  const [pluginKind, setPluginKind] = useState<PluginKind>('builtin')
  const [pluginsExpanded, setPluginsExpanded] = useState(false)
  const [profileView, setProfileView] = useState<'canvas' | 'list'>(() => appearance.prefs.launchPage === 'profiles' ? 'list' : 'canvas')
  const [settingsKind, setSettingsKind] = useState<SettingsKind>('general')
  const [settingsExpanded, setSettingsExpanded] = useState(false)
  const [settingsQuery, setSettingsQuery] = useState('')
  const memory = useRef(new Map<number,CanvasMemory>())
  const resize = useRef<{ pointerId: number; startX: number; startWidth: number } | null>(null)
  const [,redraw] = useReducer(v => v + 1, 0)
  const profile = e.state && activeProfile(e.state)
  function view(id: number) { if (!memory.current.has(id)) memory.current.set(id, { selected: null }); return memory.current.get(id)! }
  const choose = (id: number, selected: Selected) => { view(id).selected = selected; redraw() }
  const nav = (p: Page) => { setPage(p); e.setIssue('') }
  useEffect(() => {
    const openSettings = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.shiftKey || event.altKey || event.code !== 'Comma' || document.querySelector('dialog[open]')) return
      event.preventDefault(); setPage('settings'); setSettingsExpanded(true)
    }
    window.addEventListener('keydown', openSettings)
    let active = true
    const attached = desktop ? listen<SettingsKind>('cuttlefish://settings-requested', event => {
      if (!active || !Object.hasOwn(settingsSections, event.payload)) return
      setPage('settings'); setSettingsExpanded(true); setSettingsKind(event.payload); setSettingsQuery('')
    }) : null
    return () => { active = false; window.removeEventListener('keydown', openSettings); if (attached) void attached.then(unlisten => unlisten()).catch(() => {}) }
  }, [])
  const disabled = e.busy || lifecycle.preview || !!e.disconnected || e.connecting
  const [, title, PageIcon] = page === 'settings' ? ['settings', t("设置"), Settings] as const : pages.find(([id]) => id === page)!
  const selectSettings = (kind: SettingsKind) => { setSettingsKind(kind); setSettingsQuery(''); nav('settings') }
  const settings = <div className="settings-navigation">
    {side && <div id="settings-sections-side" className="nav-disclosure" data-expanded={settingsExpanded} inert={!settingsExpanded} aria-hidden={!settingsExpanded}><div className="nav-disclosure-inner"><SettingsSections side kind={settingsKind} selected={page === 'settings'} select={selectSettings} /></div></div>}
    <button data-layout-motion="settings" className={`settings-button ${page === 'settings' ? 'current' : ''}`} aria-label={t("设置")} title={t("设置")} aria-current={page === 'settings' ? 'page' : undefined} aria-expanded={side ? settingsExpanded : undefined} aria-controls={side ? 'settings-sections-side' : undefined} onClick={() => { setSettingsExpanded(side && page === 'settings' ? !settingsExpanded : true); nav('settings') }}><Settings size={16} /><span>{t("设置")}</span>{side && <ChevronUp size={13} className="nav-chevron" />}</button></div>
  const running = e.state?.profiles.filter(p => p.enabled).length ?? 0
  const mode: EngineMode = e.connecting ? 'connecting' : e.disconnected ? 'disconnected' : lifecycle.preview ? 'preview' : !e.state ? 'connecting' : running ? 'running' : 'idle'
  const peak = mode === 'running' && profile?.enabled && e.telemetry?.profile_id === profile.id && !appearance.reduced ? e.telemetry.bus.reduce((max, level) => Math.max(max, level.peak), 0) : undefined
  const statusText = { connecting: t("正在连接"), disconnected: t("引擎未连接"), preview: t("只读预览"), idle: t("引擎空闲"), running: t('{count} 个方案运行中', { count: running }) }[mode]
  const status = <div data-layout-motion="engine-status" className="engine-line" role="status" data-mode={mode} title={e.state && (mode === 'idle' || mode === 'running') ? `PID ${e.state.pid}` : undefined}><i className="status-dot" /><span>{statusText}</span></div>
  const minimumSideWidth = isMac ? 156 : 76
  const sideWidth = Math.max(minimumSideWidth, appearance.prefs.sideWidth)
  const beginResize = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!side) return
    resize.current = { pointerId: event.pointerId, startX: event.clientX, startWidth: sideWidth }
    event.currentTarget.setPointerCapture(event.pointerId)
    document.body.dataset.resizing = 'true'
  }
  const moveResize = (event: ReactPointerEvent<HTMLDivElement>) => {
    const active = resize.current
    if (active?.pointerId === event.pointerId) appearance.setSideWidth(Math.max(minimumSideWidth, active.startWidth + event.clientX - active.startX))
  }
  const endResize = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (resize.current?.pointerId !== event.pointerId) return
    resize.current = null
    document.body.dataset.resizing = 'false'
    event.currentTarget.releasePointerCapture(event.pointerId)
  }
  const shellStyle = { '--side': `${sideWidth}px` } as CSSProperties
  const selectPlugin = (kind: PluginKind) => { setPluginKind(kind); nav('plugins') }
  const windowsChrome = desktop && isWindows && !lifecycle.preview
  return <AppContextMenu onSettings={() => { setPage('settings'); setSettingsExpanded(true) }} report={e.setIssue} clipboard={clipboard}><div ref={shell} className={`shell ${side ? 'side-layout' : 'top-layout'} ${isMac ? 'mac' : ''} ${windowsChrome ? 'windows-chrome' : ''} ${lifecycle.preview ? 'preview' : ''}`} data-page={page} style={shellStyle}>
    <div className="sidebar-surface" aria-hidden="true" />
    <div className="brand-bar" data-tauri-drag-region><button data-layout-motion="layout-toggle" className="icon-button" aria-label={t("切换导航布局")} title={side ? t("使用顶部导航") : t("使用侧栏导航")} onClick={() => appearance.change({ layout: side ? 'top' : 'side' })}>{side ? <PanelLeft size={16} /> : <PanelTop size={16} />}</button><div data-layout-motion="brand" className="brand" data-tauri-drag-region><Cuttlefish mode={mode} peak={peak} /><strong>cuttlefish</strong></div></div>
    <nav className="navigation" data-tauri-drag-region aria-label={t("主导航")}>{pages.map(([id,label,Icon]) => {
      const item = <button key={id} data-layout-motion={`nav-${id}`} className={`nav-item ${id === page ? 'current' : ''}`} aria-current={id === page ? 'page' : undefined} aria-expanded={id === 'plugins' && side ? pluginsExpanded : undefined} aria-controls={id === 'plugins' && side ? 'plugin-sections-side' : undefined} onClick={() => { if (id === 'plugins') setPluginsExpanded(side && page === 'plugins' ? !pluginsExpanded : true); nav(id) }}><Icon size={16} /><span>{t(label)}</span>{id === 'plugins' && side && <ChevronDown size={13} className="nav-chevron" />}</button>
      return id === 'plugins' ? <div className="nav-group" key={id}>{item}{side && <div id="plugin-sections-side" className="nav-disclosure" data-expanded={pluginsExpanded} inert={!pluginsExpanded} aria-hidden={!pluginsExpanded}><div className="nav-disclosure-inner"><PluginSections side kind={pluginKind} selected={page === 'plugins'} select={selectPlugin} /></div></div>}</div> : item
    })}</nav>
    <div className="side-foot" data-tauri-drag-region={windowsChrome && !side ? 'true' : undefined}>{settings}{status}</div>
    <div className="sidebar-resizer" role="separator" aria-label={t("调整侧栏宽度")} aria-orientation="vertical" aria-valuemin={minimumSideWidth} aria-valuemax={340} aria-valuenow={sideWidth} tabIndex={side ? 0 : -1}
      onPointerDown={beginResize} onPointerMove={moveResize} onPointerUp={endResize} onPointerCancel={endResize} onKeyDown={event => { if (event.key === 'ArrowLeft') appearance.setSideWidth(Math.max(minimumSideWidth, sideWidth - 10)); if (event.key === 'ArrowRight') appearance.setSideWidth(Math.min(340, sideWidth + 10)) }} />
    {side ? <header className="titlebar" data-tauri-drag-region><div className="breadcrumb" data-tauri-drag-region><PageIcon size={14} aria-hidden="true" /><h1>{t(title)}</h1>{page === 'plugins' && <><ChevronRight size={12} /><span>{t(pluginFormats[pluginKind])}</span></>}{page === 'settings' && <><ChevronRight size={12} /><span>{settingsQuery.trim() ? t("搜索结果") : t(settingsSections[settingsKind].label)}</span></>}</div>{page === 'settings' && <SettingsSearch query={settingsQuery} change={setSettingsQuery} />}</header>
      : page === 'plugins' && <div className="plugin-subbar"><PluginSections side={false} kind={pluginKind} selected select={selectPlugin} /></div>}
    {windowsChrome && <WindowControls report={e.setIssue} />}
    {!side && page === 'settings' && <div className="plugin-subbar settings-subbar"><SettingsSections side={false} kind={settingsKind} selected select={selectSettings} /><SettingsSearch query={settingsQuery} change={setSettingsQuery} /></div>}
    <main data-layout-motion="content" className="main-content"><EditError.Provider value={e.issue}>
      {e.disconnected && e.state && <div className="connection-warning" role="alert"><span>{localizeMessage(e.disconnected)}</span><button className="button" disabled={e.connecting} onClick={() => void e.reconnect()}>{t("重新连接")}</button></div>}
      {e.issue && <Notice message={e.issue} close={() => e.setIssue('')} />}
      {page === 'settings' ? <SettingsPage appearance={appearance} shortcuts={shortcuts} kind={settingsKind} query={settingsQuery} state={e.state} disabled={disabled} preview={lifecycle.preview} disconnected={e.disconnected} commit={e.commit} restored={() => { memory.current.clear(); setProfileView('list') }} onSettingsChanged={() => void e.refreshState()} /> : !e.state || !profile ? <div className="connection-screen"><Radio size={25} /><h1>{e.disconnected ? t("未连接到本机引擎") : t("正在连接引擎…")}</h1>{e.disconnected && <p>{localizeMessage(e.disconnected)}</p>}{desktop && e.disconnected && <button className="button" disabled={e.connecting} onClick={() => void e.reconnect()}>{t("重新连接")}</button>}</div>
        : page === 'profiles' ? <Profiles key={`${e.state.pid}:${profile.id}`} state={e.state} profile={profile} telemetry={e.telemetry} commit={e.commit} disabled={disabled} stale={!!e.disconnected} reduced={appearance.reduced} memory={view(profile.id)} choose={s => choose(profile.id,s)} view={profileView} openList={() => setProfileView('list')} openCanvas={() => setProfileView('canvas')} catalogCollapsed={appearance.prefs.catalogCollapsed} toggleCatalog={() => appearance.change({ catalogCollapsed: !appearance.prefs.catalogCollapsed })} onPreviewFit={lifecycle.preview ? lifecycle.canvasReady : undefined} onPreviewError={lifecycle.captureFailed} />
        : page === 'devices' ? <Devices state={e.state} telemetry={e.telemetry} commit={e.commit} disabled={disabled} />
        : page === 'plugins' ? <Plugins state={e.state} kind={pluginKind} side={side} disabled={disabled} commit={e.commit} report={e.setIssue} onSettingsChanged={() => void e.refreshState()} inserted={(id,node) => { choose(id,{ kind: 'node', id: node }); view(id).viewport = undefined; setProfileView('canvas'); nav('profiles') }} />
        : <Statistics key={profile.id} state={e.state} telemetry={e.telemetry} commit={e.commit} disabled={disabled} />}
    </EditError.Provider></main>
    {lifecycle.quit && <Dialog title={t("停止音频并退出？")} close={lifecycle.cancel} locked={lifecycle.stopping}>
      {lifecycle.quit.profiles.some(p => p.enabled) && <><p>{t("以下方案的路由和监听将停止。")}</p><ul className="running-list">{lifecycle.quit.profiles.filter(p => p.enabled).map(p => <li key={p.id}><i className="status-dot live" />{p.name}</li>)}</ul></>}
      {lifecycle.quitError && <Notice message={lifecycle.quitError} />}
      <div className="dialog-actions">{lifecycle.quitError && <button className="button first" disabled={lifecycle.stopping} onClick={() => { lifecycle.cancel(); void e.reconnect() }}>{t("重新连接")}</button>}
        <button className="button" disabled={lifecycle.stopping} autoFocus onClick={lifecycle.cancel}>{t("取消")}</button><button className="button danger" disabled={lifecycle.stopping || !lifecycle.canConfirm} onClick={lifecycle.confirm}>{lifecycle.stopping ? t("正在释放设备…") : t("停止并退出")}</button></div>
    </Dialog>}
  </div></AppContextMenu>
}
const pluginIcons = { builtin: SlidersHorizontal, vst3: Box, clap: Component, au: AudioLines, extension: Puzzle }
function PluginSections({ side, kind, selected, select }: { side: boolean; kind: PluginKind; selected: boolean; select: (kind: PluginKind) => void }) {
  const kinds = (Object.keys(pluginFormats) as PluginKind[]).filter(v => v !== 'au' || isMac)
  return <div className={side ? 'plugin-sections' : 'plugin-sections segmented'} role={side ? 'group' : 'tablist'} aria-label={t("插件分类")} onKeyDown={event => {
    if (side || !['ArrowLeft','ArrowRight','Home','End'].includes(event.key)) return
    event.preventDefault()
    const index = kinds.indexOf(kind)
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? kinds.length - 1 : (index + (event.key === 'ArrowRight' ? 1 : -1) + kinds.length) % kinds.length
    select(kinds[next]); event.currentTarget.querySelectorAll<HTMLButtonElement>('[role=tab]')[next]?.focus()
  }}>{kinds.map(v => { const Icon = pluginIcons[v]; return <button key={v} id={side ? undefined : `plugin-tab-${v}`} data-layout-motion={`plugin-${v}`} className={`plugin-section-button ${selected && kind === v ? 'active' : ''}`} role={side ? undefined : 'tab'} aria-current={side && selected && kind === v ? 'page' : undefined} aria-selected={side ? undefined : kind === v} aria-controls={side ? undefined : 'plugin-panel'} tabIndex={side || kind === v ? 0 : -1} onClick={() => select(v)}>{side && <Icon size={14} />}<span>{t(pluginFormats[v])}</span></button> })}</div>
}
