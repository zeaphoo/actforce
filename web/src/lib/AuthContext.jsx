import { createContext, useContext, useState, useEffect, useCallback } from 'react'
import {
  login as apiLogin,
  desktopLogin as apiDesktopLogin,
  logout as apiLogout,
  getCurrentUser,
  getStoredIdentity,
  getStoredUser,
  getStoredToken,
  getAuthHeaders,
  clearAuthStorage,
  handleApiResponse,
  AUTH_EXPIRED_EVENT,
} from './auth'
import { clearDesktopToken, readStoredDesktopToken } from './desktopLogin'

const AuthContext = createContext(null)

export function AuthProvider({ children }) {
  const [user, setUser] = useState(getStoredUser())
  const [identityId, setIdentityId] = useState(getStoredIdentity())
  const [isLoading, setIsLoading] = useState(true)
  const [error, setError] = useState(null)
  const [showSessionExpired, setShowSessionExpired] = useState(false)

  const applySession = useCallback((result) => {
    if (result?.user) {
      setUser(result.user)
    }
    if (result?.identity_id) {
      setIdentityId(result.identity_id)
    }
  }, [])

  // 桌面模式：会话失效时用 sessionStorage 中的桌面令牌重新换取 admin 会话。
  const tryDesktopRecovery = useCallback(async () => {
    const desktopToken = readStoredDesktopToken()
    if (!desktopToken) return false
    try {
      const result = await apiDesktopLogin(desktopToken)
      applySession(result)
      setShowSessionExpired(false)
      return true
    } catch {
      return false
    }
  }, [applySession])

  const handleUnauthorized = useCallback(async () => {
    if (await tryDesktopRecovery()) {
      return
    }
    clearAuthStorage()
    setUser(null)
    setIdentityId(null)
    setShowSessionExpired(true)
    setTimeout(() => setShowSessionExpired(false), 3000)
  }, [tryDesktopRecovery])

  // Restore session on mount. There is no anonymous mode: no valid session
  // means the router sends the user to /login.
  useEffect(() => {
    const init = async () => {
      try {
        setIsLoading(true)
        setError(null)

        if (getStoredToken()) {
          try {
            const result = await getCurrentUser()
            if (result?.user) {
              applySession(result)
              return
            }
          } catch (e) {
            console.warn('Failed to restore user session:', e)
          }
        }

        if (await tryDesktopRecovery()) {
          return
        }

        clearAuthStorage()
        setUser(null)
        setIdentityId(null)
      } catch (e) {
        console.error('Failed to initialize auth:', e)
        setError(e.message)
      } finally {
        setIsLoading(false)
      }
    }

    init()
  }, [applySession, tryDesktopRecovery])

  // Any protected API wrapper that still gets 401 after a refresh attempt
  // reports it here so the UI drops the stale session instead of silently
  // showing HTTP 401 errors while looking logged in.
  useEffect(() => {
    if (typeof window === 'undefined') return undefined
    const onExpired = () => { void handleUnauthorized() }
    window.addEventListener(AUTH_EXPIRED_EVENT, onExpired)
    return () => window.removeEventListener(AUTH_EXPIRED_EVENT, onExpired)
  }, [handleUnauthorized])

  const login = useCallback(async (loginId, password) => {
    try {
      setIsLoading(true)
      setError(null)

      const result = await apiLogin(loginId, password)
      applySession(result)
      return result
    } catch (e) {
      setError(e.message)
      throw e
    } finally {
      setIsLoading(false)
    }
  }, [applySession])

  const desktopLogin = useCallback(async (token) => {
    const result = await apiDesktopLogin(token)
    applySession(result)
    return result
  }, [applySession])

  const logout = useCallback(async () => {
    try {
      setIsLoading(true)
      await apiLogout()
    } catch (e) {
      console.error('Logout error:', e)
    } finally {
      clearDesktopToken()
      clearAuthStorage()
      setUser(null)
      setIdentityId(null)
      setIsLoading(false)
    }
  }, [])

  const refreshUser = useCallback(async () => {
    try {
      const result = await getCurrentUser()
      if (result?.user) {
        applySession(result)
      } else {
        await handleUnauthorized()
      }
      return result
    } catch (e) {
      console.error('Failed to refresh user:', e)
      await handleUnauthorized()
      return null
    }
  }, [applySession, handleUnauthorized])

  const value = {
    user,
    identityId,
    isLoading,
    error,
    isLoggedIn: !!user && !!getStoredToken(),
    showSessionExpired,
    login,
    desktopLogin,
    logout,
    refreshUser,
    handleUnauthorized,
    handleApiResponse,
    getAuthHeaders,
  }

  return (
    <AuthContext.Provider value={value}>
      {children}
    </AuthContext.Provider>
  )
}

export function useAuth() {
  const context = useContext(AuthContext)
  if (!context) {
    throw new Error('useAuth must be used within an AuthProvider')
  }
  return context
}

export default AuthContext
