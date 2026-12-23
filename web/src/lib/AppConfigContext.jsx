import { createContext, useCallback, useContext, useState, useEffect } from 'react'
import { setBaseDocumentTitle, setBaseFavicon } from './favicon-badge'

const AppConfigContext = createContext(null)

const CONFIG_API_URL = '/api/config/app'

// 默认配置（用于加载失败时的回退）
const DEFAULT_CONFIG = {
  product_name: 'ActForce',
  version: '0.0.0',
  release_date: '',
  ui: {
    theme: 'light',
    logo_url: '',
    favicon_url: '',
    title: 'ActForce',
    footer_text: '',
    show_version: true,
  },
  system_state: {
    single_user_mode: false,
    debug_enabled: false,
  },
}

export function AppConfigProvider({ children }) {
  const [config, setConfig] = useState(null)
  const [isLoading, setIsLoading] = useState(true)
  const [error, setError] = useState(null)

  const loadConfig = useCallback(async ({ silent = false } = {}) => {
    if (!silent) {
      setIsLoading(true)
      setError(null)
    }
    try {
      const response = await fetch(CONFIG_API_URL)
      if (!response.ok) {
        throw new Error(`Failed to fetch app config: ${response.status}`)
      }
      
      const data = await response.json()
      setConfig(data)
      
      // Base title/favicon go through favicon-badge so an active unread badge
      // or window-title marker is preserved instead of being overwritten.
      if (data.ui?.title) {
        setBaseDocumentTitle(data.ui.title)
      }
      if (data.ui?.favicon_url) {
        setBaseFavicon(data.ui.favicon_url)
      }
      
    } catch (e) {
      console.error('Failed to load app config:', e)
      if (!silent) {
        setError(e.message)
        // 使用默认配置
        setConfig(DEFAULT_CONFIG)
      }
    } finally {
      if (!silent) setIsLoading(false)
    }
  }, [])

  useEffect(() => {
    loadConfig()
  }, [loadConfig])

  const refreshConfig = useCallback(() => loadConfig({ silent: true }), [loadConfig])

  const value = {
    config: config || DEFAULT_CONFIG,
    isLoading,
    error,
    // 便捷访问器
    productName: config?.product_name || DEFAULT_CONFIG.product_name,
    version: config?.version || DEFAULT_CONFIG.version,
    releaseDate: config?.release_date || DEFAULT_CONFIG.release_date,
    ui: config?.ui || DEFAULT_CONFIG.ui,
    singleUserMode: Boolean(config?.system_state?.single_user_mode),
    debugEnabled: Boolean(config?.system_state?.debug_enabled),
    refreshConfig,
  }

  return (
    <AppConfigContext.Provider value={value}>
      {children}
    </AppConfigContext.Provider>
  )
}

export function useAppConfig() {
  const context = useContext(AppConfigContext)
  if (!context) {
    throw new Error('useAppConfig must be used within an AppConfigProvider')
  }
  return context
}

export default AppConfigContext
