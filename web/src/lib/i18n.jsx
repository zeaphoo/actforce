import { createContext, useCallback, useContext, useEffect, useMemo, useState } from 'react'
import en from '../locales/en'
import zh from '../locales/zh'

const STORAGE_KEY = 'actforce-lang'
const DICTS = { en, zh }
const LOCALES = { en: 'en-US', zh: 'zh-CN' }

const I18nContext = createContext(null)

function detectLanguage() {
  try {
    const query = new URLSearchParams(window.location.search).get('lang')
    if (query === 'en' || query === 'zh') return query
  } catch {
    // ignore
  }
  try {
    const stored = localStorage.getItem(STORAGE_KEY)
    if (stored === 'en' || stored === 'zh') return stored
  } catch {
    // ignore
  }
  try {
    const nav = (navigator.language || '').toLowerCase()
    if (nav.startsWith('zh')) return 'zh'
  } catch {
    // ignore
  }
  return 'en'
}

function lookup(dict, key) {
  return key.split('.').reduce((acc, part) => (acc && typeof acc === 'object' ? acc[part] : undefined), dict)
}

function interpolate(template, vars) {
  if (!vars) return template
  return template.replace(/\{\{(\w+)\}\}/g, (_, name) => (vars[name] == null ? '' : String(vars[name])))
}

export function I18nProvider({ children }) {
  const [lang, setLangState] = useState(detectLanguage)

  useEffect(() => {
    document.documentElement.lang = lang === 'zh' ? 'zh-CN' : 'en'
    document.documentElement.dataset.lang = lang
    import('@actforce/file-manager/lib/i18n')
      .then((mod) => mod.default?.changeLanguage?.(lang === 'zh' ? 'zh-CN' : 'en'))
      .catch(() => {
        // file-manager i18n is optional
      })
  }, [lang])

  const setLang = useCallback((next) => {
    if (next !== 'en' && next !== 'zh') return
    setLangState(next)
    try {
      localStorage.setItem(STORAGE_KEY, next)
    } catch {
      // ignore
    }
  }, [])

  const t = useCallback(
    (key, vars) => {
      const value = lookup(DICTS[lang], key) ?? lookup(DICTS.en, key)
      if (typeof value !== 'string') {
        if (import.meta.env.DEV) console.warn(`[i18n] missing key: ${key}`)
        return key
      }
      return interpolate(value, vars)
    },
    [lang],
  )

  const value = useMemo(
    () => ({ lang, setLang, t, locale: LOCALES[lang] }),
    [lang, setLang, t],
  )

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>
}

/**
 * Translate outside React (stores, event handlers, toasts). Reads the language
 * applied to <html data-lang> by I18nProvider.
 */
export function translate(key, vars, lang) {
  const current = lang || (typeof document !== 'undefined' && document.documentElement.dataset.lang) || 'en'
  const value = lookup(DICTS[current] || DICTS.en, key) ?? lookup(DICTS.en, key)
  if (typeof value !== 'string') return key
  return interpolate(value, vars)
}

export function useI18n() {
  const ctx = useContext(I18nContext)
  if (!ctx) throw new Error('useI18n must be used inside I18nProvider')
  return ctx
}
