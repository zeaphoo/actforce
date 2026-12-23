import { Plus, X } from 'lucide-react'
import { useI18n } from '../../lib/i18n'

export const focusRingCls =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background'

export const inputCls =
  'h-8 max-sm:min-h-11 w-full rounded-md border border-border bg-background px-2 text-[12px] text-foreground outline-none placeholder:text-muted-foreground/60 focus-visible:border-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50'

export const areaCls =
  'min-h-[72px] w-full rounded-md border border-border bg-background px-2 py-1.5 font-mono text-[11px] text-foreground outline-none placeholder:text-muted-foreground/60 focus-visible:border-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring'

export const primaryBtnCls =
  `flex min-h-8 max-sm:min-h-11 items-center gap-1.5 rounded-md bg-action px-3 text-[12px] font-medium text-action-foreground hover:bg-action/90 disabled:opacity-50 ${focusRingCls}`

export const secondaryBtnCls =
  `flex min-h-8 max-sm:min-h-11 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-[11px] text-muted-foreground hover:bg-surface-2 hover:text-foreground disabled:opacity-50 ${focusRingCls}`

export const smallSecondaryBtnCls =
  `flex min-h-7 max-sm:min-h-11 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-surface-2 hover:text-foreground disabled:opacity-50 ${focusRingCls}`

export const iconBtnCls =
  `grid h-7 w-7 max-sm:h-11 max-sm:w-11 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground disabled:opacity-50 ${focusRingCls}`

export const softBtnCls =
  `inline-flex min-h-9 max-sm:min-h-11 items-center justify-center gap-1.5 rounded-lg border border-action/35 bg-action/10 px-3 text-[12px] font-medium text-action-text transition-colors hover:bg-action/15 disabled:cursor-not-allowed disabled:opacity-50 ${focusRingCls}`

export const subtleBtnCls =
  `inline-flex min-h-9 max-sm:min-h-11 items-center justify-center gap-1.5 rounded-lg border border-border bg-transparent px-3 text-[12px] font-medium text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50 ${focusRingCls}`

export const softDangerBtnCls =
  `inline-flex min-h-9 max-sm:min-h-11 items-center justify-center gap-1.5 rounded-lg border border-destructive/35 bg-destructive/5 px-3 text-[12px] font-medium text-destructive transition-colors hover:bg-destructive/10 disabled:cursor-not-allowed disabled:opacity-50 ${focusRingCls}`

export const cardCls =
  'rounded-xl border border-border bg-card p-3 shadow-sm transition-colors'

export const chipCls =
  'inline-flex items-center rounded-md border border-border bg-surface-2 px-1.5 py-0.5 text-[10px] font-medium leading-none text-muted-foreground'

export const alertErrorCls =
  'rounded-lg border border-destructive/35 bg-destructive/5 px-3 py-2 text-[12px] text-destructive'

export const alertWarningCls =
  'rounded-lg border border-warning/40 bg-warning/10 px-3 py-2 text-[12px] text-warning'

export const alertInfoCls =
  'rounded-lg border border-border bg-surface-2 px-3 py-2 text-[12px] text-muted-foreground'

export const skeletonCls = 'animate-pulse rounded-lg border border-border bg-surface-2'

export function Field({ label, children, hint }) {
  return (
    <label className="block min-w-0">
      <span className="mb-1 block text-[11px] font-medium text-muted-foreground">{label}</span>
      {children}
      {hint ? <span className="mt-1 block text-[10px] text-muted-foreground">{hint}</span> : null}
    </label>
  )
}

export function Section({ title, description, action, children }) {
  return (
    <section className="space-y-3">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0">
          <h3 className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">{title}</h3>
          {description ? <p className="mt-1 text-[11px] text-muted-foreground">{description}</p> : null}
        </div>
        {action ? <div className="flex shrink-0 items-center gap-1.5">{action}</div> : null}
      </div>
      {children}
    </section>
  )
}

export function Badge({ children, tone = 'muted' }) {
  const tones = {
    muted: 'border-border bg-surface-2 text-muted-foreground',
    primary: 'border-primary/30 bg-primary-soft text-primary-text',
    success: 'border-success/30 bg-success/10 text-success',
    danger: 'border-destructive/30 bg-destructive/10 text-destructive',
  }
  return (
    <span className={`inline-flex h-5 items-center rounded border px-1.5 text-[10px] font-medium leading-none ${tones[tone] || tones.muted}`}>
      {children}
    </span>
  )
}

export function KeyValueEditor({ rows, onChange }) {
  const { t } = useI18n()
  const update = (index, field, value) => {
    onChange(rows.map((row, i) => (i === index ? { ...row, [field]: value } : row)))
  }
  return (
    <div className="space-y-1.5">
      {(rows || []).map((row, index) => (
        <div key={index} className="flex items-center gap-1.5">
          <input
            className={`${inputCls} flex-1`}
            value={row.key}
            onChange={(e) => update(index, 'key', e.target.value)}
            placeholder="Header"
          />
          <input
            className={`${inputCls} flex-[1.4]`}
            value={row.value}
            onChange={(e) => update(index, 'value', e.target.value)}
            placeholder="Value"
          />
          <button
            type="button"
            onClick={() => onChange(rows.filter((_, i) => i !== index))}
            className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
            title={t('common.delete')}
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      ))}
      <button
        type="button"
        onClick={() => onChange([...(rows || []), { key: '', value: '' }])}
        className="flex h-7 items-center gap-1 rounded-md border border-dashed border-border px-2 text-[10px] text-muted-foreground hover:bg-surface-2 hover:text-foreground"
      >
        <Plus className="h-3 w-3" /> {t('models.addHeader')}
      </button>
    </div>
  )
}

export function ThinkingLevelMapEditor({ value, onChange }) {
  const { t } = useI18n()
  const levels = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']
  const unsupportedValue = '__unsupported__'
  return (
    <div className="grid gap-2 sm:grid-cols-2">
      {levels.map((level) => {
        const current = value?.[level] ?? ''
        const unsupported = current === unsupportedValue
        return (
          <div key={level} className="flex items-center gap-1.5">
            <span className="w-12 shrink-0 font-mono text-[10px] text-muted-foreground">{level}</span>
            <input
              className={`${inputCls} h-7 min-w-0 flex-1`}
              value={unsupported ? '' : current}
              disabled={unsupported}
              placeholder={level}
              onChange={(e) => onChange({ ...value, [level]: e.target.value })}
            />
            <label className="flex shrink-0 items-center gap-1 text-[10px] text-muted-foreground">
              <input
                type="checkbox"
                checked={unsupported}
                onChange={(e) => onChange({
                  ...value,
                  [level]: e.target.checked ? unsupportedValue : '',
                })}
              />
              {t('models.unsupported')}
            </label>
          </div>
        )
      })}
    </div>
  )
}
