import { t, useLanguage } from './i18n'
import { useEffect, type ReactNode } from 'react'
import { CloudUpload, Info, Keyboard, PanelLeft, PanelTop, Search, SlidersHorizontal, X } from 'lucide-react'
import { palette, type Appearance, type useAppearance } from './appearance'
import { ChoiceSelect } from './ChoiceSelect'
import { Toggle } from './controls'
import { desktop, type Commit } from './engine'
import { isMac } from './platform'
import { RecordingShortcuts, type useRecordingShortcuts } from './RecordingShortcuts'
import { BackupSettings } from './BackupSettings'
import { AboutSettings } from './AboutSettings'
import type { Status } from './protocol'
import './settings.css'
import { SettingGroup, SettingRow } from './SettingRows'

export const settingsSections = {
  general: { label: '常规', icon: SlidersHorizontal },
  shortcuts: { label: '快捷键', icon: Keyboard },
  backup: { label: '同步与备份', icon: CloudUpload },
  about: { label: '关于', icon: Info },
} as const
export type SettingsKind = keyof typeof settingsSections
const kinds = Object.keys(settingsSections) as SettingsKind[]

export function SettingsSections({ side, kind, selected, select }: { side: boolean; kind: SettingsKind; selected: boolean; select: (next: SettingsKind) => void }) {
  return <div className={side ? 'plugin-sections settings-sections' : 'plugin-sections settings-sections segmented'} role={side ? 'group' : 'tablist'} aria-label={t("设置分类")} onKeyDown={event => {
    if (side || !['ArrowLeft','ArrowRight','Home','End'].includes(event.key)) return
    event.preventDefault()
    const index = kinds.indexOf(kind)
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? kinds.length - 1 : (index + (event.key === 'ArrowRight' ? 1 : -1) + kinds.length) % kinds.length
    select(kinds[next]); event.currentTarget.querySelectorAll<HTMLButtonElement>('[role=tab]')[next]?.focus()
  }}>{kinds.map(id => { const { icon: Icon, label } = settingsSections[id]; return <button key={id} data-layout-motion={`settings-${id}`} className={`plugin-section-button ${selected && kind === id ? 'active' : ''}`} role={side ? undefined : 'tab'} aria-current={side && selected && kind === id ? 'page' : undefined} aria-selected={side ? undefined : kind === id} aria-controls={side ? undefined : 'settings-panel'} tabIndex={side || kind === id ? 0 : -1} onClick={() => select(id)}>{side && <Icon size={14} />}<span>{t(label)}</span></button> })}</div>
}

export function SettingsSearch({ query, change }: { query: string; change: (next: string) => void }) {
  return <div className="settings-search"><Search size={14} aria-hidden="true" /><input type="search" aria-label={t("查找设置")} placeholder={t("查找设置")} value={query} onChange={event => change(event.target.value)} onKeyDown={event => { if (event.key === 'Escape') { event.preventDefault(); change('') } }} />{query && <button className="icon-button" aria-label={t("清除设置搜索")} onClick={() => change('')}><X size={13} /></button>}</div>
}

export function SettingsPage({ appearance, shortcuts, kind, query, state, disabled, preview, disconnected, commit, restored, onSettingsChanged }: {
  appearance: ReturnType<typeof useAppearance>; shortcuts: ReturnType<typeof useRecordingShortcuts>
  kind: SettingsKind; query: string; state: Status | null; disabled: boolean; preview: boolean; disconnected: string; commit: Commit; restored: () => void; onSettingsChanged?: () => void
}) {
  const { language, setLanguage } = useLanguage()
  const q = query.trim().toLocaleLowerCase()
  const { prefs, change } = appearance
  const general: { title: string; tags: string; content: ReactNode }[] = [
    { title: t('语言'), tags: 'language locale English 中文 语言 跟随系统', content: <ChoiceSelect label={t('语言')} value={language} onChange={setLanguage} options={[{ value: 'system', label: t('跟随系统') }, { value: 'zh-CN', label: '简体中文' }, { value: 'en', label: 'English' }]} /> },
    { title: t("外观"), tags: '主题 跟随系统 浅色 深色 theme', content: <div className="segmented">{([['system',t("跟随系统")],['light',t("浅色")],['dark',t("深色")]] as const).map(([v,label]) => <button aria-pressed={prefs.theme === v} className={prefs.theme === v ? 'active' : ''} key={v} onClick={() => change({ theme: v })}>{label}</button>)}</div> },
    { title: t("增加对比度"), tags: '可访问性 高对比 边界 contrast', content: <Toggle label={t("增加对比度")} checked={prefs.contrast} onChange={contrast => change({ contrast })} /> },
    { title: t("强调色"), tags: '颜色 背景 靛紫 蓝色 青色 绿色 橙色 玫红 石墨 accent', content: <div className="swatches">{Object.entries(palette).map(([id,[label,color]]) => <button className={`swatch ${prefs.accent === id ? 'active' : ''}`} key={id} title={t(label)} aria-label={t(label)} aria-pressed={prefs.accent === id} style={{ backgroundColor: color }} onClick={() => change({ accent: id as Appearance['accent'] })} />)}</div> },
    { title: t("减弱动态效果"), tags: '可访问性 动画 减少动态 motion', content: <Toggle label={t("减弱动态效果")} description={t("系统的减少动态效果设置也会生效。")} checked={prefs.reduced} onChange={reduced => change({ reduced })} /> },
    { title: t("文字大小"), tags: '字体 缩放 可访问性 font', content: <div className="segmented">{([100,110,125] as const).map(textScale => <button key={textScale} aria-pressed={prefs.textScale === textScale} className={prefs.textScale === textScale ? 'active' : ''} onClick={() => change({ textScale })}>{textScale}%</button>)}</div> },
    { title: t("导航位置"), tags: '侧栏 顶部 自动 窗口 布局 navigation', content: <div className="segmented">{([['auto',t("按窗口宽度")],['side',t("侧栏")],['top',t("顶部")]] as const).map(([v,label]) => <button key={v} aria-pressed={prefs.layout === v} className={prefs.layout === v ? 'active' : ''} onClick={() => change({ layout:v })}>{v === 'top' ? <PanelTop size={13} /> : v === 'side' ? <PanelLeft size={13} /> : null}{label}</button>)}</div> },
    { title: t("启动页面"), tags: '启动 方案画布 方案列表 虚拟设备 统计 startup', content: <ChoiceSelect label={t("启动页面")} value={prefs.launchPage} onChange={launchPage => change({ launchPage })} options={[{ value: 'canvas', label: t("方案画布") },{ value: 'profiles', label: t("方案列表") },{ value: 'devices', label: t("虚拟设备") },{ value: 'stats', label: t("统计") }]} /> },
  ]
  const visibleRows = general.filter(row => !q || t("常规 {title} {tags}", { title: row.title, tags: row.tags }).toLocaleLowerCase().includes(q))
  const windowRows = [
    { title: t("关闭窗口"), description: isMac ? t("点 Dock 图标可回到原窗口。") : undefined, content: <span className="setting-note">{isMac ? t("音频继续运行") : t("停止音频并退出")}</span> },
    { title: t("退出应用"), description: t("有运行中的方案时先确认，再保存停止状态并释放设备。"), content: <span className="key-label"><kbd>{isMac ? '⌘ Q' : 'Alt F4'}</kbd></span> },
  ].filter(row => !q || t("常规 窗口与音频 {title} {value}", { title: row.title, value: row.description ?? '' }).toLocaleLowerCase().includes(q))
  const shortcutMatch = !q || t("快捷键 录音快捷键 全局 开始录音 停止录音 窗口与画布 打开设置 撤销 / 重做 删除所选节点或接线 取消画布选择 / 关闭弹窗 选择节点或接线 键盘 keyboard shortcut").toLocaleLowerCase().includes(q)
  const backupMatch = !q || t("同步与备份 文件夹同步 备份目录 默认目录 每日自动备份 自动备份保留数量 接线配置备份 预览与恢复 立即备份 导入文件 恢复 云盘 iCloud OneDrive Syncthing backup sync").toLocaleLowerCase().includes(q)
  const aboutMatch = !q || t("关于 应用与引擎 版本 运行平台 音频引擎 配置修订号 系统虚拟端点 文件与命令行 配置目录 录音目录 扩展目录 程序位置 命令行 CLI PID 支持与组件 诊断报告 导出诊断 第三方组件许可 about").toLocaleLowerCase().includes(q)
  const shown = { general: q ? visibleRows.length + windowRows.length > 0 : kind === 'general', shortcuts: shortcutMatch && (!!q || kind === 'shortcuts'), backup: backupMatch && (!!q || kind === 'backup'), about: aboutMatch && (!!q || kind === 'about') }
  // The scroll container survives a navigation-layout change; a new category starts at its first row.
  useEffect(() => { document.getElementById('settings-panel')?.scrollTo({ top: 0 }) }, [kind, q])
  return <section id="settings-panel" className="standard-page settings-page" aria-label={q ? t("设置搜索结果") : t(settingsSections[kind].label)}>
    <div className="settings-content">
      {q && <p className="settings-search-summary" role="status">{t("搜索「{value}」{value2}", { value: query.trim(), value2: !Object.values(shown).some(Boolean) ? t("，没有匹配的设置。") : '' })}</p>}
      {shown.general && visibleRows.length > 0 && <SettingGroup title={q ? t("常规") : t("外观与工作区")}>{visibleRows.map(row => [t("增加对比度"),t("减弱动态效果")].includes(row.title) ? <div key={general.indexOf(row)} className="setting-row">{row.content}</div> : <SettingRow key={general.indexOf(row)} title={row.title}>{row.content}</SettingRow>)}</SettingGroup>}
      {shown.general && windowRows.length > 0 && <SettingGroup title={t("窗口与音频")}>{windowRows.map((row, index) => <SettingRow key={index} title={row.title} description={row.description}>{row.content}</SettingRow>)}</SettingGroup>}
      {shown.shortcuts && <><RecordingShortcuts settings={shortcuts} /><SettingGroup title={t("窗口与画布")}><SettingRow title={t("打开设置")}><kbd>{isMac ? '⌘ ,' : 'Ctrl ,'}</kbd></SettingRow><SettingRow title={t("撤销 / 重做")} description={t("在画布中使用，保留每个方案最近 64 步编辑。")}><span className="key-label"><kbd>{isMac ? '⌘ Z' : 'Ctrl Z'}</kbd><span>/</span><kbd>{isMac ? '⇧ ⌘ Z' : 'Ctrl Shift Z'}</kbd></span></SettingRow><SettingRow title={t("框选多个节点或接线")} description={t("在画布空白处按住 Shift 拖动，或切换到框选模式直接拖框；按住 Ctrl/⌘ 点击可增减选区。")}><span className="key-label"><kbd>Shift</kbd><span>+</span><kbd>{t("拖动")}</kbd></span></SettingRow><SettingRow title={t("全选画布节点")}><kbd>{isMac ? '⌘ A' : 'Ctrl A'}</kbd></SettingRow><SettingRow title={t("删除所选节点或接线")} description={t("将键盘焦点移到画布后使用，支持多选一次删除。")}><span className="key-label"><kbd>Delete</kbd><span>/</span><kbd>Backspace</kbd></span></SettingRow><SettingRow title={t("取消画布选择 / 关闭弹窗")}><kbd>Esc</kbd></SettingRow><SettingRow title={t("选择节点或接线")} description={t("使用 Tab 移动焦点，再按 Enter 或空格。")}><span className="key-label"><kbd>Tab</kbd><span>→</span><kbd>Enter</kbd></span></SettingRow></SettingGroup></>}
      {shown.backup && <BackupSettings state={state} disabled={disabled} available={desktop && !preview && !disconnected} commit={commit} restored={restored} />}
      {shown.about && <AboutSettings state={state} available={desktop && !preview} disconnected={disconnected} onSettingsChanged={onSettingsChanged} />}
    </div>
  </section>
}
