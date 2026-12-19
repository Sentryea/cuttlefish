import { message as localizeMessage } from './messages'
import { t } from './i18n'
import { invoke } from '@tauri-apps/api/core'
import { useEffect, useState } from 'react'
import { Check, Copy, Download, FolderOpen, Info, RefreshCw, RotateCcw } from 'lucide-react'
import { Dialog, Notice } from './controls'
import { Cuttlefish } from './Cuttlefish'
import { messageOf, request } from './engine'
import type { EngineSettings, Status } from './protocol'
import { SettingGroup, SettingRow } from './SettingRows'
import { clipboard } from './clipboard'

interface DesktopInfo { version: string; platform: string; arch: string; executable: string; cli_executable: string; config_path: string; config_dir: string; default_config_dir?: string; extensions_dir?: string; recordings_dir: string; bundle_id: string }
type NoticeItem = { name: string; text: string }
const platforms: Record<string,string> = { macos: 'macOS', windows: 'Windows', linux: 'Linux' }

export function AboutSettings({ state, available, disconnected, onSettingsChanged }: {
  state: Status | null; available: boolean; disconnected: string; onSettingsChanged?: () => void
}) {
  const [info, setInfo] = useState<DesktopInfo | null>(null)
  const [settings, setSettings] = useState<EngineSettings | null>(null)
  const [error, setError] = useState('')
  const [working, setWorking] = useState(false)
  const [success, setSuccess] = useState('')
  const [copied, setCopied] = useState('')
  const [notices, setNotices] = useState<NoticeItem[] | null>(null)
  const [attempt, retry] = useState(0)
  useEffect(() => {
    if (!available) return
    let active = true
    void invoke<DesktopInfo>('desktop_info').then(next => { if (active) { setInfo(next); setError('') } }).catch(error => { if (active) setError(messageOf(error)) })
    if (!disconnected) {
      void request({ op: 'settings.status' }).then(next => { if (active) setSettings(next) }).catch(() => {})
    }
    return () => { active = false }
  }, [available, disconnected, attempt])
  useEffect(() => { if (!copied) return; const timeout = setTimeout(() => setCopied(''), 1800); return () => clearTimeout(timeout) }, [copied])
  async function action(task: () => Promise<void>) {
    setWorking(true); setError(''); setSuccess('')
    try { await task() } catch (error) { setError(messageOf(error)) } finally { setWorking(false) }
  }
  const copy = (text: string, label: string) => void action(async () => { await clipboard.writeText(text); setCopied(label) })
  const open = (location: string) => void action(() => invoke('open_location', { location }))
  const pickDirectory = (kind: 'extensions' | 'recordings', current?: string | null) => void action(async () => {
    const selected = await invoke<string | null>('choose_directory', { kind, directory: current ?? undefined })
    if (!selected) return
    const next = await request(kind === 'extensions' ? { op: 'settings.configure', extensions_dir: selected } : { op: 'settings.configure', recordings_dir: selected })
    setSettings(next)
    setSuccess(kind === 'extensions' ? t("扩展目录已更新，正在重新扫描扩展。") : t("默认录音目录已更新。"))
    onSettingsChanged?.()
  })
  const resetDirectory = (kind: 'extensions' | 'recordings') => void action(async () => {
    const next = await request(kind === 'extensions' ? { op: 'settings.configure', extensions_dir: null } : { op: 'settings.configure', recordings_dir: null })
    setSettings(next)
    setSuccess(kind === 'extensions' ? t("扩展目录已恢复默认位置。") : t("默认录音目录已恢复默认位置。"))
    onSettingsChanged?.()
  })
  const locked = working || !available
  const engineLocked = locked || !!disconnected
  const recordingsDir = settings?.recordings_dir ?? state?.recordings_dir ?? info?.recordings_dir
  const extensionsDir = settings?.extensions_dir ?? state?.extensions_dir ?? info?.extensions_dir
  const customRecordings = !!settings?.custom_recordings_dir
  const customExtensions = !!settings?.custom_extensions_dir
  const supportText = info ? [`cuttlefish ${info.version}`,`${platforms[info.platform] || info.platform} ${info.arch}`,t("引擎 {value}", { value: disconnected ? t("未连接") : state ? t("PID {pid} · 修订 {revision}", { pid: state.pid, revision: state.revision }) : t("连接中") }),t("配置 {value}", { value: state?.config_path || info.config_dir }),t("程序 {executable}", { executable: info.executable })].join('\n') : ''
  const quote = (value: string) => info?.platform === 'windows' ? `'${value.replaceAll("'", "''")}'` : `'${value.replaceAll("'", "'\\''")}'`
  const cli = info ? `${info.platform === 'windows' ? '& ' : ''}${quote(info.cli_executable)} --config ${quote(info.config_path)}${state?.publish === false ? ' --no-virtual-devices' : ''} status --json` : ''
  const pathRow = (title: string, path: string | undefined, location: string, options?: { description?: string; custom?: boolean; onChoose?: () => void; onReset?: () => void }) => (
    <SettingRow title={title} description={options?.description}><div className="setting-path-value"><code title={path}>{path || '—'}</code><div className="setting-actions">
      {options?.onChoose && <button className="button" disabled={engineLocked} onClick={options.onChoose}>{t("更改…")}</button>}
      {options?.custom && options.onReset && <button className="icon-button" aria-label={t("恢复默认{title}", { title })} title={t("恢复默认{title}", { title })} disabled={engineLocked} onClick={options.onReset}><RotateCcw size={14} /></button>}
      <button className="icon-button" aria-label={t("复制{title}", { title })} title={t("复制{title}", { title })} disabled={locked || !path} onClick={() => path && copy(path, title)}>{copied === title ? <Check size={15} /> : <Copy size={14} />}</button>
      <button className="button" disabled={locked || !path} onClick={() => open(location)}><FolderOpen size={14} />{t("打开")}</button>
    </div></div></SettingRow>
  )
  return <>
    <div className="settings-about-brand"><Cuttlefish mode={disconnected ? 'disconnected' : state?.profiles.some(p => p.enabled) ? 'running' : 'idle'} /><div><strong>cuttlefish</strong><p>{t("本机音频接线台")}</p></div><button className="button" disabled={locked || !info} onClick={() => copy(supportText, t("版本信息"))}>{copied === t("版本信息") ? <Check size={14} /> : <Copy size={14} />}{copied === t("版本信息") ? t("已复制") : t("复制版本信息")}</button></div>
    {error && <Notice message={error} close={() => setError('')} />}
    {settings?.error && <Notice message={settings.error} />}
    {!info && available && error && <button className="button" disabled={working} onClick={() => retry(n => n + 1)}><RefreshCw size={14} />{t("重新读取")}</button>}
    <SettingGroup title={t("应用与引擎")}>
      <SettingRow title={t("版本")}><span className="setting-note selectable">{info?.version || (available ? t("正在读取…") : t("在桌面应用中查看"))}</span></SettingRow>
      <SettingRow title={t("运行平台")}><span className="setting-note">{info ? `${platforms[info.platform] || info.platform} · ${info.arch === 'aarch64' ? info.platform === 'macos' ? 'Apple Silicon / ARM64' : 'ARM64' : info.arch}` : '—'}</span></SettingRow>
      <SettingRow title={t("音频引擎")}><span className={`setting-note ${disconnected ? 'warning' : ''}`}>{disconnected ? t("连接中断") : state ? `${t('{count} 个方案运行中', { count: state.profiles.filter(p => p.enabled).length })} · PID ${state.pid}` : t("正在连接…")}</span></SettingRow>
      <SettingRow title={t("配置修订号")}><span className="setting-note selectable">{state?.revision ?? '—'}</span></SettingRow>
      <SettingRow title={t("系统虚拟端点")}><span className="setting-note">{state ? state.publish ? t("已启用系统发布") : t("此引擎未发布系统端点") : '—'}</span></SettingRow>
    </SettingGroup>
    <SettingGroup title={t("文件与命令行")}>
      {pathRow(t("配置目录"), info?.config_dir, 'config', { description: t("当前存档所在目录，由启动参数 --config 或系统默认位置决定。") })}
      {pathRow(t("录音目录"), recordingsDir ?? undefined, 'recordings', { description: t("新建录音节点时的默认保存目录，已有节点的路径不受影响。"), custom: customRecordings, onChoose: () => pickDirectory('recordings', recordingsDir), onReset: () => resetDirectory('recordings') })}
      {pathRow(t("扩展目录"), extensionsDir ?? undefined, 'extensions', { description: t("默认使用 ~/.config/cuttlefish/Extensions，可自定义 .srfx.ron / .srnode.ron 扫描目录。"), custom: customExtensions, onChoose: () => pickDirectory('extensions', extensionsDir), onReset: () => resetDirectory('extensions') })}
      {pathRow(t("程序位置"), info?.executable, 'application')}
      <SettingRow title={t("命令行")} description={t("在终端运行此命令，查看与桌面相同的引擎状态。")}><div className="setting-path-value"><code title={cli}>{cli || '—'}</code><button className="button" disabled={locked || !cli} onClick={() => copy(cli, t("命令行"))}>{copied === t("命令行") ? <Check size={14} /> : <Copy size={14} />}{copied === t("命令行") ? t("已复制") : t("复制命令")}</button></div></SettingRow>
    </SettingGroup>
    <SettingGroup title={t("支持与组件")}>
      <SettingRow title={t("诊断报告")} description={t("导出版本、路径、设备名称、音频流与错误信息，便于排查延迟和掉音。")}><button className="button" disabled={locked} onClick={() => void action(async () => { const path = await invoke<string | null>('export_diagnostics'); if (path) setSuccess(t("诊断报告已导出：{path}", { path })) })}><Download size={14} />{t("导出诊断…")}</button></SettingRow>
      <SettingRow title={t("第三方组件许可")}><button className="button" disabled={locked} onClick={() => void action(async () => setNotices(await invoke<NoticeItem[]>('component_notices')))}><Info size={14} />{t("查看声明")}</button></SettingRow>
    </SettingGroup>
    {success && <p className="settings-feedback" role="status"><Check size={15} /><span>{localizeMessage(success)}</span></p>}
    <p className="settings-help">{t("安装新版本前，先退出 cuttlefish 以保存停止状态并释放音频设备。")}</p>
    {copied && <span className="sr-only" role="status">{t("{copied}已复制", { copied })}</span>}
    {notices && <Dialog title={t("第三方组件许可")} close={() => setNotices(null)}><div className="component-notices">{notices.map(notice => <details key={notice.name}><summary>{notice.name}</summary><pre>{notice.text}</pre></details>)}</div><div className="dialog-actions"><button className="button" autoFocus onClick={() => setNotices(null)}>{t("关闭")}</button></div></Dialog>}
  </>
}
