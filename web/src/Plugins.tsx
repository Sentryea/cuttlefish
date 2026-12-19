import { pluginName } from './displayNames'
import { t } from './i18n'
import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Activity, AppWindow, Boxes, CircuitBoard, Cpu, Disc3, Folder, FolderOpen, Plus, Puzzle, Radio, RefreshCw, RotateCcw, Search, SlidersHorizontal, Sparkles, X, type LucideIcon } from 'lucide-react'
import { Notice, ProfilePicker, Toggle } from './controls'
import { activeProfile, desktop, messageOf, request, type Commit } from './engine'
import { useLibrary } from './library'
import { newNode } from './Inspector'
import { nodeCategories, processingSlotsFull } from './graph'
import { isMac } from './platform'
import type { BuiltinModuleId, BuiltinModules, EngineSettings, Plugin, Status } from './protocol'

export const pluginFormats = { builtin: '内置模块', vst3: 'VST3', clap: 'CLAP', au: 'Audio Unit', extension: '第三方扩展' } as const
export type PluginKind = keyof typeof pluginFormats

interface BuiltinModuleMeta {
  id: BuiltinModuleId
  name: string
  detail: string
  impact: string
  icon: LucideIcon
  macOnly?: boolean
}

const builtinModules: BuiltinModuleMeta[] = [
  { id: 'virtual_devices', name: '系统虚拟端点发布', detail: '同步并管理 cuttlefish 系统虚拟音频设备（HAL / PortCls / UAC2 / PipeWire）。', impact: '关闭后停止后台驱动轮询并撤回本次会话的虚拟端点发布，适合仅使用实体声卡。', icon: CircuitBoard },
  { id: 'vst3_host', name: 'VST3 插件宿主', detail: '扫描系统及自定义目录的 VST3 插件并在混音线程加载原生处理。', impact: '关闭后跳过 VST3 目录扫描，方案中已有 VST3 节点自动旁通透传。', icon: Boxes },
  { id: 'clap_host', name: 'CLAP 插件宿主', detail: '扫描 CLAP 插件并通过原生宿主服务加载效果。', impact: '关闭后跳过 CLAP 目录扫描，方案中已有 CLAP 节点自动旁通透传。', icon: Cpu },
  { id: 'au_host', name: 'Audio Unit 宿主', detail: '在 macOS 上枚举并加载系统注册的 AUv2 音频效果。', impact: '关闭后不再启动 AU 探测子进程，方案中已有 AU 节点自动旁通透传。', icon: SlidersHorizontal, macOnly: true },
  { id: 'local_extensions', name: '本地声明式扩展', detail: '扫描扩展目录中的 .srfx.ron 效果链和 .srnode.ron 节点扩展。', impact: '关闭后跳过扩展目录扫描，已有声明式效果扩展自动旁通透传。', icon: Puzzle },
  { id: 'builtin_effects', name: '内建 DSP 效果包', detail: '提供压缩器、限制器、均衡器、降噪、混响等 15 种本地效果。', impact: '关闭后从节点库隐藏内建效果，方案中已有内建效果自动旁通透传。', icon: SlidersHorizontal },
  { id: 'analyzers', name: '信号分析器', detail: '提供电平表、LUFS 响度计、波形示波器和频谱分析仪节点。', impact: '关闭后停用分析计算与 FFT 频谱开销，已有分析节点暂停观测。', icon: Activity },
  { id: 'media', name: '音频文件与录音（FFmpeg）', detail: '支持音频文件播放、多格式录音输出和 FFmpeg 能力检测。', impact: '关闭后不再调用 ffmpeg/ffprobe 探测，已有媒体节点暂不打开流。', icon: Disc3 },
  { id: 'network', name: 'UDP 网络音频', detail: '支持局域网 PCM / Opus UDP 音频接收与发送节点。', impact: '关闭后不绑定网络端口，方案中已有网络节点暂不打开流。', icon: Radio },
  { id: 'capture', name: '系统与应用音频捕获', detail: '捕获系统混音与逐应用音频，并启用应用混音侧栏。', impact: '关闭后停止应用会话枚举和图标读取，已有系统/应用节点暂不打开流。', icon: AppWindow },
  { id: 'voice_changer', name: 'RVC 实时变声（Sidecar）', detail: '通过独立 Python Sidecar 进程执行本地 RVC 实时变声并返回音频流。', impact: '关闭后不再启动 Sidecar 子进程，方案中已有 RVC 节点自动旁通透传。', icon: Sparkles },
]

export function Plugins({ state, commit, disabled, inserted, report, kind, side, onSettingsChanged }: {
  state: Status; commit: Commit; disabled: boolean; inserted: (profile: number, node: string) => void; report: (s: string) => void; kind: PluginKind; side: boolean; onSettingsChanged?: () => void
}) {
  const [search, setSearch] = useState('')
  const [path, setPath] = useState('')
  const [engineSettings, setEngineSettings] = useState<EngineSettings | null>(null)
  const [settingsBusy, setSettingsBusy] = useState(false)
  const { library, error, busy, load } = useLibrary(kind !== 'builtin')
  const p = activeProfile(state)
  useEffect(() => {
    if (disabled && !engineSettings) return
    let active = true
    void request({ op: 'settings.status' }).then(next => { if (active) setEngineSettings(next) }).catch(() => {})
    return () => { active = false }
  }, [kind, state.extensions_dir])
  const modules: BuiltinModules = engineSettings?.modules ?? state.modules ?? {
    virtual_devices: true, vst3_host: true, clap_host: true, au_host: true, local_extensions: true,
    builtin_effects: true, analyzers: true, media: true, network: true, capture: true, voice_changer: true,
  }
  const toggleModule = async (module: BuiltinModuleId, enabled: boolean) => {
    setSettingsBusy(true)
    try {
      const next = await request({ op: 'modules.configure', module, enabled })
      setEngineSettings(next)
      onSettingsChanged?.()
      if (kind !== 'builtin') void load('plugins.list')
    } catch (err) {
      report(messageOf(err))
    } finally {
      setSettingsBusy(false)
    }
  }
  const pickExtensionsDir = async () => {
    if (!desktop) return
    setSettingsBusy(true)
    try {
      const selected = await invoke<string | null>('choose_directory', { kind: 'extensions', directory: engineSettings?.extensions_dir ?? state.extensions_dir })
      if (!selected) return
      const next = await request({ op: 'settings.configure', extensions_dir: selected })
      setEngineSettings(next)
      onSettingsChanged?.()
      void load('plugins.list')
    } catch (err) {
      report(messageOf(err))
    } finally {
      setSettingsBusy(false)
    }
  }
  const resetExtensionsDir = async () => {
    setSettingsBusy(true)
    try {
      const next = await request({ op: 'settings.configure', extensions_dir: null })
      setEngineSettings(next)
      onSettingsChanged?.()
      void load('plugins.list')
    } catch (err) {
      report(messageOf(err))
    } finally {
      setSettingsBusy(false)
    }
  }
  const pickPluginPath = async () => {
    if (!desktop) return
    try {
      const selected = await invoke<string | null>('choose_directory', { kind: 'plugins' })
      if (!selected) return
      if (await commit({ op: 'plugins.path.add', path: selected })) void load('plugins.scan')
    } catch (err) {
      report(messageOf(err))
    }
  }
  if (kind === 'builtin') {
    const term = search.trim().toLowerCase()
    const visibleModules = builtinModules.filter(item => (!item.macOnly || isMac) && [item.name, t(item.name), item.detail, t(item.detail), item.impact, t(item.impact), item.id].join(' ').toLowerCase().includes(term))
    const activeCount = builtinModules.filter(item => (!item.macOnly || isMac) && modules[item.id]).length
    const totalCount = builtinModules.filter(item => !item.macOnly || isMac).length
    return <section id="plugin-panel" className="standard-page" role={side ? 'region' : 'tabpanel'} aria-label={side ? t(pluginFormats[kind]) : undefined} aria-labelledby={side ? undefined : `plugin-tab-${kind}`}>
      <div className="plugin-toolbar">
        <label className="search-input"><Search size={14} /><input type="search" aria-label={t("检索内置模块")} placeholder={t("检索内置模块")} value={search} onChange={e => setSearch(e.target.value)} /></label>
        <span className="list-summary">{t("已启用 {active} / {total} 个内置模块", { active: activeCount, total: totalCount })}</span>
      </div>
      <p className="settings-help">{t("关闭不需要的系统功能可跳过后台扫描、减少轮询与常驻占用。方案中已有节点和接线会保留，并在重新启用后恢复。")}</p>
      {engineSettings?.error && <Notice message={engineSettings.error} />}
      <div className="group-list plugin-library">{visibleModules.map(item => {
        const Icon = item.icon
        const on = modules[item.id]
        return <div key={item.id} className="group-row builtin-module-row">
          <span className="row-icon"><Icon size={17} /></span>
          <div className="row-title"><strong>{t(item.name)}</strong><small>{t(item.detail)}</small><small className="module-impact">{t(item.impact)}</small></div>
          <div className="module-toggle"><span className={`status-label ${on ? 'running' : ''}`}><i className="status-dot" />{on ? t("已启用") : t("已停用")}</span>
            <Toggle label={t("启用{name}", { name: t(item.name) })} checked={on} disabled={disabled || settingsBusy} onChange={checked => void toggleModule(item.id, checked)} /></div>
        </div>
      })}
      {!visibleModules.length && <div className="empty-state"><Boxes size={23} /><strong>{t("没有匹配的内置模块")}</strong></div>}</div>
    </section>
  }
  const hostModuleId: BuiltinModuleId = kind === 'vst3' ? 'vst3_host' : kind === 'clap' ? 'clap_host' : kind === 'au' ? 'au_host' : 'local_extensions'
  const moduleEnabled = modules[hostModuleId]
  const list = library?.entries.filter(i => (i.kind === kind || kind === 'extension' && i.kind === 'node') && [i.name, i.vendor, i.kind === 'node' ? nodeCategories[i.category] : ''].join(' ').toLowerCase().includes(search.trim().toLowerCase())) ?? []
  const buses = p.nodes.filter(n => n.kind === 'bus')
  const hasBus = buses.length === 1 && buses[0].id === 'bus'
  const add = async (item: Plugin) => { const next = await commit(item.kind === 'node' ? { op: 'plugin.add', id: p.id, plugin_id: item.id } : { op: 'effect.add', id: p.id, plugin_id: item.id, insert_before_bus: hasBus }); if (next) { const n = newNode(p, next); if (n) inserted(p.id, n.id) } }
  return <section id="plugin-panel" className="standard-page" role={side ? 'region' : 'tabpanel'} aria-label={side ? t(pluginFormats[kind]) : undefined} aria-labelledby={side ? undefined : `plugin-tab-${kind}`}><div className="plugin-toolbar">
      <label className="search-input"><Search size={14} /><input type="search" aria-label={t("检索插件")} placeholder={t("检索插件")} value={search} onChange={e => setSearch(e.target.value)} /></label>
      <button className="button" disabled={disabled || busy || !moduleEnabled} onClick={() => void load('plugins.scan')}><RefreshCw size={14} className={busy ? 'spin' : ''} />{t("重新扫描")}</button>
      <label className="target-profile">{t("添加至方案")}<ProfilePicker state={state} label={t("目标方案")} disabled={disabled} select={id => void commit({ op: 'profile.select', id })} /></label></div>
    {!moduleEnabled && <div className="connection-warning" role="status"><span>{t("{name}模块当前已停用，已跳过后台扫描与加载。", { name: t(pluginFormats[kind]) })}</span><button className="button" disabled={disabled || settingsBusy} onClick={() => void toggleModule(hostModuleId, true)}>{t("重新启用")}</button></div>}
    {error && <Notice message={error} />}
    <div className="group-list plugin-library">{list.map(item => <div key={item.id} className="group-row"><Boxes className="row-glyph" size={17} /><div className="row-title"><strong>{pluginName(item)}</strong><small title={item.bundle ?? undefined}>{item.kind === 'node' ? t("{value} · 节点扩展", { value: t(nodeCategories[item.category]) }) : item.vendor ?? (kind === 'extension' ? t("本地效果扩展") : item.class_id ? t("VST3 效果") : t("已发现文件"))}{item.class_id ? ` · ${item.class_id}` : ''}</small></div>
      {item.discovery === 'bundle' ? <button className="button" disabled={disabled || busy || !item.can_probe} title={t("读取此插件提供的效果类别")} onClick={() => void load('plugins.probe', item.id)}>{t("读取类别…")}</button> : <button className="button" disabled={disabled || !item.can_insert || (item.kind === 'node' ? p.nodes.filter(n => n.kind === 'plugin').length >= 64 : processingSlotsFull(p))} onClick={() => void add(item)}><Plus size={14} />{item.kind !== 'node' && hasBus ? t("插入总线前") : t("添加至画布")}</button>}</div>)}
      {!list.length && <div className="empty-state"><Boxes size={23} /><strong>{!moduleEnabled ? t("模块已停用") : busy ? t("正在扫描…") : search ? t("没有匹配的插件") : kind === 'extension' ? t("扩展目录里没有可用的节点或效果") : t("没有发现 {value} 效果", { value: t(pluginFormats[kind]) })}</strong></div>}</div>
    {library?.errors.map((e,i) => <Notice key={i} message={e} />)}
    {kind !== 'au' && (kind !== 'extension' ? <details className="directory-section" open><summary>{t("扫描目录")}</summary><div className="group-list">{library?.default_paths.map(s => <div className="path-item" key={s}><Folder size={14} /><span>{s}</span><small>{t("默认")}</small></div>)}{state.plugin_paths.map(s => <div className="path-item" key={s}><Folder size={14} /><span>{s}</span><button className="icon-button" disabled={busy || disabled} title={t("移除目录")} aria-label={t("移除目录 {s}", { s })} onClick={async () => { if (await commit({ op: 'plugins.path.remove', path: s })) void load('plugins.scan') }}><X size={14} /></button></div>)}
      <form className="path-add" onSubmit={async e => { e.preventDefault(); if (await commit({ op: 'plugins.path.add', path: path.trim() })) { setPath(''); void load('plugins.scan') } }}><input aria-label={t("自定义插件目录")} placeholder={t("自定义插件目录的完整路径")} value={path} onChange={e => setPath(e.target.value)} />{desktop && <button type="button" className="button" disabled={busy || disabled} onClick={() => void pickPluginPath()}>{t("选择…")}</button>}<button className="button" disabled={busy || disabled || !path.trim()}><Plus size={14} />{t("添加目录")}</button></form></div></details>
      : <div className="extension-line"><div className="row-title"><strong>{t("扩展目录")}</strong><small>{engineSettings?.extensions_dir ?? state.extensions_dir}</small></div>
        <div className="setting-actions">{desktop && <button className="button" disabled={disabled || settingsBusy} onClick={() => void pickExtensionsDir()}>{t("更改…")}</button>}
          {engineSettings?.custom_extensions_dir && <button className="icon-button" title={t("恢复默认扩展目录")} aria-label={t("恢复默认扩展目录")} disabled={disabled || settingsBusy} onClick={() => void resetExtensionsDir()}><RotateCcw size={14} /></button>}
          <button className="button" disabled={disabled} onClick={() => void invoke('open_extensions').catch(e => report(messageOf(e)))}><FolderOpen size={14} />{t("打开扩展目录")}</button></div></div>)}
  </section>
}
