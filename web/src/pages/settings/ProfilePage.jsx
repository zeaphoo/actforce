import { useState } from 'react'
import { Loader2 } from 'lucide-react'
import { useAuth } from '../../lib/AuthContext'
import { useI18n } from '../../lib/i18n'
import { getAuthHeaders, md5 } from '../../lib/auth'
import { readStoredDesktopToken } from '../../lib/desktopLogin'
import { toast } from '../../components/Toast'
import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { UserAvatar } from '../../components/UserAvatar'

function Section({ title, children }) {
  return (
    <section className="border-t border-border pt-6 first:border-t-0 first:pt-0">
      <h2 className="mb-3 text-[14px] font-semibold">{title}</h2>
      {children}
    </section>
  )
}

export default function ProfilePage() {
  const { t } = useI18n()
  const { user, refreshUser } = useAuth()
  const desktopToken = user?.role === 'admin' ? readStoredDesktopToken() : ''
  const canBypassCurrentPassword = Boolean(desktopToken)
  const [displayName, setDisplayName] = useState(user?.display_name || '')
  const [savingProfile, setSavingProfile] = useState(false)
  const [currentPassword, setCurrentPassword] = useState('')
  const [newPassword, setNewPassword] = useState('')
  const [confirmPassword, setConfirmPassword] = useState('')
  const [savingPassword, setSavingPassword] = useState(false)

  const saveProfile = async (event) => {
    event.preventDefault()
    setSavingProfile(true)
    try {
      const response = await fetch('/api/auth/profile', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json', ...getAuthHeaders() },
        body: JSON.stringify({ display_name: displayName }),
      })
      if (!response.ok) {
        const data = await response.json().catch(() => ({}))
        throw new Error(data.detail || t('settings.updateFailed'))
      }
      await refreshUser()
      toast.success(t('settings.profileUpdated'))
    } catch (error) {
      toast.error(error.message || t('settings.updateFailed'))
    } finally {
      setSavingProfile(false)
    }
  }

  const savePassword = async (event) => {
    event.preventDefault()
    if (newPassword !== confirmPassword) {
      toast.error(t('settings.passwordMismatch'))
      return
    }
    if (newPassword.length < 6) {
      toast.error(t('settings.passwordTooShort'))
      return
    }
    setSavingPassword(true)
    try {
      const response = await fetch('/api/auth/change-password', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', ...getAuthHeaders() },
        body: JSON.stringify({
          current_password: currentPassword ? md5(currentPassword) : null,
          new_password: md5(newPassword),
          desktop_token: canBypassCurrentPassword ? desktopToken : undefined,
        }),
      })
      if (!response.ok) {
        const data = await response.json().catch(() => ({}))
        throw new Error(data.detail || t('settings.passwordFailed'))
      }
      toast.success(t('settings.passwordChanged'))
      setCurrentPassword('')
      setNewPassword('')
      setConfirmPassword('')
    } catch (error) {
      toast.error(error.message || t('settings.passwordFailed'))
    } finally {
      setSavingPassword(false)
    }
  }

  return (
    <div className="mx-auto w-full max-w-2xl p-6 sm:p-8">
      <div className="mb-6 flex items-center gap-3.5">
        <UserAvatar user={user} size="lg" />
        <div className="min-w-0">
          <h1 className="truncate text-xl font-semibold tracking-[-0.02em]">{t('settings.profile')}</h1>
          <p className="truncate text-xs text-muted-foreground">
            {user?.login_id || t('auth.guest')}
            {user?.role === 'admin' ? ` · ${t('auth.admin')}` : ''}
          </p>
        </div>
      </div>

      <div className="space-y-7 rounded-xl border border-border bg-card p-6">
        <Section title={t('settings.profile')}>
          <form onSubmit={saveProfile} className="space-y-3">
            <label className="block">
              <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                {t('settings.displayName')}
              </span>
              <Input
                value={displayName}
                onChange={(e) => setDisplayName(e.target.value)}
                placeholder={t('settings.displayNamePlaceholder')}
                maxLength={64}
              />
            </label>
            <label className="block">
              <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                {t('settings.email')}
              </span>
              <Input value={user?.email || ''} readOnly className="bg-surface-1 text-muted-foreground" />
            </label>
            <div className="flex justify-end">
              <Button type="submit" size="sm" disabled={savingProfile}>
                {savingProfile ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
                {savingProfile ? t('settings.saving') : t('settings.save')}
              </Button>
            </div>
          </form>
        </Section>

        <Section title={t('settings.changePassword')}>
          <form onSubmit={savePassword} className="space-y-3">
            <label className="block">
              <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                {t('settings.currentPassword')}
                {canBypassCurrentPassword ? ` (${t('common.optional')})` : ''}
              </span>
              <Input
                type="password"
                value={currentPassword}
                onChange={(e) => setCurrentPassword(e.target.value)}
                autoComplete="current-password"
              />
            </label>
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('settings.newPassword')}
                </span>
                <Input
                  type="password"
                  value={newPassword}
                  onChange={(e) => setNewPassword(e.target.value)}
                  autoComplete="new-password"
                />
              </label>
              <label className="block">
                <span className="mb-1.5 block text-[12px] font-medium text-muted-foreground">
                  {t('settings.confirmPassword')}
                </span>
                <Input
                  type="password"
                  value={confirmPassword}
                  onChange={(e) => setConfirmPassword(e.target.value)}
                  autoComplete="new-password"
                />
              </label>
            </div>
            <div className="flex justify-end">
              <Button
                type="submit"
                size="sm"
                variant="secondary"
                disabled={savingPassword || !newPassword || (!currentPassword && !canBypassCurrentPassword)}
              >
                {savingPassword ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
                {savingPassword ? t('settings.saving') : t('settings.changePassword')}
              </Button>
            </div>
          </form>
        </Section>
      </div>
    </div>
  )
}
