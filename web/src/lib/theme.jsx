import { createContext, useContext, useEffect, useMemo, useState } from 'react'

const STORAGE_KEY = 'actforce-theme'
const MODES = ['light', 'dark', 'system']

const ThemeContext = createContext(null)

function systemPrefersDark() {
  try {
    return window.matchMedia('(prefers-color-scheme: dark)').matches
  } catch {
    return false
  }
}

function readStoredMode() {
  try {
    const value = localStorage.getItem(STORAGE_KEY)
    return MODES.includes(value) ? value : 'system'
  } catch {
    return 'system'
  }
}

function applyTheme(mode) {
  const resolved = mode === 'system' ? (systemPrefersDark() ? 'dark' : 'light') : mode
  const root = document.documentElement
  root.classList.toggle('dark', resolved === 'dark')
  root.dataset.theme = mode
  root.style.colorScheme = resolved
}

export function ThemeProvider({ children }) {
  const [mode, setModeState] = useState(readStoredMode)
  const [systemDark, setSystemDark] = useState(systemPrefersDark)

  useEffect(() => {
    applyTheme(mode)
  }, [mode])

  useEffect(() => {
    if (mode !== 'system') return undefined
    let media
    try {
      media = window.matchMedia('(prefers-color-scheme: dark)')
    } catch {
      return undefined
    }
    const onChange = () => {
      setSystemDark(systemPrefersDark())
      applyTheme('system')
    }
    // Chrome 84: MediaQueryList.addEventListener is not available
    if (typeof media.addEventListener === 'function') {
      media.addEventListener('change', onChange)
      return () => media.removeEventListener('change', onChange)
    }
    media.addListener(onChange)
    return () => media.removeListener(onChange)
  }, [mode])

  const value = useMemo(() => {
    const setMode = (next) => {
      if (!MODES.includes(next)) return
      setModeState(next)
      try {
        localStorage.setItem(STORAGE_KEY, next)
      } catch {
        // ignore
      }
    }
    const resolved = mode === 'system' ? (systemDark ? 'dark' : 'light') : mode
    return { mode, resolved, setMode, modes: MODES }
  }, [mode, systemDark])

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>
}

export function useTheme() {
  const ctx = useContext(ThemeContext)
  if (!ctx) throw new Error('useTheme must be used inside ThemeProvider')
  return ctx
}

export { MODES as THEME_MODES }
