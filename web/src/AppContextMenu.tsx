import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { flushSync } from 'react-dom'
import { ContextMenu } from '@base-ui/react/context-menu'
import { ClipboardPaste, Copy, Redo2, Scissors, Settings2, TextSelect, Undo2 } from 'lucide-react'
import { t, useLanguage } from './i18n'
import { isMac } from './platform'
import { captureTextContext, type ContextClipboard, type TextContext } from './contextEditing'
import './context-menu.css'

export type { ContextClipboard } from './contextEditing'
export type ContextPoint = { x: number; y: number }
export type ContextAction = {
  id?: string; label: string; icon?: ReactNode; shortcut?: string
  onSelect: () => unknown | Promise<unknown>; disabled?: boolean; danger?: boolean; separator?: false
} | { separator: true }
export type ContextResolver = (target: Element, point: ContextPoint) => ContextAction[] | null
export interface AppContextMenuProps {
  children: ReactNode
  onSettings: () => void
  report: (message: string) => void
  clipboard?: ContextClipboard
}

type Register = (resolver: ContextResolver) => () => void
const Resolvers = createContext<Register | null>(null)

/** Return null outside your surface. The most recently mounted matching resolver wins. */
export function useContextActions(resolver: ContextResolver) {
  const register = useContext(Resolvers)
  const current = useRef(resolver)
  useLayoutEffect(() => { current.current = resolver })
  useEffect(() => register?.((target, point) => current.current(target, point)), [register])
}

type OpenMenu = { point: ContextPoint; target: Element; text: TextContext; actions: ContextAction[]; host: HTMLDialogElement | undefined }
const enabled = (action: ContextAction) => !action.separator && !action.disabled
const errorText = (error: unknown) => error instanceof Error ? error.message : String(error)
const modifier = isMac ? '⌘' : 'Ctrl+'

export function AppContextMenu({ children, onSettings, report, clipboard }: AppContextMenuProps) {
  useLanguage()
  const [menu, setMenu] = useState<OpenMenu | null>(null)
  const active = useRef<OpenMenu | null>(null)
  const registry = useRef(new Set<ContextResolver>())
  const props = useRef({ onSettings, report, clipboard })
  useLayoutEffect(() => { props.current = { onSettings, report, clipboard } })
  const register = useCallback<Register>(resolver => {
    registry.current.add(resolver)
    return () => { registry.current.delete(resolver) }
  }, [])
  const close = useCallback((restore: boolean) => {
    const previous = active.current
    if (!previous) return
    active.current = null
    flushSync(() => setMenu(null))
    if (restore) previous.text.restore()
  }, [])

  useEffect(() => {
    let pending: { target: Element; text: TextContext; at: number } | null = null
    const isMenu = (target: Element | null) => !!target?.closest('[data-app-context-menu]')
    const textActions = (text: TextContext): ContextAction[] => {
      const edit = (name: 'cut' | 'copy' | 'paste' | 'undo' | 'redo' | 'selectAll', shortcut: string) => async () => {
        text.restore(true)
        try {
          const ok = name === 'undo' || name === 'redo' ? text.history(name)
            : name === 'selectAll' ? text.selectAll() : await text[name](props.current.clipboard)
          if (!ok) props.current.report(t("无法在此字段执行此操作，请使用 {shortcut}。", { shortcut }))
        } catch {
          props.current.report(t("无法访问剪贴板，请使用 {shortcut}。", { shortcut }))
        }
      }
      return [
        { label: t("撤销"), icon: <Undo2 />, shortcut: `${modifier}Z`, disabled: !text.canUndo, onSelect: edit('undo', `${modifier}Z`) },
        { label: t("重做"), icon: <Redo2 />, shortcut: isMac ? '⇧⌘Z' : 'Ctrl+Shift+Z', disabled: !text.canRedo, onSelect: edit('redo', isMac ? '⇧⌘Z' : 'Ctrl+Shift+Z') },
        { separator: true },
        { label: t("剪切"), icon: <Scissors />, shortcut: `${modifier}X`, disabled: !text.mutable || !text.canCopy, onSelect: edit('cut', `${modifier}X`) },
        { label: t("复制"), icon: <Copy />, shortcut: `${modifier}C`, disabled: !text.canCopy, onSelect: edit('copy', `${modifier}C`) },
        { label: t("粘贴"), icon: <ClipboardPaste />, shortcut: `${modifier}V`, disabled: !text.mutable, onSelect: edit('paste', `${modifier}V`) },
        { separator: true },
        { label: t("全选"), icon: <TextSelect />, shortcut: `${modifier}A`, disabled: !text.editor || text.disabled, onSelect: edit('selectAll', `${modifier}A`) },
      ]
    }
    const open = (target: Element, point: ContextPoint, text = captureTextContext(target)) => {
      let actions: ContextAction[] = []
      if (text.textual) actions = textActions(text)
      else {
        for (const resolve of [...registry.current].reverse()) {
          try {
            const result = resolve(target, point)
            if (result?.length) { actions = [...result]; break }
          } catch (error) { props.current.report(errorText(error)) }
        }
      }
      if (!actions.some(enabled)) {
        if (text.canCopy && !text.textual) actions.push({ label: t("复制"), icon: <Copy />, shortcut: `${modifier}C`, onSelect: async () => {
          if (!await text.copy(props.current.clipboard)) props.current.report(t("无法访问剪贴板，请使用 {shortcut}。", { shortcut: `${modifier}C` }))
        } })
        if (actions.length) actions.push({ separator: true })
        actions.push({ label: t("设置…"), icon: <Settings2 />, shortcut: `${modifier},`, onSelect: () => props.current.onSettings() })
      }
      const next = { target, point, text, actions, host: target.closest<HTMLDialogElement>('dialog[open]') ?? undefined }
      active.current = next
      setMenu(next)
    }
    const contextmenu = (event: MouseEvent) => {
      const target = event.target instanceof Element ? event.target : null
      if (!target) return
      event.preventDefault()
      event.stopPropagation()
      if (isMenu(target)) return
      const saved = pending?.target === target && performance.now() - pending.at < 1000 ? pending.text : undefined
      pending = null
      open(target, { x: event.clientX, y: event.clientY }, saved)
    }
    const pointerdown = (event: PointerEvent) => {
      const target = event.target instanceof Element ? event.target : null
      if (!target || isMenu(target)) return
      if (event.button === 2 || isMac && event.button === 0 && event.ctrlKey) {
        if (active.current) close(true)
        const text = captureTextContext(target)
        pending = { target, text, at: performance.now() }
        // Keep the selection under the pointer and avoid a right click committing a draft.
        if (text.textual) event.preventDefault()
      } else if (active.current) close(true)
    }
    const mousedown = (event: MouseEvent) => {
      if (pending?.text.textual && (event.button === 2 || isMac && event.ctrlKey)) event.preventDefault()
    }
    const keydown = (event: KeyboardEvent) => {
      if (active.current && (event.key === 'Escape' || event.key === 'Tab')) {
        if (event.key === 'Escape') event.preventDefault()
        event.stopPropagation()
        close(true)
        return
      }
      if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return
      const target = event.target instanceof Element ? event.target : null
      if (!target || isMenu(target)) return
      event.preventDefault()
      event.stopPropagation()
      const rect = target.getBoundingClientRect()
      open(target, { x: rect.left + Math.min(16, rect.width / 2), y: rect.top + Math.min(rect.height, 28) })
    }
    const blur = (event: FocusEvent) => {
      const previous = active.current?.text.focus
      if (!previous || event.target !== previous) return
      const next = event.relatedTarget instanceof Element ? event.relatedTarget : null
      // Base UI moves focus into the menu. That temporary move is not an edit commit.
      if (!next || isMenu(next)) event.stopImmediatePropagation()
    }
    const scroll = (event: Event) => { if (active.current && !(event.target instanceof Element && isMenu(event.target))) close(true) }
    const windowBlur = () => close(true)
    document.addEventListener('contextmenu', contextmenu, true)
    document.addEventListener('pointerdown', pointerdown, true)
    document.addEventListener('mousedown', mousedown, true)
    document.addEventListener('keydown', keydown, true)
    document.addEventListener('blur', blur, true)
    document.addEventListener('focusout', blur, true)
    document.addEventListener('scroll', scroll, true)
    window.addEventListener('blur', windowBlur)
    window.addEventListener('resize', windowBlur)
    return () => {
      document.removeEventListener('contextmenu', contextmenu, true)
      document.removeEventListener('pointerdown', pointerdown, true)
      document.removeEventListener('mousedown', mousedown, true)
      document.removeEventListener('keydown', keydown, true)
      document.removeEventListener('blur', blur, true)
      document.removeEventListener('focusout', blur, true)
      document.removeEventListener('scroll', scroll, true)
      window.removeEventListener('blur', windowBlur)
      window.removeEventListener('resize', windowBlur)
    }
  }, [close])

  const anchor = useMemo(() => ({ getBoundingClientRect: () => new DOMRect(menu?.point.x ?? 0, menu?.point.y ?? 0, 0, 0) }), [menu?.point.x, menu?.point.y])
  const select = (action: ContextAction) => {
    if (action.separator || action.disabled) return
    close(true)
    try { void Promise.resolve(action.onSelect()).catch(error => props.current.report(errorText(error))) }
    catch (error) { props.current.report(errorText(error)) }
  }
  return <Resolvers.Provider value={register}>{children}
    <ContextMenu.Root open={!!menu} onOpenChange={(next, details) => {
      if (!next) {
        if (details.reason === 'escape-key') { details.event.preventDefault(); details.event.stopPropagation() }
        close(details.reason !== 'outside-press')
      }
    }}>
      <ContextMenu.Portal container={menu?.host}>
        <ContextMenu.Positioner anchor={anchor} side="bottom" align="start" sideOffset={3} alignOffset={0} collisionPadding={8} collisionAvoidance={{ side: 'shift', align: 'shift' }} className="app-context-positioner nodrag nopan nowheel" data-app-context-menu=""
          onContextMenu={event => event.preventDefault()} onPointerDown={event => event.stopPropagation()} onClick={event => event.stopPropagation()}>
          <ContextMenu.Popup className="app-context-menu" aria-label={t("上下文菜单")} finalFocus={false} onKeyDown={event => event.stopPropagation()}>
            {menu?.actions.map((action, index) => action.separator ? <ContextMenu.Separator className="app-context-separator" key={`separator-${index}`} />
              : <ContextMenu.Item className={`app-context-item${action.danger ? ' app-context-danger' : ''}`} key={action.id ?? `${action.label}-${index}`} label={action.label} disabled={action.disabled} closeOnClick={false} onClick={() => select(action)}>
                <span className="app-context-icon" aria-hidden="true">{action.icon}</span><span className="app-context-label">{action.label}</span>{action.shortcut && <span className="app-context-shortcut" aria-hidden="true">{action.shortcut}</span>}
              </ContextMenu.Item>)}
          </ContextMenu.Popup>
        </ContextMenu.Positioner>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  </Resolvers.Provider>
}
