import { invoke, isTauri } from '@tauri-apps/api/core'

export const clipboard = {
  readText: () => isTauri() ? invoke<string>('read_clipboard_text') : navigator.clipboard.readText(),
  writeText: (text: string) => isTauri() ? invoke<void>('write_clipboard_text', { text }) : navigator.clipboard.writeText(text),
}
