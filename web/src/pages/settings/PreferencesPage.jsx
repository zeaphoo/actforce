import { useState } from 'react'
import { Bell, Check, Languages, Lightbulb, Monitor, Moon, Sun, Volume2 } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { useTheme } from '../../lib/theme'
import { cn } from '../../lib/utils'
import {
  getNotificationsEnabled,
  getSoundEnabled,
  setNotificationsEnabled,
  setSoundEnabled,
} from '../../lib/notification-preferences'
import {
  isThinkingExpandedByDefault,
  setThinkingExpandedByDefault,
} from '../../lib/agent/thinking-expansion-preference.js'

const THEMES = [
  { value: 'light', icon: Sun },
  { value: 'dark', icon: Moon },
  { value: 'system', icon: Monitor },
]

export default function PreferencesPage() {
  const { t, lang, setLang } = useI18n()
  const { mode, setMode } = useTheme()
  const [notificationsEnabled, setNotificationsState] = useState(() => getNotificationsEnabled())
  const [soundEnabled, setSoundState] = useState(() => getSoundEnabled())
  const [thinkingExpanded, setThinkingExpandedState] = useState(() => isThinkingExpandedByDefault())

  const toggleNotifications = () => {
    const next = !notificationsEnabled
    setNotificationsState(next)
    setNotificationsEnabled(next)
    if (next && typeof window !== 'undefined' && 'Notification' in window) {
      try {
        if (window.Notification.permission === 'default') {
          void window.Notification.requestPermission?.().catch?.(() => {})
        }
      } catch {
        // Permission prompts are optional; the toggle itself still saves.
      }
    }
  }

  const toggleSound = () => {
    const next = !soundEnabled
    setSoundState(next)
    setSoundEnabled(next)
  }

  const toggleThinkingExpanded = () => {
    const next = !thinkingExpanded
    setThinkingExpandedState(next)
    setThinkingExpandedByDefault(next)
  }

  return (
    <div className="mx-auto w-full max-w-2xl p-6 sm:p-8">
      <h1 className="mb-1 text-xl font-semibold tracking-[-0.02em]">{t('settings.preferences')}</h1>
      <p className="mb-6 text-[13px] text-muted-foreground">{t('settings.appearance')}</p>

      <div className="space-y-7 rounded-xl border border-border bg-card p-6">
        <section>
          <h2 className="mb-3 text-[14px] font-semibold">{t('settings.theme')}</h2>
          <div className="grid gap-2 sm:grid-cols-3">
            {THEMES.map((item) => {
              const Icon = item.icon
              const active = mode === item.value
              return (
                <button
                  key={item.value}
                  type="button"
                  onClick={() => setMode(item.value)}
                  className={cn(
                    'flex h-20 flex-col items-start justify-between rounded-lg border p-3 text-left transition-colors duration-150',
                    active
                      ? 'border-foreground/30 bg-surface-2 text-foreground'
                      : 'border-border bg-background text-muted-foreground hover:border-border-strong hover:bg-surface-1 hover:text-foreground',
                  )}
                >
                  <span className="flex w-full items-center justify-between">
                    <Icon className="h-4 w-4" />
                    {active ? <Check className="h-3.5 w-3.5 text-primary-text" /> : null}
                  </span>
                  <span className="text-[13px] font-medium">{t(`theme.${item.value}`)}</span>
                </button>
              )
            })}
          </div>
        </section>

        <section className="border-t border-border pt-5">
          <h2 className="mb-3 text-[14px] font-semibold">{t('settings.language')}</h2>
          <div className="grid gap-2 sm:grid-cols-2">
            {[
              { value: 'en', label: 'English', hint: 'English (US)' },
              { value: 'zh', label: '简体中文', hint: 'Chinese (Simplified)' },
            ].map((item) => {
              const active = lang === item.value
              return (
                <button
                  key={item.value}
                  type="button"
                  onClick={() => setLang(item.value)}
                  className={cn(
                    'flex items-center gap-3 rounded-lg border p-3 text-left transition-colors duration-150',
                    active
                      ? 'border-foreground/30 bg-surface-2'
                      : 'border-border bg-background hover:border-border-strong hover:bg-surface-1',
                  )}
                >
                  <Languages className="h-4 w-4 shrink-0 text-muted-foreground" />
                  <span className="min-w-0 flex-1">
                    <span className="block text-[13px] font-medium">{item.label}</span>
                    <span className="block text-[12px] text-muted-foreground">{item.hint}</span>
                  </span>
                  {active ? <Check className="h-3.5 w-3.5 shrink-0 text-primary-text" /> : null}
                </button>
              )
            })}
          </div>
        </section>

        <section className="border-t border-border pt-5">
          <h2 className="mb-1 text-[14px] font-semibold">{t('settings.thinkingDisplay')}</h2>
          <p className="mb-3 text-[12px] text-muted-foreground">{t('settings.thinkingDisplayDescription')}</p>
          <button
            type="button"
            role="switch"
            aria-checked={thinkingExpanded}
            onClick={toggleThinkingExpanded}
            className={cn(
              'flex w-full items-center gap-3 rounded-lg border p-3 text-left transition-colors duration-150',
              thinkingExpanded
                ? 'border-foreground/30 bg-surface-2'
                : 'border-border bg-background hover:border-border-strong hover:bg-surface-1',
            )}
          >
            <Lightbulb className="h-4 w-4 shrink-0 text-muted-foreground" />
            <span className="min-w-0 flex-1">
              <span className="block text-[13px] font-medium">{t('settings.thinkingExpandedDefault')}</span>
            </span>
            <span
              className={cn(
                'relative h-5 w-9 shrink-0 rounded-full transition-colors',
                thinkingExpanded ? 'bg-primary' : 'bg-surface-2',
              )}
            >
              <span
                className={cn(
                  'absolute top-0.5 h-4 w-4 rounded-full bg-card shadow transition-transform',
                  thinkingExpanded ? 'translate-x-[18px]' : 'translate-x-0.5',
                )}
              />
            </span>
          </button>
        </section>

        <section className="border-t border-border pt-5">
          <h2 className="mb-3 text-[14px] font-semibold">{t('settings.notifications')}</h2>
          <div className="space-y-2">
            <button
              type="button"
              role="switch"
              aria-checked={notificationsEnabled}
              onClick={toggleNotifications}
              className={cn(
                'flex w-full items-center gap-3 rounded-lg border p-3 text-left transition-colors duration-150',
                notificationsEnabled
                  ? 'border-foreground/30 bg-surface-2'
                  : 'border-border bg-background hover:border-border-strong hover:bg-surface-1',
              )}
            >
              <Bell className="h-4 w-4 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1">
                <span className="block text-[13px] font-medium">{t('settings.notificationBrowser')}</span>
                <span className="block text-[12px] text-muted-foreground">{t('settings.notificationBrowserHint')}</span>
              </span>
              <span
                className={cn(
                  'relative h-5 w-9 shrink-0 rounded-full transition-colors',
                  notificationsEnabled ? 'bg-primary' : 'bg-surface-2',
                )}
              >
                <span
                  className={cn(
                    'absolute top-0.5 h-4 w-4 rounded-full bg-card shadow transition-transform',
                    notificationsEnabled ? 'translate-x-[18px]' : 'translate-x-0.5',
                  )}
                />
              </span>
            </button>
            <button
              type="button"
              role="switch"
              aria-checked={soundEnabled}
              onClick={toggleSound}
              className={cn(
                'flex w-full items-center gap-3 rounded-lg border p-3 text-left transition-colors duration-150',
                soundEnabled
                  ? 'border-foreground/30 bg-surface-2'
                  : 'border-border bg-background hover:border-border-strong hover:bg-surface-1',
              )}
            >
              <Volume2 className="h-4 w-4 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1">
                <span className="block text-[13px] font-medium">{t('settings.notificationSound')}</span>
                <span className="block text-[12px] text-muted-foreground">{t('settings.notificationSoundHint')}</span>
              </span>
              <span
                className={cn(
                  'relative h-5 w-9 shrink-0 rounded-full transition-colors',
                  soundEnabled ? 'bg-primary' : 'bg-surface-2',
                )}
              >
                <span
                  className={cn(
                    'absolute top-0.5 h-4 w-4 rounded-full bg-card shadow transition-transform',
                    soundEnabled ? 'translate-x-[18px]' : 'translate-x-0.5',
                  )}
                />
              </span>
            </button>
          </div>
        </section>
      </div>
    </div>
  )
}
