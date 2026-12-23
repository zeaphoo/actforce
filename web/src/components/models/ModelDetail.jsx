import { useState } from 'react'
import { ChevronDown, ChevronLeft, Loader2, MoreHorizontal, Sparkles } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from '../ui/dropdown-menu'
import { API_OPTIONS, modelAdvancedSummary } from './helpers'
import {
  Badge,
  Field,
  KeyValueEditor,
  Section,
  ThinkingLevelMapEditor,
  areaCls,
  iconBtnCls,
  inputCls,
  smallSecondaryBtnCls,
} from './ui'

function TestStatus({ state }) {
  if (!state || state.phase === 'idle') return null
  const tone = state.phase === 'running'
    ? 'border-border text-muted-foreground'
    : state.phase === 'success'
      ? 'border-success/30 bg-success/10 text-success'
      : 'border-destructive/30 bg-destructive/5 text-destructive'
  return (
    <div className={`mb-4 flex items-center gap-2 rounded-md border px-3 py-2 text-[11px] ${tone}`} role="status" aria-live="polite">
      {state.phase === 'running' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
      <span className="min-w-0 flex-1">{state.message}</span>
    </div>
  )
}

export function ModelDetail({
  existing,
  provider,
  model,
  form,
  setField,
  testState,
  onTest,
  autofill,
  onAutofill,
  onSetDefault,
  onDelete,
  onBack,
}) {
  const { t } = useI18n()
  const [advancedOpen, setAdvancedOpen] = useState(false)
  const advancedSummary = modelAdvancedSummary(form)
  const advancedConfigured = advancedSummary.length > 0

  return (
    <div>
      <header className="mb-5 flex items-start gap-2">
        <button
          type="button"
          onClick={onBack}
          className="grid h-11 w-11 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground md:hidden"
          title={t('common.back')}
          aria-label={t('common.back')}
        >
          <ChevronLeft className="h-4 w-4" />
        </button>
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-[14px] font-semibold text-foreground">
            {form.name || form.model_id || t('models.model')}
          </h2>
          <p className="mt-0.5 truncate text-[11px] text-muted-foreground">
            {provider?.name || ''}{provider ? ' / ' : ''}{form.model_id || t('models.newModel')}
          </p>
          <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
            {form.reasoning ? <Badge tone="primary">{t('models.reasoning')}</Badge> : null}
            {form.image ? <Badge>{t('models.imageInput')}</Badge> : null}
            {existing && model?.is_default ? <Badge tone="primary">{t('models.defaultModel')}</Badge> : null}
            {existing ? (
              <Badge tone={form.is_enabled ? 'success' : 'muted'}>
                {form.is_enabled ? t('models.enabled') : t('models.disabled')}
              </Badge>
            ) : (
              <Badge tone="muted">{t('models.newModel')}</Badge>
            )}
          </div>
        </div>
        {existing ? (
          <div className="flex shrink-0 items-center gap-1.5">
            <button type="button" onClick={onTest} disabled={testState?.phase === 'running'} className={smallSecondaryBtnCls}>
              {testState?.phase === 'running' ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
              {t('models.test')}
            </button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <button type="button" className={iconBtnCls} title={t('models.moreActions')} aria-label={t('models.moreActions')}>
                  <MoreHorizontal className="h-3.5 w-3.5" />
                </button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-36">
                <DropdownMenuItem
                  onSelect={onSetDefault}
                  disabled={model?.is_default}
                  className="text-[12px]"
                >
                  {t('models.setDefault')}
                </DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  onSelect={onDelete}
                  className="text-[12px] text-destructive focus:bg-destructive/10 focus:text-destructive"
                >
                  {t('common.delete')}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        ) : null}
      </header>

      <TestStatus state={testState} />

      <div className="space-y-6">
        <Section title={t('models.basicSection')}>
          <div className="grid gap-4 md:grid-cols-2">
            <Field label="Model ID">
              <div className="flex gap-1.5">
                <input
                  className={`${inputCls} min-w-0 flex-1`}
                  value={form.model_id}
                  onChange={(e) => setField('model_id', e.target.value)}
                  placeholder="gpt-4.1"
                />
                <button
                  type="button"
                  onClick={onAutofill}
                  disabled={autofill.loading || !form.model_id.trim()}
                  className={smallSecondaryBtnCls}
                  title={t('models.catalogFill')}
                >
                  {autofill.loading
                    ? <Loader2 className="h-3 w-3 animate-spin" />
                    : <Sparkles className="h-3 w-3" />}
                  <span className="hidden sm:inline">{t('models.fillShort')}</span>
                </button>
              </div>
            </Field>
            <Field label={t('models.name')}>
              <input
                className={inputCls}
                value={form.name}
                onChange={(e) => setField('name', e.target.value)}
                placeholder="GPT-4.1"
              />
            </Field>
          </div>
          {autofill.message ? (
            <p className="mt-2 text-[10px] text-muted-foreground">{autofill.message}</p>
          ) : null}
        </Section>

        <Section title={t('models.capabilitySection')}>
          <div className="flex flex-wrap gap-5 text-[12px] text-muted-foreground">
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={form.reasoning} onChange={(e) => setField('reasoning', e.target.checked)} />
              {t('models.reasoning')}
            </label>
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={form.image} onChange={(e) => setField('image', e.target.checked)} />
              {t('models.imageInput')}
            </label>
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={form.is_enabled} onChange={(e) => setField('is_enabled', e.target.checked)} />
              {t('models.modelEnabled')}
            </label>
          </div>
          <div className="mt-4 grid gap-4 md:grid-cols-2">
            <Field label={t('models.contextWindow')}>
              <input
                className={inputCls}
                type="number"
                min="1"
                value={form.context_window}
                onChange={(e) => setField('context_window', e.target.value)}
                placeholder="128000"
              />
            </Field>
            <Field label={t('models.maxTokens')}>
              <input
                className={inputCls}
                type="number"
                min="1"
                value={form.max_tokens}
                onChange={(e) => setField('max_tokens', e.target.value)}
                placeholder="8192"
              />
            </Field>
          </div>
        </Section>

        <Section title={t('models.costSection')} description={t('models.costPerMillion')}>
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
            <Field label={t('models.costInput')}>
              <input className={inputCls} type="number" min="0" step="0.0001" value={form.cost_input} onChange={(e) => setField('cost_input', e.target.value)} />
            </Field>
            <Field label={t('models.costOutput')}>
              <input className={inputCls} type="number" min="0" step="0.0001" value={form.cost_output} onChange={(e) => setField('cost_output', e.target.value)} />
            </Field>
            <Field label={t('models.costCacheRead')}>
              <input className={inputCls} type="number" min="0" step="0.0001" value={form.cost_cache_read} onChange={(e) => setField('cost_cache_read', e.target.value)} />
            </Field>
            <Field label={t('models.costCacheWrite')}>
              <input className={inputCls} type="number" min="0" step="0.0001" value={form.cost_cache_write} onChange={(e) => setField('cost_cache_write', e.target.value)} />
            </Field>
          </div>
        </Section>

        <section className="space-y-3">
          <button
            type="button"
            onClick={() => setAdvancedOpen((open) => !open)}
            aria-expanded={advancedOpen}
            className="flex w-full items-center justify-between gap-3 rounded-md py-0.5 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="min-w-0">
              <span className="block text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
                {t('models.advancedSettings')}
              </span>
              <span className="mt-1 block truncate text-[11px] text-muted-foreground">
                {advancedConfigured
                  ? t('models.advancedConfigured', { items: advancedSummary.length })
                  : t('models.advancedHint')}
              </span>
            </span>
            <ChevronDown className={`h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform ${advancedOpen ? 'rotate-180' : ''}`} />
          </button>

          {advancedOpen ? (
            <div className="space-y-4">
              <div className="grid gap-4 md:grid-cols-2">
                <Field label={t('models.apiOverride')}>
                  <select className={inputCls} value={form.api} onChange={(e) => setField('api', e.target.value)}>
                    <option value="">{t('models.inherit')}</option>
                    {API_OPTIONS.map((option) => (
                      <option key={option.value} value={option.value}>{option.label}</option>
                    ))}
                  </select>
                </Field>
                <Field label={t('models.baseUrlOverride')}>
                  <input
                    className={inputCls}
                    value={form.base_url}
                    onChange={(e) => setField('base_url', e.target.value)}
                    placeholder={provider?.base_url || t('models.inherit')}
                  />
                </Field>
              </div>

              <Field label={t('models.imageMaxBytes')} hint={t('models.imageMaxBytesHint')}>
                <input
                  className={`${inputCls} max-w-xs`}
                  type="number"
                  min="1"
                  value={form.image_max_bytes}
                  onChange={(e) => setField('image_max_bytes', e.target.value)}
                  placeholder="10485760"
                />
              </Field>

              <div>
                <div className="mb-2 text-[11px] font-medium text-muted-foreground">{t('models.thinkingLevelMap')}</div>
                <ThinkingLevelMapEditor
                  value={form.thinking_map}
                  onChange={(value) => setField('thinking_map', value)}
                />
              </div>

              <div className="grid gap-4 md:grid-cols-2">
                <Field label={t('models.headers')}>
                  <KeyValueEditor rows={form.headers} onChange={(rows) => setField('headers', rows)} />
                </Field>
                <Field label={t('models.compat')} hint={t('models.compatHint')}>
                  <textarea
                    className={areaCls}
                    value={form.compat}
                    onChange={(e) => setField('compat', e.target.value)}
                  />
                </Field>
              </div>

              <Field label={t('models.costTiers')}>
                <textarea
                  className={areaCls}
                  value={form.cost_tiers}
                  onChange={(e) => setField('cost_tiers', e.target.value)}
                  placeholder='[{"inputTokensAbove": 200000, "input": 4, "output": 18}]'
                />
              </Field>
            </div>
          ) : null}
        </section>
      </div>
    </div>
  )
}
