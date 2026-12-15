import { useState } from 'react'
import { Navigate, useLocation, useNavigate } from 'react-router-dom'
import { AlertCircle, LogIn, Loader2 } from 'lucide-react'
import { useAuth } from '../lib/AuthContext'
import { useAppConfig } from '../lib/AppConfigContext'
import { useI18n } from '../lib/i18n'
import { Button } from '../components/ui/button'
import { Input } from '../components/ui/input'

export default function LoginPage() {
  const { t } = useI18n()
  const { login, isLoggedIn, isLoading: authLoading } = useAuth()
  const { productName, ui } = useAppConfig()
  const navigate = useNavigate()
  const location = useLocation()
  const [loginId, setLoginId] = useState('')
  const [password, setPassword] = useState('')
  const [error, setError] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const [logoError, setLogoError] = useState(false)
  const logoUrl = ui?.logo_url || '/actforce-logo-a0.svg'

  const from = location.state?.from || '/chat'

  if (!authLoading && isLoggedIn) {
    return <Navigate to={from} replace />
  }

  const submit = async (event) => {
    event.preventDefault()
    setError('')
    if (!loginId.trim() || !password.trim()) {
      setError(t('auth.required'))
      return
    }
    setSubmitting(true)
    try {
      await login(loginId.trim(), password)
      navigate(from, { replace: true })
    } catch (e) {
      setError(e?.message || t('auth.failed'))
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <div className="flex min-h-screen items-center justify-center bg-surface-1 px-4">
      <div className="w-full max-w-sm">
        <div className="mb-7 flex items-center justify-center gap-2.5">
          {!logoError ? (
            <img
              src={logoUrl}
              alt=""
              className="h-7 w-7 shrink-0 object-contain"
              onError={() => setLogoError(true)}
            />
          ) : null}
          <span className="text-[15px] font-semibold tracking-[-0.01em]">{productName}</span>
        </div>

        <div className="rounded-xl border border-border bg-card p-7 shadow-composer">
          <div className="mb-6 flex items-center gap-3">
            <span className="grid h-10 w-10 place-items-center rounded-lg border border-border bg-surface-1 text-foreground">
              <LogIn className="h-4 w-4" />
            </span>
            <div className="min-w-0">
              <h1 className="text-lg font-semibold tracking-[-0.01em]">{t('auth.loginTitle')}</h1>
              <p className="mt-0.5 truncate text-[12px] text-muted-foreground">{t('auth.loginSubtitle')}</p>
            </div>
          </div>

          <form onSubmit={submit} className="space-y-4">
            {error ? (
              <div className="flex items-start gap-2 rounded-lg border border-destructive/20 bg-destructive/10 px-3 py-2.5 text-[12px] text-destructive">
                <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                <span>{error}</span>
              </div>
            ) : null}
            <label className="block">
              <span className="mb-1.5 block text-[12px] font-medium text-foreground">{t('auth.loginId')}</span>
              <Input
                value={loginId}
                onChange={(e) => setLoginId(e.target.value)}
                placeholder={t('auth.loginIdPlaceholder')}
                autoComplete="username"
                autoFocus
                disabled={submitting}
              />
            </label>
            <label className="block">
              <span className="mb-1.5 block text-[12px] font-medium text-foreground">{t('auth.password')}</span>
              <Input
                type="password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder={t('auth.passwordPlaceholder')}
                autoComplete="current-password"
                disabled={submitting}
              />
            </label>
            <Button type="submit" className="mt-1 w-full" disabled={submitting}>
              {submitting ? <Loader2 className="h-4 w-4 animate-spin" /> : <LogIn className="h-4 w-4" />}
              {submitting ? t('auth.signingIn') : t('auth.signIn')}
            </Button>
          </form>

          <p className="mt-5 text-center text-[12px] leading-5 text-muted-foreground">
            {t('auth.anonymousNote')}
          </p>
        </div>
      </div>
    </div>
  )
}
