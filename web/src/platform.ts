declare global {
  interface Window { __CUTTLEFISH_PLATFORM__?: 'macos' | 'linux' | 'windows'; __CUTTLEFISH_SCREENSHOT__?: boolean }
}
export const isMac = window.__CUTTLEFISH_PLATFORM__ ? window.__CUTTLEFISH_PLATFORM__ === 'macos' : /mac/i.test(navigator.platform)
export const screenshot = window.__CUTTLEFISH_SCREENSHOT__ === true
