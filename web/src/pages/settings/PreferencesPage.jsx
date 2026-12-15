import { Check, Languages, Monitor, Moon, Sun } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { useTheme } from '../../lib/theme'
import { cn } from '../../lib/utils'

const THEMES = [
  { value: 'light', icon: Sun },
  { value: 'dark', icon: Moon },
  { value: 'system', icon: Monitor },
]

export default function PreferencesPage() {
  const { t, lang, setLang } = useI18n()
  const { mode, setMode } = useTheme()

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
      </div>
    </div>
  )
}
