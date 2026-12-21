import { useState } from 'react'
import { ChevronDown, ChevronLeft, Eye, EyeOff, Loader2, MoreHorizontal } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from '../ui/dropdown-menu'
import { ProviderIcon } from '../ProviderIcon'
import { API_OPTIONS, providerModelStats } from './helpers'
import {
  Badge,
  Field,
  KeyValueEditor,
  Section,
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
      ? 'border-emerald-500/30 bg-emerald-500/5 text-emerald-600'
      : 'border-destructive/30 bg-destructive/5 text-destructive'
  return (
    <div className={`mb-4 flex items-center gap-2 rounded-md border px-3 py-2 text-[11px] ${tone}`}>
      {state.phase === 'running' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
      <span className="min-w-0 flex-1">{state.message}</span>
    </div>
  )
}

function ApiKeyField({
  value,
  onChange,
  hint,
  placeholder,
  configured,
  clearRequested,
  onRequestClear,
  onCancelClear,
  hideLabel = false,
}) {
  const { t } = useI18n()
  const [showKey, setShowKey] = useState(false)
  const content = (
    <>
      <div className="flex gap-1.5">
        <div className="relative min-w-0 flex-1">
          <input
            className={`${inputCls} pr-8`}
            type={showKey ? 'text' : 'password'}
            value={value}
            onChange={(e) => onChange(e.target.value)}
            autoComplete="off"
            placeholder={placeholder}
          />
          <button
            type="button"
            onClick={() => setShowKey((current) => !current)}
            className="absolute right-1 top-1/2 grid h-6 w-6 -translate-y-1/2 place-items-center rounded-sm text-muted-foreground hover:bg-surface-2 hover:text-foreground"
            title={showKey ? t('models.hideKey') : t('models.showKey')}
          >
            {showKey ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
          </button>
        </div>
        {configured ? (
          <button
            type="button"
            onClick={clearRequested ? onCancelClear : onRequestClear}
            className={smallSecondaryBtnCls}
          >
            {clearRequested ? t('models.keepKey') : t('models.clearKey')}
          </button>
        ) : null}
      </div>
      {clearRequested ? (
        <span className="mt-1 block text-[10px] text-destructive">{t('models.keyWillClear')}</span>
      ) : null}
      {hideLabel && hint ? <span className="mt-1 block text-[10px] text-muted-foreground">{hint}</span> : null}
    </>
  )
  if (hideLabel) return <div className="min-w-0">{content}</div>
  return <Field label="API Key" hint={hint}>{content}</Field>
}

export function ProviderDetail({
  existing,
  provider,
  form,
  setField,
  preset,
  matchedPreset,
  apiKeyClear,
  onRequestClearKey,
  onCancelClearKey,
  testState,
  onTest,
  onOpenAddModels,
  onBatchEnabled,
  onDelete,
  onBack,
}) {
  const { t } = useI18n()
  const builtinPreset = preset || matchedPreset
  const isBuiltin = Boolean(builtinPreset)
  const [connectionOpen, setConnectionOpen] = useState(false)
  const [requestOpen, setRequestOpen] = useState(false)
  const stats = provider ? providerModelStats(provider) : { enabled: 0, total: 0 }
  const hasAdvancedRequest = (form.headers?.some((row) => (row.key || '').trim()) || (form.compat || '').trim() !== '{}')
  const configured = Boolean(existing && provider?.api_key_set && !apiKeyClear)

  const keyCount = builtinPreset?.models?.length || provider?.models?.length || 0
  const keyDescription = !existing
    ? (keyCount > 0
      ? t('models.apiKeyEnableModels', { count: keyCount })
      : t('models.apiKeyEnableGeneric'))
    : provider?.api_key_set
      ? t('models.apiKeyConfiguredHint')
      : (keyCount > 0
        ? t('models.apiKeyEnableModels', { count: keyCount })
        : t('models.apiKeyEnableGeneric'))

  const apiKeyField = (
    <ApiKeyField
      value={form.api_key}
      onChange={(value) => {
        setField('api_key', value)
        onCancelClearKey?.()
      }}
      hint={existing && provider?.api_key_set
        ? t('models.keyKeepHint', { hint: provider.api_key_hint || '••••' })
        : t('models.apiKeyHint')}
      placeholder={existing && provider?.api_key_set ? '••••••••' : 'sk-...'}
      configured={Boolean(existing && provider?.api_key_set)}
      clearRequested={apiKeyClear}
      onRequestClear={onRequestClearKey}
      onCancelClear={onCancelClearKey}
      hideLabel={isBuiltin}
    />
  )

  const connectionFields = (
    <div className="grid gap-4 md:grid-cols-2">
      <Field label={t('models.name')}>
        <input
          className={inputCls}
          value={form.name}
          onChange={(e) => setField('name', e.target.value)}
          placeholder="OpenAI"
        />
      </Field>
      <Field label={t('models.api')}>
        <select
          className={inputCls}
          value={form.api}
          onChange={(e) => setField('api', e.target.value)}
        >
          {API_OPTIONS.map((option) => (
            <option key={option.value} value={option.value}>{option.label}</option>
          ))}
        </select>
      </Field>
      <div className="md:col-span-2">
        <Field label="Base URL" hint={t('models.baseUrlHint')}>
          <input
            className={inputCls}
            value={form.base_url}
            onChange={(e) => setField('base_url', e.target.value)}
            placeholder="https://api.openai.com/v1"
          />
        </Field>
      </div>
      <div className="md:col-span-2">
        <Field label={t('models.headers')}>
          <KeyValueEditor rows={form.headers} onChange={(rows) => setField('headers', rows)} />
        </Field>
      </div>
      <div className="md:col-span-2">
        <Field label={t('models.compat')} hint={t('models.compatHint')}>
          <textarea
            className={areaCls}
            value={form.compat}
            onChange={(e) => setField('compat', e.target.value)}
          />
        </Field>
      </div>
    </div>
  )

  return (
    <div>
      <header className="mb-5 flex items-start gap-2">
        <button
          type="button"
          onClick={onBack}
          className="grid h-8 w-8 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground md:hidden"
          title={t('common.back')}
        >
          <ChevronLeft className="h-4 w-4" />
        </button>
        <span className="hidden h-9 w-9 shrink-0 place-items-center sm:grid">
          <ProviderIcon
            id={builtinPreset?.id || provider?.id || form.name}
            name={form.name || provider?.name || builtinPreset?.name}
            size={24}
          />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <h2 className="truncate text-[14px] font-semibold text-foreground">
              {form.name || provider?.name || builtinPreset?.name || t('models.addProvider')}
            </h2>
            {existing ? (
              <Badge tone={form.is_enabled ? 'success' : 'muted'}>
                {form.is_enabled ? t('models.enabled') : t('models.disabled')}
              </Badge>
            ) : null}
          </div>
          <p className="mt-0.5 truncate text-[11px] text-muted-foreground">
            {isBuiltin
              ? (existing
                ? t('models.manageModelsSummary', { enabled: stats.enabled, total: stats.total })
                : t('models.builtinProviderHint'))
              : (form.base_url || t('models.providerSubtitleEmpty'))}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {existing ? (
            <button type="button" onClick={onTest} disabled={testState?.phase === 'running'} className={smallSecondaryBtnCls}>
              {testState?.phase === 'running' ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
              {t('models.testConnection')}
            </button>
          ) : null}
        </div>
      </header>

      <TestStatus state={testState} />

      <div className="space-y-6">
        {isBuiltin ? (
          <Section
            title="API Key"
            description={keyDescription}
            action={existing ? (
              <Badge tone={configured ? 'success' : 'muted'}>
                {configured ? t('models.apiKeyConfigured') : t('models.apiKeyNotConfigured')}
              </Badge>
            ) : null}
          >
            {apiKeyField}
            <label className="mt-3 flex items-center gap-2 text-[12px] text-muted-foreground">
              <input
                type="checkbox"
                checked={form.is_enabled}
                onChange={(e) => setField('is_enabled', e.target.checked)}
              />
              {t('models.providerEnabled')}
            </label>
          </Section>
        ) : (
          <Section title={t('models.connectionSection')}>
            <div className="grid gap-4 md:grid-cols-2">
              <Field label={t('models.name')}>
                <input
                  className={inputCls}
                  value={form.name}
                  onChange={(e) => setField('name', e.target.value)}
                  placeholder="OpenAI"
                />
              </Field>
              <Field label={t('models.api')}>
                <select
                  className={inputCls}
                  value={form.api}
                  onChange={(e) => setField('api', e.target.value)}
                >
                  {API_OPTIONS.map((option) => (
                    <option key={option.value} value={option.value}>{option.label}</option>
                  ))}
                </select>
              </Field>
              <div className="md:col-span-2">
                <Field label="Base URL" hint={t('models.baseUrlHint')}>
                  <input
                    className={inputCls}
                    value={form.base_url}
                    onChange={(e) => setField('base_url', e.target.value)}
                    placeholder="https://api.openai.com/v1"
                  />
                </Field>
              </div>
              <div className="md:col-span-2">{apiKeyField}</div>
            </div>
            <label className="mt-4 flex items-center gap-2 text-[12px] text-muted-foreground">
              <input
                type="checkbox"
                checked={form.is_enabled}
                onChange={(e) => setField('is_enabled', e.target.checked)}
              />
              {t('models.providerEnabled')}
            </label>
          </Section>
        )}

        {isBuiltin ? (
          <section className="space-y-3">
            <button
              type="button"
              onClick={() => setConnectionOpen((open) => !open)}
              className="flex w-full items-center justify-between gap-3 py-0.5 text-left"
            >
              <span className="min-w-0">
                <span className="block text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
                  {t('models.connectionAdvancedSettings')}
                </span>
                <span className="mt-1 block truncate text-[11px] text-muted-foreground">
                  {t('models.connectionAdvancedHint')}
                </span>
              </span>
              <ChevronDown className={`h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform ${connectionOpen ? 'rotate-180' : ''}`} />
            </button>
            {connectionOpen ? connectionFields : null}
          </section>
        ) : (
          <section className="space-y-3">
            <button
              type="button"
              onClick={() => setRequestOpen((open) => !open)}
              className="flex w-full items-center justify-between gap-3 py-0.5 text-left"
            >
              <span className="min-w-0">
                <span className="block text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
                  {t('models.advancedRequestSection')}
                </span>
                <span className="mt-1 block truncate text-[11px] text-muted-foreground">
                  {hasAdvancedRequest ? t('models.advancedRequestConfigured') : t('models.advancedRequestHint')}
                </span>
              </span>
              <ChevronDown className={`h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform ${requestOpen ? 'rotate-180' : ''}`} />
            </button>
            {requestOpen ? (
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
            ) : null}
          </section>
        )}

        {existing && provider ? (
          <Section
            title={t('models.manageModels')}
            description={t('models.manageModelsSummary', { enabled: stats.enabled, total: stats.total })}
            action={(
              <>
                <button
                  type="button"
                  onClick={() => onOpenAddModels('catalog')}
                  className={smallSecondaryBtnCls}
                >
                  {t('models.importFromCatalog')}
                </button>
                <button
                  type="button"
                  onClick={() => onOpenAddModels('discover')}
                  className={smallSecondaryBtnCls}
                >
                  {t('models.discover')}
                </button>
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <button type="button" className={iconBtnCls} title={t('models.moreActions')}>
                      <MoreHorizontal className="h-3.5 w-3.5" />
                    </button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-40">
                    <DropdownMenuItem onSelect={() => onBatchEnabled(true)} className="text-[12px]">
                      {t('models.enableAll')}
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => onBatchEnabled(false)} className="text-[12px]">
                      {t('models.disableAll')}
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem onSelect={onDelete} className="text-[12px] text-destructive focus:bg-destructive/10 focus:text-destructive">
                      {t('models.deleteProvider')}
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </>
            )}
          >
            <p className="text-[11px] text-muted-foreground">
              {stats.total > 0 ? t('models.manageModelsHint') : t('models.manageModelsEmpty')}
            </p>
          </Section>
        ) : null}
      </div>
    </div>
  )
}
