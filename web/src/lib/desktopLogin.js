/**
 * 桌面自动登录令牌的本地存取（只在当前 webview 会话内有效）。
 *
 * 令牌由桌面壳通过 `/desktop#<token>` 的 fragment 交付；交换成功后会存到
 * sessionStorage，用于当前会话过期时自动续期。显式退出登录会清除它。
 */

export const DESKTOP_TOKEN_KEY = 'actforce.desktop_token'
export const DESKTOP_SHELL_KEY = 'actforce.desktop_shell'

/** 读取并清除 URL fragment（令牌不留在地址栏 / 历史里）。 */
export function takeFragmentToken() {
  const raw = window.location.hash.replace(/^#/, '')
  if (window.location.pathname === '/desktop') {
    window.history.replaceState(null, '', window.location.pathname + window.location.search)
  }
  return raw ? decodeURIComponent(raw) : ''
}

export function readStoredDesktopToken() {
  try {
    return window.sessionStorage.getItem(DESKTOP_TOKEN_KEY) || ''
  } catch {
    return ''
  }
}

export function storeDesktopToken(token) {
  try {
    if (token) window.sessionStorage.setItem(DESKTOP_TOKEN_KEY, token)
  } catch {
    /* 隐私模式等场景忽略 */
  }
}

export function clearDesktopToken() {
  try {
    window.sessionStorage.removeItem(DESKTOP_TOKEN_KEY)
  } catch {
    /* 同上 */
  }
}

export function markDesktopShell() {
  try {
    window.localStorage.setItem(DESKTOP_SHELL_KEY, '1')
  } catch {
    /* 同上 */
  }
}

export function isDesktopShell() {
  try {
    return window.localStorage.getItem(DESKTOP_SHELL_KEY) === '1'
  } catch {
    return false
  }
}
