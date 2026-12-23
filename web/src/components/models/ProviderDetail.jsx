import { useState } from 'react'
import { ChevronDown, ChevronLeft, Loader2, MoreHorizontal, RefreshCw } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { logoutProviderOAuth } from '../../lib/llm'
import { isProviderUsageId } from '../../lib/models/provider-usage'
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from '../ui/dropdown-menu'
import { ProviderIcon } from '../ProviderIcon'
import { API_OPTIONS, providerModelStats } from './helpers'
import { ApiKeyField, OAuthLoginPanel, ProviderAuthSummary } from './ModelAuthPanels'
import { ProviderUsageSummary } from './ProviderUsageSummary'
import {
  Badge,
  Field,
  KeyValueEditor,
  Section,
  areaCls,
  alertErrorCls,
  iconBtnCls,
  inputCls,
  smallSecondaryBtnCls,
} from './ui'

function TestStatus({ state }) {
  if (!state || state.phase === 'idle') return null
  const tone = state.phase === 'running'
    ? 'border-border text-muted-foreground'
    : state.phase === 'success'
      ? 'border-success/35 bg-success/10 text-success'
      : 'border-destructive/35 bg-destructive/5 text-destructive'
  return (
    <div className={`mb-4 flex items-center gap-2 rounded-md border px-3 py-2 text-[11px] ${tone}`} role="status" aria-live="polite">
      {state.phase === 'running' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
      <span className="min-w-0 flex-1">{state.message}</span>
    </div>
  )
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
  onAuthChanged,
  onOAuthConnected,
}) {
  const { t } = useI18n()
  const builtinPreset = preset || matchedPreset
  const isBuiltin = Boolean(builtinPreset)
  const [connectionOpen, setConnectionOpen] = useState(false)
  const [requestOpen, setRequestOpen] = useState(false)
  const [oauthLoginOpen, setOauthLoginOpen] = useState(false)
  const [authBusy, setAuthBusy] = useState(false)
  const [authError, setAuthError] = useState('')
  const stats = provider ? providerModelStats(provider) : { enabled: 0, total: 0 }
  const hasAdvancedRequest = (form.headers?.some((row) => (row.key || '').trim()) || (form.compat || '').trim() !== '{}')
  const configured = Boolean(existing && provider?.api_key_set && !apiKeyClear)
  const builtinPresetId = builtinPreset?.id || provider?.id
  const authMethods = Array.isArray(builtinPreset?.authMethods)
    ? builtinPreset.authMethods
    : (provider?.auth_type === 'oauth' || provider?.oauth_connected
      ? ['apiKey', 'oauth']
      : ['apiKey'])
  const supportsOAuth = Boolean(existing && authMethods.includes('oauth'))
  const isOAuthActive = provider?.auth_type === 'oauth' || provider?.oauth_connected === true
  const providerName = form.name || provider?.name || builtinPreset?.name || t('models.addProvider')
  const usageEnabled = Boolean(existing && provider && (
    provider.auth_type === 'oauth'
      ? provider.oauth_connected === true
      : provider.auth_type === 'api_key'
        ? provider.api_key_set === true
        : provider.auth_type === 'none'
          ? provider.is_enabled !== false
          : provider.api_key_set === true
  ))
  const showUsage = Boolean(existing && provider && isProviderUsageId(provider.id) && usageEnabled)

  const handleOAuthLogout = async () => {
    if (!provider || authBusy) return
    setAuthBusy(true)
    setAuthError('')
    try {
      await logoutProviderOAuth(provider.id)
      setOauthLoginOpen(false)
      if (onAuthChanged) await onAuthChanged(provider.id)
      else window.location.reload()
    } catch (error) {
      setAuthError(error?.message || t('models.auth.logoutFailed'))
    } finally {
      setAuthBusy(false)
    }
  }

  const handleOAuthConnected = async (flowState) => {
    try {
      if (onOAuthConnected) await onOAuthConnected(provider)
      else if (onAuthChanged) await onAuthChanged(provider?.id)
    } catch (error) {
      setAuthError(error?.message || t('models.auth.authUpdateFailed'))
    }
  }

  const keyCount = builtinPreset?.models?.length || provider?.models?.length || 0
  const keyDescription = !existing
    ? (keyCount > 0
      ? t('models.apiKeyEnableModels', { count: keyCount })
      : t('models.apiKeyEnableGeneric'))
    : provider?.auth_type === 'oauth'
      ? t('models.auth.switchToApiKeyHint')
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
          className="grid h-11 w-11 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground md:hidden"
          title={t('common.back')}
          aria-label={t('common.back')}
        >
          <ChevronLeft className="h-4 w-4" />
        </button>
        <span className="hidden h-9 w-9 shrink-0 place-items-center sm:grid">
          <ProviderIcon
            id={builtinPresetId || form.name}
            name={providerName}
            size={24}
          />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <h2 className="truncate text-[14px] font-semibold text-foreground">
              {providerName}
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
        {existing ? (
          <ProviderAuthSummary provider={provider} authMethods={authMethods} />
        ) : null}

        {supportsOAuth ? (
          <Section
            title={t('models.auth.oauthSectionTitle')}
            description={provider?.oauth_connected
              ? t('models.auth.oauthConnectedDescription', { provider: providerName })
              : t('models.auth.oauthDisconnectedDescription', { provider: providerName })}
            action={(
              <>
                {provider?.oauth_connected ? (
                  <button
                    type="button"
                    onClick={() => setOauthLoginOpen((open) => !open)}
                    className={smallSecondaryBtnCls}
                  >
                    <RefreshCw className="h-3 w-3" />
                    {t('models.auth.relogin')}
                  </button>
                ) : null}
                {provider?.oauth_connected || provider?.auth_type === 'oauth' ? (
                  <button
                    type="button"
                    onClick={() => void handleOAuthLogout()}
                    disabled={authBusy}
                    className={secondaryDangerCls}
                  >
                    {authBusy ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
                    {t('models.auth.logout')}
                  </button>
                ) : null}
              </>
            )}
          >
            {authError ? <p className={`${alertErrorCls}`} role="alert">{authError}</p> : null}
            {oauthLoginOpen || !provider?.oauth_connected ? (
              <OAuthLoginPanel
                providerId={builtinPreset?.id || provider?.id || ''}
                providerName={providerName}
                autoStart={oauthLoginOpen && Boolean(provider?.oauth_connected)}
                onConnected={(flowState) => void handleOAuthConnected(flowState)}
                showIdleStart
                loginLabelKey={provider?.oauth_connected || provider?.auth_type === 'oauth'
                  ? 'models.auth.relogin'
                  : 'models.auth.loginWithOAuth'}
              />
            ) : (
              <p className="text-[11px] text-muted-foreground">{t('models.auth.oauthUseReloginHint')}</p>
            )}
          </Section>
        ) : null}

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

        {showUsage ? (
          <div className="rounded-lg border border-border bg-card p-3">
            <ProviderUsageSummary providerId={provider.id} enabled={usageEnabled} />
          </div>
        ) : null}

        {isBuiltin ? (
          <section className="space-y-3">
            <button
              type="button"
              onClick={() => setConnectionOpen((open) => !open)}
              aria-expanded={connectionOpen}
              className="flex w-full items-center justify-between gap-3 rounded-md py-0.5 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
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
              aria-expanded={requestOpen}
              className="flex w-full items-center justify-between gap-3 rounded-md py-0.5 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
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
                  onClick={() => onOpenAddModels?.('catalog')}
                  className={smallSecondaryBtnCls}
                >
                  {t('models.importFromCatalog')}
                </button>
                <button
                  type="button"
                  onClick={() => onOpenAddModels?.('discover')}
                  className={smallSecondaryBtnCls}
                >
                  {t('models.discover')}
                </button>
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <button type="button" className={iconBtnCls} title={t('models.moreActions')} aria-label={t('models.moreActions')}>
                      <MoreHorizontal className="h-3.5 w-3.5" />
                    </button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="w-40">
                    <DropdownMenuItem onSelect={() => onBatchEnabled?.(true)} className="text-[12px]">
                      {t('models.enableAll')}
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => onBatchEnabled?.(false)} className="text-[12px]">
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

const secondaryDangerCls = `inline-flex min-h-8 max-sm:min-h-11 items-center gap-1 rounded-md border border-destructive/35 bg-destructive/5 px-2.5 text-[11px] font-medium text-destructive transition-colors hover:bg-destructive/10 disabled:opacity-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background`
