import { pluginName } from './displayNames'
import { t } from './i18n'
import { message } from './messages'
import { useRef, useState, type PointerEvent, type ReactNode } from 'react'
import { Activity, AppWindow, ArrowLeft, AudioLines, Check, ChevronRight, CircleDot, Compass, FileAudio, Headphones, Mic, MonitorSpeaker, Music2, Plus, Radio, RefreshCw, Search, SlidersHorizontal, Sparkles, type LucideIcon } from 'lucide-react'
import { Notice } from './controls'
import { type Commit, type Edit } from './engine'
import { newNode } from './Inspector'
import { NetworkAdd } from './NetworkNodes'
import { MediaAdd } from './MediaAdd'
import { useLibrary } from './library'
import { nodeCategories, processingSlotsFull } from './graph'
import type { BuiltinModules, IODevices, Position, Profile } from './protocol'

const groups = [
  { key: 'inputs', label: '输入', en: 'Inputs', icon: Mic }, { key: 'outputs', label: '输出', en: 'Outputs', icon: Headphones },
  { key: 'monitors', label: '监测', en: 'Monitors', icon: Activity }, { key: 'network', label: '网络', en: 'Network', icon: Radio },
  { key: 'effects', label: '效果', en: 'Effects', icon: SlidersHorizontal },
] as const
type Group = typeof groups[number]['key']
type Setup = 'file' | 'record' | 'receive' | 'send'
export type AddEdit = Extract<Edit, { op: 'bus.add' | 'monitor.add' | 'source.add' | 'effect.add' | 'plugin.add' | 'recorder.add' | 'network.add' }>
type Entry = { group: Group; label: string; detail: string; icon: LucideIcon; edit?: AddEdit; setup?: Setup; exists?: boolean; unavailable?: boolean; reason?: string; search?: string }
const formats = { builtin: '内建效果', voice_changer: 'RVC Sidecar 变声', vst3: 'VST3', analyzer: '音频分析', extension: '效果扩展', clap: 'CLAP', au: 'Audio Unit' }

export function AddNode({ profile, modules, io, loading, error, refresh, commit, disabled, collapsed, contentId, dropPosition, added, renderMixer }: {
  profile: Profile; modules?: BuiltinModules; io: IODevices | null; loading: boolean; error: string; refresh: () => void; commit: Commit; disabled: boolean
  collapsed: boolean; contentId: string
  dropPosition: (point: Position) => Position | undefined; added: (id: string, reveal: boolean) => void
  renderMixer?: (visible: boolean) => ReactNode
}) {
  const [filter, setFilter] = useState('')
  const [setup, setSetup] = useState<{ type: Setup; name: string; position?: Position } | null>(null)
  const [ghost, setGhost] = useState<{ name: string; point: Position } | null>(null)
  const [mixer, setMixer] = useState(false)
  const sections = useRef<Partial<Record<Group, HTMLElement | null>>>({})
  const gesture = useRef<{ id: number; start: Position; moved: boolean } | null>(null)
  const suppressClick = useRef(false)
  const plugins = useLibrary(true)
  const id = profile.id
  const effectLimit = processingSlotsFull(profile)
  const pluginLimit = profile.nodes.filter(n => n.kind === 'plugin').length >= 64
  const appCaptureError = io?.application_capture_error ? message(io.application_capture_error) : undefined
  const appUnavailable = (loading && !io) || !!appCaptureError
  const captureOn = modules?.capture ?? true
  const mediaOn = modules?.media ?? true
  const networkOn = modules?.network ?? true
  const entries: Entry[] = [
    { group: 'inputs', label: t("音频输入"), detail: t("麦克风、声卡或虚拟设备"), icon: Mic, search: 'microphone mic input virtual Pass-Thru 虚拟设备输入', edit: { op: 'source.add', id, source_kind: 'device' } },
    ...(captureOn ? [
      { group: 'inputs' as const, label: t("系统音频"), detail: io && !io.system_capture ? t("此平台暂不支持系统捕获") : t("捕获系统播放的声音"), icon: MonitorSpeaker, search: 'system audio', edit: { op: 'source.add' as const, id, source_kind: 'system' as const }, unavailable: !io?.system_capture, exists: profile.nodes.some(n => n.kind === 'source' && n.source_kind === 'system') },
      { group: 'inputs' as const, label: t("应用音频"), detail: t("只接收所选应用"), icon: AppWindow, search: 'application', edit: { op: 'source.add' as const, id, source_kind: 'application' as const }, unavailable: appUnavailable, reason: appCaptureError },
    ] : []),
    ...(mediaOn ? [{ group: 'inputs' as const, label: t("音频文件"), detail: t("从本机文件播放"), icon: FileAudio, search: 'WAV FLAC MP3 file', setup: 'file' as const }] : []),
    { group: 'outputs', label: t("音频输出"), detail: t("扬声器、耳机或虚拟设备"), icon: Headphones, search: 'speaker headphones virtual output 虚拟设备输出', edit: { op: 'monitor.add', id } },
    ...(mediaOn ? [{ group: 'outputs' as const, label: t("录音文件"), detail: t("将接入的通道写入文件"), icon: CircleDot, search: 'recorder', setup: 'record' as const }] : []),
    { group: 'outputs', label: t("混音总线"), detail: t("汇合通道，可添加多条总线"), icon: AudioLines, search: 'bus master 输出总线', edit: { op: 'bus.add', id }, unavailable: effectLimit && profile.nodes.some(n => n.id === 'bus') },
    ...(networkOn ? [
      { group: 'network' as const, label: t("网络接收"), detail: t("UDP 输入 · PCM / Opus"), icon: Radio, setup: 'receive' as const },
      { group: 'network' as const, label: t("网络发送"), detail: t("UDP 输出 · PCM / Opus"), icon: Radio, setup: 'send' as const },
    ] : []),
    ...(plugins.library?.entries.filter(p => p.can_insert).map((p): Entry => {
      if (p.kind !== 'node') {
        const icon = p.kind === 'analyzer'
          ? p.id === 'analyzer:tuner' ? Music2 : p.id === 'analyzer:phase' ? Compass : Activity
          : p.kind === 'voice_changer' ? Sparkles : SlidersHorizontal
        const detail = p.id === 'analyzer:tuner' ? t("音高识别与乐器校音") : p.id === 'analyzer:phase' ? t("立体声相关度与声场矢量") : t(formats[p.kind])
        const search = p.kind === 'voice_changer'
          ? `${p.id} rvc voice changer 变声 sidecar`
          : p.id === 'analyzer:tuner'
            ? `${p.id} tuner pitch 音高 校音 调音器 吉他 乐器`
            : p.id === 'analyzer:phase'
              ? `${p.id} phase stereo goniometer 相位 声场 立体声`
              : p.id
        return { group: p.kind === 'analyzer' ? 'monitors' : 'effects', label: pluginName(p), detail, search, icon, edit: { op: 'effect.add', id, plugin_id: p.id, insert_before_bus: false }, unavailable: effectLimit }
      }
      const app = p.runtime === 'application_input'
      return {
        group: p.category, label: pluginName(p), icon: groups.find(g => g.key === p.category)!.icon,
        detail: t("{value}节点扩展", { value: t(nodeCategories[p.category]) }), reason: app ? appCaptureError : undefined,
        search: `${p.id} ${p.runtime}`, edit: { op: 'plugin.add', id, plugin_id: p.id }, unavailable: pluginLimit || (app && appUnavailable),
      }
    }) ?? []),
  ]
  const term = filter.trim().toLowerCase()
  const visible = groups.map(group => ({ ...group, label: t(group.label), items: entries.filter(e => e.group === group.key && [group.label, t(group.label), group.en, e.label, e.detail, e.reason, e.search].join(' ').toLowerCase().includes(term)) })).filter(g => g.items.length)
  async function add(edit: AddEdit, position?: Position) {
    const result = await commit({ ...edit, position })
    if (result) {
      const node = newNode(profile, result)
      if (node) added(node.id, !position)
      if (renderMixer && !position && edit.op === 'source.add' && edit.source_kind === 'system') setMixer(true)
      setSetup(null)
    }
  }
  function activate(entry: Entry, position?: Position) {
    if (disabled || entry.exists || entry.unavailable) return
    if (entry.edit) void add(entry.edit, position)
    else if (entry.setup) setSetup({ type: entry.setup, name: entry.label, position })
  }
  function pointerDown(e: PointerEvent<HTMLButtonElement>) {
    if (e.button !== 0 || !e.isPrimary) return
    gesture.current = { id: e.pointerId, start: { x: e.clientX, y: e.clientY }, moved: false }
    suppressClick.current = false
    e.currentTarget.setPointerCapture(e.pointerId)
  }
  function pointerMove(e: PointerEvent<HTMLButtonElement>, name: string) {
    const g = gesture.current
    if (!g || g.id !== e.pointerId) return
    const point = { x: e.clientX, y: e.clientY }
    if (Math.hypot(point.x - g.start.x, point.y - g.start.y) > 6) g.moved = true
    if (g.moved) setGhost({ name, point })
  }
  function pointerUp(e: PointerEvent<HTMLButtonElement>, entry: Entry) {
    const g = gesture.current
    if (!g || g.id !== e.pointerId) return
    if (g.moved) {
      suppressClick.current = true
      const position = dropPosition({ x: e.clientX, y: e.clientY })
      if (position) activate(entry, position)
    }
    gesture.current = null; setGhost(null)
  }
  return <aside className="node-catalog" data-collapsed={collapsed} aria-label={t("节点目录")}>
    <div className="catalog-viewport"><div id={contentId} className="catalog-body" inert={collapsed} aria-hidden={collapsed}>
    {renderMixer && <div className="catalog-modes" role="group" aria-label={t("方案侧栏")}>
      <button type="button" aria-pressed={!mixer} onClick={() => setMixer(false)}>{t("节点库")}</button>
      <button type="button" aria-pressed={mixer} onClick={() => setMixer(true)}>{t("应用混音")}</button>
    </div>}
    <div className="catalog-library" hidden={mixer}>
    <div className="catalog-heading">{setup && <button className="icon-button" title={t("返回节点库")} aria-label={t("返回节点库")} onClick={() => setSetup(null)}><ArrowLeft size={16} /></button>}<strong>{setup ? entries.find(e => e.setup === setup.type)?.label ?? setup.name : t('节点库')}</strong>
      {!setup && <button className="icon-button" aria-label={t("刷新可用节点")} title={t("刷新设备与插件")} disabled={loading || plugins.busy} onClick={() => { refresh(); void plugins.load('plugins.scan') }}><RefreshCw size={14} /></button>}</div>
    <div className="catalog-form" hidden={!setup}>{setup && (setup.type === 'receive' || setup.type === 'send'
      ? <NetworkAdd direction={setup.type} id={id} disabled={disabled} add={edit => add(edit, setup.position)} />
      : <MediaAdd mode={setup.type === 'file' ? 'input' : 'output'} profile={profile} capabilities={io?.media} disabled={disabled} add={edit => add(edit, setup.position)} />)}</div>
    {!setup && <><label className="catalog-search"><Search size={14} /><input type="search" aria-label={t("搜索节点")} placeholder={t("搜索节点…")} value={filter} onChange={e => setFilter(e.target.value)} /></label>
      <nav className="catalog-jumps" aria-label={t("节点分类")}>{groups.map(({key, label, en, icon: Icon}) => <button key={key} data-group={key} disabled={!visible.some(g => g.key === key)} aria-label={t("跳至{label}", { label: t(label) })} title={t(label) === en ? en : `${t(label)} · ${en}`} onClick={() => sections.current[key]?.scrollIntoView({ block: 'start' })}><Icon size={15} /><span>{t(label)}</span></button>)}</nav>
      <div className="catalog-scroll">{error && <Notice message={error} />}{plugins.error && <Notice message={plugins.error} />}
        {visible.map(({key, label, en, items}) => <section key={key} className="catalog-group" data-group={key} ref={el => { sections.current[key] = el }}><h3>{t(label)}{t(label) !== en && <span>{en}</span>}</h3>{items.map(entry => <button key={entry.edit?.op === 'effect.add' || entry.edit?.op === 'plugin.add' ? entry.edit.plugin_id : entry.label} className="catalog-row"
          disabled={disabled || entry.exists || entry.unavailable} aria-label={t("添加{label}", { label: entry.label })}
          title={entry.exists ? t("画布中已有此节点") : entry.reason ?? entry.detail}
          style={entry.reason ? { opacity: 1, color: 'var(--muted)' } : undefined}
          onPointerDown={pointerDown} onPointerMove={e => pointerMove(e, entry.label)} onPointerUp={e => pointerUp(e, entry)} onPointerCancel={() => { gesture.current = null; setGhost(null) }}
          onClick={e => { if (!suppressClick.current || e.detail === 0) activate(entry); suppressClick.current = false }}>
          <entry.icon size={16} /><span><strong>{entry.label}</strong><small>{entry.reason ? <span className="warning">{entry.reason}</span> : entry.detail}</small></span>
          {!entry.reason && (entry.exists ? <Check size={13} /> : entry.setup ? <ChevronRight size={13} /> : <Plus size={13} />)}
        </button>)}</section>)}
        {!visible.length && <p className="catalog-note">{t("没有匹配的节点")}</p>}{plugins.busy && !plugins.library && <p className="catalog-note">{t("正在读取节点…")}</p>}
      </div><div className="catalog-foot">{t("点击添加，或拖到画布")}</div></>}
    </div>
    {renderMixer?.(mixer && !collapsed)}
    </div></div>
    {ghost && <div className="catalog-ghost" aria-hidden="true" style={{ left: ghost.point.x + 12, top: ghost.point.y + 12 }}><Plus size={14} />{ghost.name}</div>}
  </aside>
}
