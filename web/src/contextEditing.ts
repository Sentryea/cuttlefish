/** Text operations stay in the browser's editing history; clipboard access is injectable for WebViews. */
export interface ContextClipboard {
  readText(): Promise<string>
  writeText(text: string): Promise<void>
}

type Field = HTMLInputElement | HTMLTextAreaElement
type TextSelection = { start: number; end: number; direction: 'forward' | 'backward' | 'none' }
const textTypes = new Set(['text', 'search', 'url', 'tel', 'email', 'password', 'number'])

function fieldAt(target: Element): Field | null {
  const field = target.closest('input,textarea')
  return field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement && textTypes.has(field.type) ? field : null
}

function editableAt(target: Element): HTMLElement | null {
  const closest = target.closest<HTMLElement>('[contenteditable]')
  if (!closest?.isContentEditable) return null
  let root = closest
  while (root.parentElement?.isContentEditable) root = root.parentElement
  return root
}

function selectionOf(field: Field | null): TextSelection | null {
  if (field?.selectionStart === null || field?.selectionStart === undefined || field.selectionEnd === null) return null
  return { start: field.selectionStart, end: field.selectionEnd, direction: field.selectionDirection ?? 'none' }
}

export function commandEnabled(command: string) {
  try { return document.queryCommandEnabled(command) } catch { return false }
}

function command(name: string, value?: string) {
  try { return document.execCommand(name, false, value) } catch { return false }
}

export function captureTextContext(target: Element) {
  const field = fieldAt(target)
  const editable = editableAt(target)
  const editor: HTMLElement | null = field ?? editable
  const focus = document.activeElement instanceof HTMLElement ? document.activeElement : null
  const focusedField = focus instanceof HTMLInputElement || focus instanceof HTMLTextAreaElement ? focus : null
  const focusedSelection = selectionOf(focusedField)
  const selection = selectionOf(field)
  const domSelection = window.getSelection()
  const ranges = domSelection ? Array.from({ length: domSelection.rangeCount }, (_, i) => domSelection.getRangeAt(i).cloneRange()) : []
  const anchor = domSelection?.anchorNode, anchorOffset = domSelection?.anchorOffset ?? 0
  const extent = domSelection?.focusNode, extentOffset = domSelection?.focusOffset ?? 0
  const selectedText = field && selection ? field.value.slice(selection.start, selection.end) : !field ? domSelection?.toString() ?? '' : ''
  const selectionHere = !!selectedText && ranges.some(range => {
    try { return range.intersectsNode(target) } catch { return false }
  })
  const secret = field instanceof HTMLInputElement && field.type === 'password'
  const disabled = !!field?.matches(':disabled') || !!editor?.closest('[inert]')
  const readOnly = !!field?.readOnly
  const value = field?.value ?? editable?.innerHTML
  const opaqueSelection = !!field && !selection && focus === field
  const canCopy = !secret && (!!selectedText || opaqueSelection && commandEnabled('copy'))
  const mutable = !!editor && !disabled && !readOnly

  const restoreRanges = () => {
    const current = window.getSelection()
    if (!current || !ranges.every(range => range.startContainer.isConnected && range.endContainer.isConnected)) return
    current.removeAllRanges()
    for (const range of ranges) current.addRange(range)
    if (ranges.length === 1 && anchor?.isConnected && extent?.isConnected) current.setBaseAndExtent(anchor, anchorOffset, extent, extentOffset)
  }
  const restore = (editing = false) => {
    const destination = editing ? editor : focus
    if (destination?.isConnected && !destination.matches(':disabled') && !destination.closest('[inert]')) destination.focus({ preventScroll: true })
    if (editing && field && selection) field.setSelectionRange(selection.start, selection.end, selection.direction)
    else if (!editing && focusedField?.isConnected && focusedSelection) focusedField.setSelectionRange(focusedSelection.start, focusedSelection.end, focusedSelection.direction)
    if (editing ? !field : !focusedField) restoreRanges()
  }
  const sameSelection = () => {
    if (field && selection) {
      const current = selectionOf(field)
      return current?.start === selection.start && current.end === selection.end && current.direction === selection.direction
    }
    if (editable) {
      const current = window.getSelection()
      return !!current && current.anchorNode === anchor && current.anchorOffset === anchorOffset && current.focusNode === extent && current.focusOffset === extentOffset
    }
    return true // Number/email inputs retain their native selection without exposing offsets.
  }
  const unchanged = () => !!editor?.isConnected && document.activeElement === editor
    && !editor.matches(':disabled') && !editor.closest('[inert]')
    && (field ? !field.readOnly && field.value === value : editor.isContentEditable && editable?.innerHTML === value)
    && sameSelection()

  return {
    editor, field, focus, secret, disabled, mutable, selectedText, canCopy,
    textual: !!editor || selectionHere,
    canUndo: mutable && focus === editor && commandEnabled('undo'),
    canRedo: mutable && focus === editor && commandEnabled('redo'),
    restore, unchanged,
    async copy(clipboard?: ContextClipboard) {
      restore(true)
      if (secret) return false
      if (selectedText) {
        if (clipboard) await clipboard.writeText(selectedText)
        else if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(selectedText)
        else return command('copy')
        return true
      }
      return command('copy')
    },
    async cut(clipboard?: ContextClipboard) {
      if (!mutable || !unchanged()) return false
      if (!selectedText) return !secret && command('cut')
      // A failed clipboard write must never delete the user's selection.
      if (!await this.copy(clipboard) || !unchanged()) return false
      return command('delete')
    },
    async paste(clipboard?: ContextClipboard) {
      if (!mutable || !unchanged()) return false
      if (!clipboard && !navigator.clipboard?.readText) return command('paste')
      // Number/email controls expose no selection offsets. User interaction
      // during the OS request still cancels the pending paste in those fields.
      let moved = false
      const interrupt = () => { moved = true }
      editor!.addEventListener('keydown', interrupt)
      editor!.addEventListener('pointerdown', interrupt)
      let text: string
      try { text = await (clipboard ?? navigator.clipboard).readText() }
      finally {
        editor!.removeEventListener('keydown', interrupt)
        editor!.removeEventListener('pointerdown', interrupt)
      }
      // Do not overwrite another edit or steal focus after an asynchronous OS read.
      if (moved || !document.hasFocus() || !unchanged()) return false
      if (!text) return true
      // insertText keeps native undo and emits the input event React's drafts use.
      // It also pastes plain text into contenteditable, never clipboard HTML.
      return command('insertText', field instanceof HTMLInputElement ? text.replace(/[\r\n]+/g, '') : text)
    },
    selectAll() {
      if (disabled || !editor?.isConnected) return false
      restore(true)
      if (field) field.select()
      else window.getSelection()?.selectAllChildren(editor)
      return true
    },
    history(direction: 'undo' | 'redo') {
      if (!mutable) return false
      restore(true)
      return command(direction)
    },
  }
}

export type TextContext = ReturnType<typeof captureTextContext>
