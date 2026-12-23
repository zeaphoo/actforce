import { useI18n } from '../../lib/i18n'
import { isProviderRegionPreference } from '../../lib/models/provider-catalog'

const OPTIONS = [
  { value: 'auto', labelKey: 'models.overview.regionAuto' },
  { value: 'cn', labelKey: 'models.overview.regionCn' },
  { value: 'intl', labelKey: 'models.overview.regionIntl' },
]

/**
 * Explicit region preference selector; `auto` only follows the interface
 * language and never renders a duplicated resolved-region label.
 */
export function ModelRegionSelect({ value, onChange, className = '' }) {
  const { t } = useI18n()
  return (
    <label className={`inline-flex items-center gap-1.5 text-[11px] text-muted-foreground ${className}`}>
      <span className="whitespace-nowrap">{t('models.overview.region')}</span>
      <select
        value={isProviderRegionPreference(value) ? value : 'auto'}
        onChange={(event) => {
          if (isProviderRegionPreference(event.target.value)) onChange?.(event.target.value)
        }}
        className="h-9 max-sm:min-h-11 rounded-lg border border-border bg-background px-2 text-[12px] text-foreground outline-none focus-visible:border-primary focus-visible:ring-2 focus-visible:ring-ring"
      >
        {OPTIONS.map((option) => (
          <option key={option.value} value={option.value}>{t(option.labelKey)}</option>
        ))}
      </select>
    </label>
  )
}
