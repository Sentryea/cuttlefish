import { invoke } from '@tauri-apps/api/core'
import { Cpu, RefreshCw } from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { Dialog } from './controls'
import { desktop, messageOf } from './engine'
import { t } from './i18n'
import { message } from './messages'
import { isMac, isWindows, screenshot } from './platform'
import type { Telemetry } from './protocol'

type Action = 'install' | 'uninstall'
type Outcome = 'completed' | 'cancelled' | 'restartRequired' | 'installerOpened'
interface DriverInfo {
  state: 'installed' | 'absent' | 'legacy' | 'staged' | 'unknown' | 'usbAbsent' | 'usbEnabled' | 'usbPaused' | 'usbConflict'
  canInstall: boolean
  canUninstall: boolean
  reason: string | null
}
const pipewire = !isWindows && !isMac

export function DriverManager({ publish, disabled, runtime, usbBackend = false }: { publish: boolean; disabled: boolean; runtime: Telemetry['driver_status']; usbBackend?: boolean }) {
  const available = desktop && !screenshot && publish
  const [info, setInfo] = useState<DriverInfo | null>(null)
  const [scanning, setScanning] = useState(true)
  const [busy, setBusy] = useState(false)
  const [restartRequired, setRestartRequired] = useState(false)
  const [pending, setPending] = useState<{ action: Action; state: DriverInfo['state'] } | null>(null)
  const [issue, setIssue] = useState('')
  const [feedback, setFeedback] = useState('')
  const mounted = useRef(false), working = useRef(false), generation = useRef(0)
  const installerTarget = useRef<DriverInfo['state'] | null>(null)
  const refresh = useCallback(async () => {
    if (!available || !mounted.current || working.current) return
    const id = ++generation.current
    setScanning(true)
    try {
      const value = await invoke<DriverInfo>('driver_setup_status')
      if (generation.current === id) {
        setInfo(value); setIssue('')
        setPending(current => current?.state === value.state ? current : null)
        if (value.state === installerTarget.current) { installerTarget.current = null; setFeedback('') }
      }
    } catch (error) {
      if (generation.current === id) { setInfo(null); setPending(null); setIssue(messageOf(error)) }
    } finally {
      if (generation.current === id) setScanning(false)
    }
  }, [available])
  useEffect(() => {
    mounted.current = true
    void refresh()
    window.addEventListener('focus', refresh)
    return () => { mounted.current = false; generation.current++; window.removeEventListener('focus', refresh) }
  }, [refresh])

  const manage = async (action: Action) => {
    if (!available || !info || disabled || working.current || scanning || !(action === 'install' ? info.canInstall : info.canUninstall)) return
    working.current = true; generation.current++; installerTarget.current = null
    setPending(null); setBusy(true); setFeedback('')
    try {
      const result = await invoke<Outcome>('manage_driver', { action, expected: info.state })
      if (mounted.current) setRestartRequired(result === 'restartRequired')
      if (result === 'installerOpened') installerTarget.current = action === 'install' ? 'installed' : 'absent'
      if (mounted.current) setFeedback(result === 'installerOpened' ? '请在系统安装器中完成操作，返回此页可查看结果。'
        : result === 'restartRequired' ? '请重启 Windows 以完成驱动更改。'
        : result === 'cancelled' ? '操作已取消。' : '')
    } catch (error) {
      if (mounted.current) setFeedback(messageOf(error))
    } finally {
      working.current = false
      if (mounted.current) { setBusy(false); void refresh() }
    }
  }

  const confirm = available && pending && pending.state === info?.state ? pending.action : null
  const ask = (action: Action) => { if (info) setPending({ action, state: info.state }) }
  const usb = info ? info.state.startsWith('usb') : usbBackend
  const title = pipewire ? t("PipeWire 端点发布") : usb ? t("USB 音频实验后端") : isWindows ? t("cuttlefish PortCls 驱动") : t("cuttlefish 虚拟音频驱动")
  const legacy = info?.state === 'legacy'
  const install = pipewire || info?.state === 'usbPaused' ? t("启用发布") : usb ? t("安装共享总线") : legacy ? t("更新驱动") : t("安装驱动")
  const uninstall = pipewire || usb ? t("停用发布") : t("卸载驱动")
  const label = !available ? t("此窗口不管理系统虚拟设备。") : busy ? t("正在处理…") : restartRequired ? t("需要重启")
    : !info && scanning ? t("正在检测…") : info?.state === 'installed' ? (pipewire ? t("发布已启用") : t("已安装"))
    : legacy ? t("检测到旧版驱动") : info?.state === 'usbAbsent' ? t("共享总线未安装") : info?.state === 'usbEnabled' ? (runtime?.status === 'ready' ? t("发布已就绪") : t("发布已启用"))
    : info?.state === 'usbPaused' ? t("发布已停用") : info?.state === 'usbConflict' ? t("请检查已有 USB/IP 组件")
    : info?.state === 'absent' ? (pipewire ? t("发布已停用") : t("未安装"))
    : info?.state === 'staged' ? t("驱动安装未完成") : t("状态未知")
  const details = !available ? '' : issue || (info?.state === 'usbEnabled' && runtime?.error) || info?.reason || runtime?.error || (isWindows && info?.state === 'installed' && runtime?.status === 'unavailable'
    ? t("引擎尚未连接到驱动。") : legacy ? t("请先结束使用虚拟设备的通话或录音，再更新驱动。设备名称和接线会保留。")
    : pipewire ? t("使用当前用户的 PipeWire 会话，无需安装系统驱动。") : '')
  const locked = disabled || busy || scanning
  return <section className="group-list driver-management" aria-label={title}>
    <div className="group-row"><span className="row-icon"><Cpu size={18} /></span>
      <div className="row-title"><strong>{title}</strong><small aria-live="polite">{label}</small></div>
      {available && <div className="driver-actions">
        <button className="icon-button" title={t("重新检测")} aria-label={t("重新检测")} disabled={busy || scanning} onClick={() => void refresh()}><RefreshCw size={15} /></button>
        {info?.state !== 'installed' && (!usb || info?.state === 'usbAbsent' || info?.state === 'usbPaused') && <button className="button" disabled={locked || !info?.canInstall} onClick={() => info?.state === 'usbAbsent' ? ask('install') : void manage('install')}>{install}</button>}
        {info?.canUninstall || info?.state === 'installed' || legacy ? <button className="button" disabled={locked || !info?.canUninstall} onClick={() => ask('uninstall')}>{uninstall}</button> : null}
      </div>}
    </div>
    {(details || feedback) && <div className="driver-detail" role="status">{details && <p>{message(details)}</p>}{feedback && <p>{message(feedback)}</p>}</div>}
    {confirm && <Dialog title={confirm === 'install' ? t("安装 USB/IP 共享总线？") : pipewire || usb ? t("停用端点发布？") : t("卸载虚拟音频驱动？")} close={() => setPending(null)}>
      <p>{confirm === 'install' ? t("将打开原版 usbip-win2 安装器，Windows 会请求管理员授权。其他应用也可以使用此总线，cuttlefish 不会将其卸载。")
        : usb ? t("本用户的 cuttlefish USB 音频端点将离线。共享总线、其他应用的设备和本应用的接线都会保留。")
        : pipewire ? t("当前用户的 cuttlefish 端点将离线。PipeWire、方案和接线都会保留。")
        : t("此电脑上的 cuttlefish 虚拟端点将离线，使用它们的应用会中断音频。方案和接线都会保留。")}</p>
      <div className="dialog-actions"><button className="button" autoFocus onClick={() => setPending(null)}>{t("取消")}</button>
        <button className={confirm === 'install' ? 'button primary' : 'button danger'} disabled={locked || !(confirm === 'install' ? info?.canInstall && info.state === 'usbAbsent' : info?.canUninstall)} onClick={() => void manage(confirm)}>{confirm === 'install' ? install : uninstall}</button></div>
    </Dialog>}
  </section>
}
