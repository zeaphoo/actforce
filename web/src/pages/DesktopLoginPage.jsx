import { useEffect, useRef, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { Loader2, LogIn } from 'lucide-react'
import { useAuth } from '../lib/AuthContext'
import { useAppConfig } from '../lib/AppConfigContext'
import { useI18n } from '../lib/i18n'
import {
  clearDesktopToken,
  markDesktopShell,
  readStoredDesktopToken,
  storeDesktopToken,
  takeFragmentToken,
} from '../lib/desktopLogin'
import { Button } from '../components/ui/button'

/**
 * 桌面自动登录落地页：壳导航到 `/desktop#<token>`，这里用令牌换取 admin 会话。
 * 令牌拿到后立刻从地址栏清除，并记在 sessionStorage 供会话过期时续期。
 */
export default function DesktopLoginPage() {
  const { t } = useI18n()
  const { desktopLogin } = useAuth()
  const { productName } = useAppConfig()
  const navigate = useNavigate()
  const started = useRef(false)
  const [error, setError] = useState('')
  const [token] = useState(() => {
    const fromFragment = takeFragmentToken()
    if (fromFragment) {
      markDesktopShell()
      storeDesktopToken(fromFragment)
      return fromFragment
    }
    return readStoredDesktopToken()
  })

  useEffect(() => {
    if (started.current || !token) return
    started.current = true
    desktopLogin(token)
      .then(() => navigate('/chat', { replace: true }))
      .catch((e) => setError(e?.message || t('desktopLogin.failed')))
  }, [token, desktopLogin, navigate, t])

  const goLogin = () => {
    clearDesktopToken()
    navigate('/login', { replace: true })
  }

  return (
    <div className="flex min-h-screen items-center justify-center bg-surface-1 px-4">
      <div className="w-full max-w-sm rounded-xl border border-border bg-card p-7 text-center shadow-composer">
        <div className="mb-5 flex items-center justify-center gap-2.5">
          <span className="text-[15px] font-semibold tracking-[-0.01em]">{productName}</span>
        </div>
        {!token || error ? (
          <>
            <p className="text-[13px] text-muted-foreground">
              {!token ? t('desktopLogin.missing') : t('desktopLogin.failed')}
            </p>
            {error ? <p className="mt-2 break-words text-[11px] text-destructive">{error}</p> : null}
            <Button className="mt-4 w-full" size="sm" onClick={goLogin}>
              <LogIn className="h-4 w-4" />
              {t('desktopLogin.goLogin')}
            </Button>
          </>
        ) : (
          <div className="flex items-center justify-center gap-2 text-[13px] text-muted-foreground">
            <Loader2 className="h-4 w-4 animate-spin" />
            {t('desktopLogin.signingIn')}
          </div>
        )}
      </div>
    </div>
  )
}
