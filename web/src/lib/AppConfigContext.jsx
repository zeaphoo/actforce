import { createContext, useCallback, useContext, useState, useEffect } from 'react'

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
      
      // 更新页面标题
      if (data.ui?.title) {
        document.title = data.ui.title
      }
      
      // 更新 favicon
      if (data.ui?.favicon_url) {
        const link = document.querySelector("link[rel~='icon']") || document.createElement('link')
        link.rel = 'icon'
        link.href = data.ui.favicon_url
        document.head.appendChild(link)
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
