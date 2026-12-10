import { getCurrentWindow } from '@tauri-apps/api/window'
import { Copy, Minus, Square, X } from 'lucide-react'
import { useEffect, useState } from 'react'
import { messageOf } from './engine'
import { t } from './i18n'

export function WindowControls({ report }: { report: (error: string) => void }) {
  const [current] = useState(getCurrentWindow)
  const [maximized, setMaximized] = useState(false)

  useEffect(() => {
    let active = true
    const sync = async () => {
      try {
        const value = await current.isMaximized()
        if (active) setMaximized(value)
      } catch (error) {
        if (active) report(messageOf(error))
      }
    }
    const attached = current.onResized(() => void sync())
    void attached.then(sync).catch(error => { if (active) report(messageOf(error)) })
    return () => { active = false; void attached.then(unlisten => unlisten()).catch(() => {}) }
  }, [current, report])

  const run = (action: Promise<void>) => void action.catch(error => report(messageOf(error)))
  const minimize = t("最小化窗口")
  const resize = maximized ? t("还原窗口") : t("最大化窗口")
  const close = t("关闭窗口")
  return <div className="window-controls">
    <button type="button" title={minimize} aria-label={minimize} onClick={() => run(current.minimize())}><Minus size={14} aria-hidden="true" /></button>
    <button type="button" title={resize} aria-label={resize} onClick={() => run(current.toggleMaximize())}>{maximized ? <Copy size={12} aria-hidden="true" /> : <Square size={12} aria-hidden="true" />}</button>
    <button type="button" className="window-close" title={close} aria-label={close} onClick={() => run(current.close())}><X size={15} aria-hidden="true" /></button>
  </div>
}
