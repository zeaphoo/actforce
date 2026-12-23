import { useEffect, useRef, useState } from 'react'
import { Check, ChevronDown, Loader2, Upload } from 'lucide-react'
import { useAuth } from '../../lib/AuthContext'
import { useI18n } from '../../lib/i18n'
import { getAuthHeaders, md5 } from '../../lib/auth'
import { readStoredDesktopToken } from '../../lib/desktopLogin'
import { toast } from '../../components/Toast'
import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { UserAvatar } from '../../components/UserAvatar'
import { AvatarCropDialog } from '../../components/AvatarCropDialog'
import {
  AVATAR_ACCEPT,
  AVATAR_MAX_FILE_BYTES,
  isSupportedAvatarFile,
} from '../../lib/avatar'

function Section({ title, children }) {
  return (
    <section>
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
  const [avatarUrl, setAvatarUrl] = useState(user?.avatar_url || '')
  const [avatarBusy, setAvatarBusy] = useState(false)
  const [cropSource, setCropSource] = useState(null)
  const [savingProfile, setSavingProfile] = useState(false)
  const [passwordOpen, setPasswordOpen] = useState(false)
  const [currentPassword, setCurrentPassword] = useState('')
  const [newPassword, setNewPassword] = useState('')
  const [confirmPassword, setConfirmPassword] = useState('')
  const [savingPassword, setSavingPassword] = useState(false)
  const avatarInputRef = useRef(null)
  const cropUrlRef = useRef(null)

  useEffect(() => {
    setAvatarUrl(user?.avatar_url || '')
  }, [user?.avatar_url])

  useEffect(() => () => {
    if (cropUrlRef.current) {
      URL.revokeObjectURL(cropUrlRef.current)
      cropUrlRef.current = null
    }
  }, [])

  const closeCropper = () => {
    if (cropUrlRef.current) {
      URL.revokeObjectURL(cropUrlRef.current)
      cropUrlRef.current = null
    }
    setCropSource(null)
  }

  const handleAvatarChange = async (event) => {
    const file = event.target.files?.[0]
    event.target.value = ''
    if (!file) return
    if (!isSupportedAvatarFile(file)) {
      toast.error(t('settings.avatarTypeError'))
      return
    }
    if (file.size > AVATAR_MAX_FILE_BYTES) {
      toast.error(t('settings.avatarTooLarge'))
      return
    }
    if (cropUrlRef.current) {
      URL.revokeObjectURL(cropUrlRef.current)
    }
    const objectUrl = URL.createObjectURL(file)
    cropUrlRef.current = objectUrl
    setCropSource({ url: objectUrl, type: file.type })
  }

  const savedAvatarUrl = user?.avatar_url || ''
  const avatarDirty = avatarUrl !== savedAvatarUrl

  const persistAvatar = async () => {
    setAvatarBusy(true)
    try {
      const response = await fetch('/api/auth/profile', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json', ...getAuthHeaders() },
        body: JSON.stringify({ avatar_url: avatarUrl }),
      })
      if (!response.ok) {
        const data = await response.json().catch(() => ({}))
        throw new Error(data.detail || t('settings.avatarUpdateFailed'))
      }
      await refreshUser()
      toast.success(t('settings.avatarUpdated'))
    } catch (error) {
      toast.error(error.message || t('settings.avatarUpdateFailed'))
    } finally {
      setAvatarBusy(false)
    }
  }

  const handleCropConfirm = (nextAvatar) => {
    setAvatarUrl(nextAvatar)
    closeCropper()
  }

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
      setPasswordOpen(false)
    } catch (error) {
      toast.error(error.message || t('settings.passwordFailed'))
    } finally {
      setSavingPassword(false)
    }
  }

  return (
    <div className="mx-auto w-full max-w-2xl p-6 sm:p-8">
      <div className="mb-8 flex flex-wrap items-center gap-5">
        <UserAvatar
          user={{ ...user, display_name: displayName, avatar_url: avatarUrl }}
          size="2xl"
        />
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-xl font-semibold tracking-[-0.02em]">{t('settings.profile')}</h1>
          <p className="truncate text-xs text-muted-foreground">
            {user?.login_id || t('auth.guest')}
            {user?.role === 'admin' ? ` · ${t('auth.admin')}` : ''}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <input
            ref={avatarInputRef}
            type="file"
            accept={AVATAR_ACCEPT}
            className="hidden"
            onChange={(event) => void handleAvatarChange(event)}
          />
          <Button
            type="button"
            size="sm"
            variant="outlineAction"
            disabled={avatarBusy || savingProfile}
            title={t('settings.avatarHint')}
            onClick={() => avatarInputRef.current?.click()}
          >
            {avatarBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Upload className="h-3.5 w-3.5" />}
            {avatarUrl ? t('settings.changeAvatar') : t('settings.uploadAvatar')}
          </Button>
          {avatarUrl ? (
            <Button
              type="button"
              size="sm"
              variant="secondary"
              disabled={avatarBusy || savingProfile}
              onClick={() => setAvatarUrl('')}
            >
              {t('settings.removeAvatar')}
            </Button>
          ) : null}
          {avatarDirty ? (
            <Button
              type="button"
              size="sm"
              variant="outlineAction"
              className="border-primary bg-primary text-primary-foreground hover:bg-primary/90"
              disabled={avatarBusy || savingProfile}
              onClick={() => void persistAvatar()}
            >
              {avatarBusy
                ? <Loader2 className="h-3.5 w-3.5 animate-spin" />
                : <Check className="h-3.5 w-3.5" />}
              {avatarBusy ? t('settings.saving') : t('settings.saveAvatar')}
            </Button>
          ) : null}
        </div>
      </div>

      <div className="space-y-8">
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
              <Button type="submit" size="sm" variant="outlineAction" disabled={savingProfile || avatarBusy}>
                {savingProfile ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
                {savingProfile ? t('settings.saving') : t('settings.save')}
              </Button>
            </div>
          </form>
        </Section>

        <section>
          <button
            type="button"
            onClick={() => setPasswordOpen((open) => !open)}
            aria-expanded={passwordOpen}
            aria-controls="change-password-form"
            className="flex w-full items-center justify-between gap-3 rounded-lg py-1 text-left transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="min-w-0">
              <span className="block text-[14px] font-semibold text-foreground">
                {t('settings.changePassword')}
              </span>
              {!passwordOpen ? (
                <span className="mt-0.5 block text-[12px] text-muted-foreground">
                  {t('settings.changePasswordHint')}
                </span>
              ) : null}
            </span>
            <ChevronDown
              className={`h-4 w-4 shrink-0 text-muted-foreground transition-transform ${passwordOpen ? 'rotate-180' : ''}`}
            />
          </button>
          {passwordOpen ? (
            <form id="change-password-form" onSubmit={savePassword} className="mt-4 space-y-3">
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
                  variant="outlineAction"
                  disabled={savingPassword || !newPassword || (!currentPassword && !canBypassCurrentPassword)}
                >
                  {savingPassword ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
                  {savingPassword ? t('settings.saving') : t('settings.changePassword')}
                </Button>
              </div>
            </form>
          ) : null}
        </section>
      </div>

      {cropSource ? (
        <AvatarCropDialog
          key={cropSource.url}
          open
          imageUrl={cropSource.url}
          fileType={cropSource.type}
          onCancel={closeCropper}
          onConfirm={handleCropConfirm}
        />
      ) : null}
    </div>
  )
}
