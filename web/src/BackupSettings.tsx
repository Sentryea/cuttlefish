import { message as localizeMessage } from './messages'
import { t, dateTime } from './i18n'
import { invoke } from '@tauri-apps/api/core'
import { useCallback, useEffect, useState } from 'react'
import { CloudUpload, FileCheck2, FolderOpen, RefreshCw, RotateCcw } from 'lucide-react'
import { Dialog, Notice, Toggle } from './controls'
import { ChoiceSelect } from './ChoiceSelect'
import { messageOf, request, type Commit } from './engine'
import type { BackupPreview, BackupStatus, Status } from './protocol'
import { SettingGroup, SettingRow } from './SettingRows'

const date = dateTime
function size(bytes: number) { return bytes < 1024 ? `${bytes} B` : bytes < 1024 * 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB` }

export function BackupSettings({ state, disabled, available, commit, restored }: { state: Status | null; disabled: boolean; available: boolean; commit: Commit; restored: () => void }) {
  const [status, setStatus] = useState<BackupStatus | null>(null)
  const [working, setWorking] = useState('')
  const [error, setError] = useState('')
  const [success, setSuccess] = useState('')
  const [candidate, setCandidate] = useState<{ data: BackupPreview; path: string; revision: number } | null>(null)
  const refresh = useCallback(async () => { const next = await request({ op: 'backup.status' }); setStatus(next); return next }, [])
  useEffect(() => {
    if (!available) return
    let active = true
    void request({ op: 'backup.status' }).then(next => { if (active) { setStatus(next); setError('') } }).catch(error => { if (active) setError(messageOf(error)) })
    return () => { active = false }
  }, [available])
  async function perform(label: string, action: () => Promise<void>) {
    setWorking(label); setError(''); setSuccess('')
    try { await action() } catch (error) { setError(messageOf(error)) } finally { setWorking('') }
  }
  const configure = (patch: Partial<Pick<BackupStatus,'automatic' | 'keep'>> & { directory?: string | null }) => {
    if (status) void perform(t("正在保存备份设置…"), async () => setStatus(await request({ op: 'backup.configure', directory: status.directory, automatic: status.automatic, keep: status.keep, ...patch })))
  }
  async function inspect(path: string) {
    if (!state) return
    const revision = state.revision
    const data = await request({ op: 'backup.inspect', path })
    setCandidate({ data, path, revision })
  }
  const locked = disabled || !available || !!working
  const running = state?.profiles.filter(p => p.enabled).length ?? 0
  return <>
    {!available && <p className="settings-help">{t("连接 cuttlefish 桌面引擎后，即可备份和恢复接线配置。")}</p>}
    {error && <Notice message={error} close={() => setError('')} />}
    {success && <div className="settings-feedback" role="status"><FileCheck2 size={16} /><span>{localizeMessage(success)}</span></div>}
    <SettingGroup title={t("文件夹同步")}>
      <SettingRow title={t("备份目录")} description={t("可选择 iCloud Drive、OneDrive 或 Syncthing 管理的文件夹。")}><div className="setting-path-value"><code title={status?.directory}>{status?.directory || (available ? t("正在读取…") : t("连接引擎后读取"))}</code><div className="setting-actions"><button className="button" disabled={locked || !status} onClick={() => void perform(t("正在选择目录…"), async () => { const directory = await invoke<string | null>('choose_backup_path', { kind: 'folder', directory: status!.directory }); if (directory) setStatus(await request({ op: 'backup.configure', directory, automatic: status!.automatic, keep: status!.keep })) })}>{t("选择…")}</button><button className="icon-button" aria-label={t("打开备份目录")} title={t("打开备份目录")} disabled={locked || !status} onClick={() => void perform(t("正在打开目录…"), () => invoke('open_location', { location: 'backups' }))}><FolderOpen size={16} /></button></div></div></SettingRow>
      {status && status.directory !== status.default_directory && <SettingRow title={t("默认目录")}><button className="button" disabled={locked} onClick={() => configure({ directory: null })}><RotateCcw size={13} />{t("恢复默认目录")}</button></SettingRow>}
      <div className="setting-row"><Toggle label={t("每日自动备份")} description={t("每天首次更改配置前保存一份快照。")} checked={status?.automatic ?? true} disabled={locked || !status} onChange={automatic => configure({ automatic })} /></div>
      <SettingRow title={t("自动备份保留数量")} description={t("手动备份和恢复前的安全副本会一直保留。")}><ChoiceSelect label={t("自动备份保留数量")} value={status?.keep ?? 20} options={[5,10,20,50,100].map(value => ({ value, label: t('最近 {count} 份', { count: value }) }))} disabled={locked || !status} onChange={keep => configure({ keep })} /></SettingRow>
    </SettingGroup>
    <p className="settings-help">{t("同步文件夹中的备份会出现在下方。恢复前先预览内容，确认后替换本机配置。")}</p>
    {status?.error && <Notice message={status.error} />}
    <section className="settings-group"><div className="settings-group-header"><h2>{t("接线配置备份")}{status && <span>{status.items.length}</span>}</h2><div className="setting-actions"><button className="icon-button" aria-label={t("刷新备份列表")} title={t("刷新备份列表")} disabled={locked} onClick={() => void perform(t("正在读取备份…"), async () => { await refresh() })}><RefreshCw size={15} /></button><button className="button" disabled={locked} onClick={() => void perform(t("正在选择备份…"), async () => { const path = await invoke<string | null>('choose_backup_path', { kind: 'file', directory: status?.directory }); if (path) await inspect(path) })}>{t("导入文件…")}</button><button className="button primary" disabled={locked || !status} onClick={() => void perform(t("正在备份…"), async () => { const result = await request({ op: 'backup.create' }); setStatus(result.status); setSuccess(t("备份已保存：{path}", { path: result.path })) })}><CloudUpload size={14} />{t("立即备份")}</button></div></div>
      <div className="group-list backup-list">{status?.items.length ? status.items.map(item => <div className="backup-row" key={item.path}><div className="row-title"><strong>{date(item.created_at)}</strong><small title={item.name}>{item.name} · {size(item.bytes)}</small></div><button className="button" aria-label={t("预览备份 {name}", { name: item.name })} disabled={locked} onClick={() => void perform(t("正在校验备份…"), () => inspect(item.path))}>{t("预览与恢复")}</button></div>) : <div className="settings-empty"><CloudUpload size={22} /><span>{status ? t("此目录还没有配置备份") : error ? t("读取失败，请刷新备份列表") : available ? t("正在读取备份…") : t("尚未连接引擎")}</span></div>}</div>
    </section>
    <p className="settings-help">{t("备份包含方案接线、虚拟设备、方案与效果预设及插件搜索路径。音频文件、插件程序、外观偏好和系统快捷键保留在各台电脑上。")}</p>
    <span className="settings-operation" role="status">{localizeMessage(working)}</span>
    {candidate && <Dialog title={t("恢复这份接线配置？")} close={() => { setCandidate(null); setError('') }} locked={!!working}>
      <p className="backup-source" title={candidate.path}>{candidate.path}</p>
      <dl className="backup-summary"><div><dt>{t("备份版本")}</dt><dd>{candidate.data.product_version || t("Boards.ron 存档")}</dd></div><div><dt>{t("创建时间")}</dt><dd>{candidate.data.created_at ? date(candidate.data.created_at) : t("旧存档未记录")}</dd></div><div><dt>{t("虚拟设备")}</dt><dd>{candidate.data.devices}</dd></div><div><dt>{t("方案 / 效果预设")}</dt><dd>{candidate.data.presets} / {candidate.data.effect_presets}</dd></div></dl>
      <div className="backup-profile-preview">{candidate.data.profiles.map((p,i) => <div key={i}><span>{p.name}</span><small>{t('{count} 个节点', { count: p.nodes })}</small></div>)}</div>
      {candidate.data.plugin_paths.length > 0 && <details className="backup-plugin-paths"><summary>{t("插件搜索路径 · {plugin_paths}", { plugin_paths: candidate.data.plugin_paths.length })}</summary>{candidate.data.plugin_paths.map(path => <code key={path}>{path}</code>)}</details>}
      <p className="settings-help">{t("{value}恢复前会保存本机配置的安全副本。恢复后方案和录音节点保持停止，请检查设备与文件路径后再运行。", { value: running > 0 ? t("当前 {running} 个运行中的方案将停止。", { running }) : '' })}</p>
      {error && <Notice message={error} />}
      {state && state.revision !== candidate.revision && <p className="warning">{t("本机配置已有更改，请重新预览再恢复。")}</p>}
      <div className="dialog-actions"><button className="button first" disabled={!!working} onClick={() => void perform(t("正在重新预览…"), () => inspect(candidate.path))}>{t("重新预览")}</button><button className="button" autoFocus disabled={!!working} onClick={() => { setCandidate(null); setError('') }}>{t("取消")}</button><button className="button primary" disabled={locked || !state || state.revision !== candidate.revision} onClick={() => void perform(t("正在恢复配置…"), async () => {
        const next = await commit({ op: 'backup.restore', token: candidate.data.token }, candidate.revision)
        if (!next) return
        restored(); setCandidate(null); setSuccess(t("配置已恢复，所有方案已停止。原配置保存在：{safety_backup}", { safety_backup: next.safety_backup ?? '' })); await refresh()
      })}>{working ? t("正在处理…") : t("保存副本并恢复")}</button></div>
    </Dialog>}
  </>
}
