import { useState } from 'react'
import { Bell, Check, Languages, Lightbulb, Monitor, Moon, Sun, Volume2 } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { useTheme } from '../../lib/theme'
import { cn } from '../../lib/utils'
import { Switch } from '../../components/ui/switch'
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
      <div className="mb-8">
        <h1 className="text-xl font-semibold tracking-[-0.02em]">{t('settings.preferences')}</h1>
        <p className="mt-1 text-[13px] text-muted-foreground">{t('settings.appearance')}</p>
      </div>

      <div className="space-y-8">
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
                    'flex h-20 flex-col items-start justify-between rounded-lg p-3 text-left transition-colors duration-150',
                    active
                      ? 'bg-primary-soft text-foreground'
                      : 'bg-surface-1 text-muted-foreground hover:bg-surface-2/70 hover:text-foreground',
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

        <section>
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
                    'flex items-center gap-3 rounded-lg p-3 text-left transition-colors duration-150',
                    active
                      ? 'bg-primary-soft text-foreground'
                      : 'bg-surface-1 text-muted-foreground hover:bg-surface-2/70 hover:text-foreground',
                  )}
                >
                  <Languages className="h-4 w-4 shrink-0" />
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

        <section>
          <h2 className="text-[14px] font-semibold">{t('settings.thinkingDisplay')}</h2>
          <p className="mb-2 mt-1 text-[12px] text-muted-foreground">{t('settings.thinkingDisplayDescription')}</p>
          <div className="flex w-full items-center gap-3 rounded-lg px-2 py-2.5">
            <Lightbulb className="h-4 w-4 shrink-0 text-muted-foreground" />
            <span className="min-w-0 flex-1 text-[13px] font-medium">
              {t('settings.thinkingExpandedDefault')}
            </span>
            <Switch
              checked={thinkingExpanded}
              onChange={toggleThinkingExpanded}
              label={t('settings.thinkingExpandedDefault')}
            />
          </div>
        </section>

        <section>
          <h2 className="mb-2 text-[14px] font-semibold">{t('settings.notifications')}</h2>
          <div className="space-y-1">
            <div className="flex w-full items-center gap-3 rounded-lg px-2 py-2.5">
              <Bell className="h-4 w-4 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1">
                <span className="block text-[13px] font-medium">{t('settings.notificationBrowser')}</span>
                <span className="block text-[12px] text-muted-foreground">{t('settings.notificationBrowserHint')}</span>
              </span>
              <Switch
                checked={notificationsEnabled}
                onChange={toggleNotifications}
                label={t('settings.notificationBrowser')}
              />
            </div>
            <div className="flex w-full items-center gap-3 rounded-lg px-2 py-2.5">
              <Volume2 className="h-4 w-4 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1">
                <span className="block text-[13px] font-medium">{t('settings.notificationSound')}</span>
                <span className="block text-[12px] text-muted-foreground">{t('settings.notificationSoundHint')}</span>
              </span>
              <Switch
                checked={soundEnabled}
                onChange={toggleSound}
                label={t('settings.notificationSound')}
              />
            </div>
          </div>
        </section>
      </div>
    </div>
  )
}
