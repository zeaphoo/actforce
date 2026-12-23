import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { AlertCircle, ChevronLeft, Loader2, Plus, RefreshCw, Search } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import {
  buildProviderCatalogView,
  matchesCustomProviderSearch,
  matchesLocalProviderSearch,
} from '../../lib/models/provider-catalog'
import {
  modelSetupSummaryActions,
  retryModelSetupDiscovery,
  runModelSetup,
  runOAuthModelSetup,
} from '../../lib/models/model-setup'
import { ApiKeyConnectStep, OAuthConnectStep } from './ModelAuthPanels'
import { ModelCustomEndpoint } from './ModelCustomEndpoint'
import { ModelLocalProviders } from './ModelLocalProviders'
import { ModelRegionSelect } from './ModelRegionSelect'
import { ProviderIcon } from '../ProviderIcon'
import {
  alertErrorCls,
  alertInfoCls,
  alertWarningCls,
  cardCls,
  chipCls,
  focusRingCls,
  inputCls,
  skeletonCls,
  softBtnCls,
  subtleBtnCls,
} from './ui'

const SEGMENTS = [
  { value: 'recommended', labelKey: 'models.setup.segmentRecommended' },
  { value: 'local', labelKey: 'models.setup.segmentLocal' },
  { value: 'custom', labelKey: 'models.setup.segmentCustom' },
]

const SEARCH_GROUP_KEYS = {
  'current-recommended': 'models.setup.groupCurrentRecommended',
  'current-common': 'models.setup.groupCurrentCommon',
  'other-region': 'models.setup.groupOtherRegion',
  extended: 'models.setup.groupExtended',
}

const ALL_PREVIEW_SIZE = 3

function ProviderCatalogCard({ card, onChooseAuth, onManage, onConnectNone }) {
  const { t } = useI18n()
  const hasOAuth = card.supportsOAuth
  const hasApiKey = card.supportsApiKey
  const hasNoneOnly = !card.connected && !hasOAuth && !hasApiKey
  return (
    <article className={`${cardCls} flex min-w-0 flex-col gap-3`} data-provider-id={card.id}>
      <div className="flex min-w-0 items-start gap-2.5">
        <span className="grid h-10 w-10 shrink-0 place-items-center rounded-lg border border-border bg-surface-2">
          <ProviderIcon id={card.id} name={card.name} size={24} />
        </span>
        <div className="min-w-0 flex-1">
          <h3 className="truncate text-[13px] font-semibold text-foreground">{card.name}</h3>
          {card.tagline ? (
            <p className="mt-0.5 line-clamp-2 text-[11px] leading-4 text-muted-foreground">{t(card.tagline)}</p>
          ) : null}
        </div>
      </div>
      <div className="mt-auto flex flex-wrap items-center gap-2">
        {card.connected ? (
          <button type="button" onClick={() => onManage?.(card.id)} className={`${subtleBtnCls} is-manage`}>
            {t('models.setup.connectedManage')}
          </button>
        ) : (
          <>
            {hasOAuth ? (
              <button
                type="button"
                onClick={() => onChooseAuth?.(card.id, card.name, 'oauth')}
                className={`${softBtnCls} is-add`}
              >
                {t('models.setup.login')}
              </button>
            ) : null}
            {hasApiKey ? (
              <button
                type="button"
                onClick={() => onChooseAuth?.(card.id, card.name, 'apikey')}
                className={`${softBtnCls} is-add`}
              >
                {t('models.setup.apiKey')}
              </button>
            ) : null}
            {hasNoneOnly ? (
              <button
                type="button"
                onClick={() => onConnectNone?.(card)}
                className={`${softBtnCls} is-add`}
              >
                {t('models.setup.connect')}
              </button>
            ) : null}
          </>
        )}
      </div>
    </article>
  )
}

function SearchEntryCard({ iconId, title, actionLabel, onClick }) {
  return (
    <article className={`${cardCls} flex min-w-0 flex-col gap-3`}>
      <div className="flex min-w-0 items-center gap-2.5">
        <span className="grid h-10 w-10 shrink-0 place-items-center rounded-lg border border-border bg-surface-2">
          <ProviderIcon id={iconId} name={title} size={24} />
        </span>
        <h3 className="min-w-0 truncate text-[13px] font-semibold text-foreground">{title}</h3>
      </div>
      <div className="mt-auto">
        <button type="button" onClick={onClick} className={softBtnCls}>{actionLabel}</button>
      </div>
    </article>
  )
}

function CatalogSkeleton() {
  const { t } = useI18n()
  return (
    <div className="space-y-2" role="status" aria-live="polite">
      <span className="text-[12px] text-muted-foreground">{t('common.loading')}</span>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3 max-sm:grid-cols-1" aria-hidden="true">
        {[0, 1, 2, 3].map((index) => (
          <div key={index} className={`${skeletonCls} space-y-3 p-3`}>
            <div className="flex items-center gap-2.5">
              <span className="h-10 w-10 rounded-lg bg-background" />
              <span className="h-3 w-1/2 rounded bg-background" />
            </div>
            <span className="block h-3 w-2/3 rounded bg-background" />
            <span className="block h-9 w-full rounded-lg bg-background" />
          </div>
        ))}
      </div>
    </div>
  )
}

export function AddModelService({
  state,
  onEvent,
  providers = [],
  presets = [],
  loading = false,
  locale,
  embeddedEmpty = false,
  onManageProvider,
  onOpenAdvanced,
  onStartUsing,
  onViewProvider,
  onAddModelsManually,
  onRegionPreferenceChange,
  onError,
}) {
  const { t, locale: contextLocale } = useI18n()
  const effectiveLocale = locale || contextLocale
  const headingRef = useRef(null)
  const scrollRef = useRef(null)
  const restoredScrollRef = useRef(false)
  const aliveRef = useRef(true)
  const lastAttemptRef = useRef(null)
  const [retryingDiscovery, setRetryingDiscovery] = useState(false)

  useEffect(() => {
    aliveRef.current = true
    return () => { aliveRef.current = false }
  }, [])

  useEffect(() => {
    const timer = setTimeout(() => headingRef.current?.focus(), 0)
    return () => clearTimeout(timer)
  }, [state.step, state.segment])

  useLayoutEffect(() => {
    if (restoredScrollRef.current) return
    restoredScrollRef.current = true
    if (scrollRef.current) scrollRef.current.scrollTop = state.scrollTop || 0
  }, [])

  const connectedIds = useMemo(
    () => providers.map((provider) => provider.id).filter(Boolean),
    [providers],
  )
  const source = useMemo(() => ({ presets }), [presets])
  const view = useMemo(() => buildProviderCatalogView(source, {
    preference: state.regionPreference,
    locale: effectiveLocale,
    connectedIds,
    includeConnectedInTiers: true,
    query: state.step === 'choose' ? state.query : '',
    translate: t,
  }), [source, state.regionPreference, effectiveLocale, connectedIds, state.step, state.query, t])

  const findPreset = (providerId) => (
    presets.find((preset) => preset.id === providerId) || null
  )

  const buildFallbackPreset = (providerId, providerName, card) => {
    const existing = findPreset(providerId)
    if (existing) return existing
    return {
      id: providerId,
      name: providerName || providerId,
      api: card?.api || 'openai-completions',
      base_url: card?.baseUrl || '',
      baseUrl: card?.baseUrl || '',
    }
  }

  const dispatch = (event) => {
    onEvent?.(event)
  }

  const runAttempt = async (attempt) => {
    if (!attempt) return
    try {
      const summary = attempt.kind === 'oauth'
        ? await runOAuthModelSetup({
            preset: attempt.preset,
            providerId: attempt.providerId,
            providerName: attempt.providerName,
            intent: 'recommended',
            baseline: 'catalog',
            timeoutMs: 20_000,
          })
        : await runModelSetup({
            preset: attempt.preset,
            auth: attempt.auth,
            providerId: attempt.providerId,
            providerName: attempt.providerName,
            intent: 'recommended',
            baseline: 'catalog',
            timeoutMs: 20_000,
          })
      if (!aliveRef.current) return
      dispatch({ type: 'connected', summary })
    } catch (error) {
      if (!aliveRef.current) return
      const message = error?.message || t('models.setup.connectFailed')
      dispatch({ type: 'failed', message })
      onError?.(message)
    }
  }

  const handleApiKeyConnect = async (selection, apiKey) => {
    const preset = buildFallbackPreset(selection.providerId, selection.providerName)
    const attempt = {
      kind: 'apiKey',
      preset,
      providerId: selection.providerId,
      providerName: selection.providerName,
      auth: { method: 'apiKey', apiKey },
      secrets: [apiKey],
    }
    lastAttemptRef.current = attempt
    dispatch({
      type: 'begin-connect',
      providerId: selection.providerId,
      providerName: selection.providerName,
      authType: 'apikey',
    })
    await runAttempt(attempt)
  }

  const handleOAuthConnected = async (selection, flowState) => {
    const providerId = flowState?.providerId || selection.providerId
    const providerName = selection.providerName || providerId
    const preset = buildFallbackPreset(providerId, providerName)
    const attempt = {
      kind: 'oauth',
      preset,
      providerId,
      providerName,
    }
    lastAttemptRef.current = attempt
    dispatch({
      type: 'begin-connect',
      providerId,
      providerName,
      authType: 'oauth',
    })
    await runAttempt(attempt)
  }

  const handleConnectNone = async (card) => {
    const preset = buildFallbackPreset(card.id, card.name, card)
    const attempt = {
      kind: 'apiKey',
      preset,
      providerId: card.id,
      providerName: card.name || card.id,
      auth: { method: 'none' },
    }
    lastAttemptRef.current = attempt
    dispatch({
      type: 'begin-connect',
      providerId: card.id,
      providerName: card.name || card.id,
      authType: 'none',
    })
    await runAttempt(attempt)
  }

  const handleRetryConnect = async () => {
    const attempt = lastAttemptRef.current
    if (!attempt) {
      dispatch({ type: 'back' })
      return
    }
    dispatch({ type: 'retry-connect' })
    await runAttempt(attempt)
  }

  const handlePanelConnected = (summary) => {
    if (!summary) return
    const lastSelection = state.selection
    lastAttemptRef.current = null
    dispatch({ type: 'connected', summary })
    if (lastSelection) {
      // The local/custom panels perform their own connect; keep selection memory.
    }
  }

  const handleRetryDiscovery = async () => {
    const summary = state.summary
    if (!summary || retryingDiscovery) return
    setRetryingDiscovery(true)
    try {
      const updated = await retryModelSetupDiscovery({
        summary,
        providerId: summary.providerId,
        providerName: summary.providerName,
        timeoutMs: 15_000,
      })
      if (!aliveRef.current) return
      dispatch({ type: 'connected', summary: updated })
    } finally {
      if (aliveRef.current) setRetryingDiscovery(false)
    }
  }

  const renderGroup = (key, cards) => {
    if (!cards || cards.length === 0) return null
    return (
      <section key={key} className="space-y-2" aria-labelledby={`models-search-${key}`}>
        <h3 id={`models-search-${key}`} className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
          {t(SEARCH_GROUP_KEYS[key] || 'models.setup.groupExtended')}
        </h3>
        <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3 max-sm:grid-cols-1">
          {cards.map((card) => (
            <ProviderCatalogCard
              key={card.id}
              card={card}
              onChooseAuth={(providerId, providerName, authType) => dispatch({
                type: 'select-auth',
                providerId,
                providerName,
                authType,
              })}
              onManage={onManageProvider}
              onConnectNone={handleConnectNone}
            />
          ))}
        </div>
      </section>
    )
  }

  const renderCardSection = (id, titleKey, cards, trailing) => {
    if ((!cards || cards.length === 0) && !trailing) return null
    return (
      <section className="space-y-2" aria-labelledby={id}>
        <h3 id={id} className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
          {t(titleKey)}
        </h3>
        <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3 max-sm:grid-cols-1">
          {(cards || []).map((card) => (
            <ProviderCatalogCard
              key={card.id}
              card={card}
              onChooseAuth={(providerId, providerName, authType) => dispatch({
                type: 'select-auth',
                providerId,
                providerName,
                authType,
              })}
              onManage={onManageProvider}
              onConnectNone={handleConnectNone}
            />
          ))}
          {trailing}
        </div>
      </section>
    )
  }

  const renderSearchResults = () => {
    const query = state.query
    const localMatch = matchesLocalProviderSearch(query)
    const customMatch = matchesCustomProviderSearch(query)
    const groups = view.search || []
    const hasResults = groups.length > 0 || localMatch || customMatch
    return (
      <div className="space-y-4">
        {groups.map((group) => renderGroup(group.key, group.cards))}
        {localMatch ? (
          <section className="space-y-2" aria-labelledby="models-search-local">
            <h3 id="models-search-local" className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
              {t('models.setup.groupLocal')}
            </h3>
            <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3 max-sm:grid-cols-1">
              <SearchEntryCard
                iconId="ollama"
                title={t('models.setup.localPlaceholderTitle')}
                actionLabel={t('models.setup.openLocal')}
                onClick={() => dispatch({ type: 'segment', segment: 'local' })}
              />
            </div>
          </section>
        ) : null}
        {customMatch ? (
          <section className="space-y-2" aria-labelledby="models-search-custom">
            <h3 id="models-search-custom" className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
              {t('models.setup.groupCustom')}
            </h3>
            <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3 max-sm:grid-cols-1">
              <SearchEntryCard
                iconId="custom-endpoint"
                title={t('models.setup.customPlaceholderTitle')}
                actionLabel={t('models.setup.openCustom')}
                onClick={() => dispatch({ type: 'segment', segment: 'custom' })}
              />
            </div>
          </section>
        ) : null}
        {!hasResults ? (
          <p className="rounded-lg border border-dashed border-border px-3 py-6 text-center text-[12px] text-muted-foreground" role="status" aria-live="polite">
            {t('models.setup.noSearchResults')}
          </p>
        ) : null}
      </div>
    )
  }

  const renderRecommended = () => {
    if (state.query.trim()) return renderSearchResults()
    const common = view.more.filter((card) => card.tier === 'common')
    const rest = view.more.filter((card) => card.tier !== 'common')
    const visibleRest = state.showAll ? rest : rest.slice(0, ALL_PREVIEW_SIZE)
    const showAllCard = !state.showAll && rest.length > ALL_PREVIEW_SIZE ? (
      <button
        type="button"
        onClick={() => dispatch({ type: 'open-all' })}
        className={`flex min-h-[108px] flex-col items-center justify-center gap-1.5 rounded-xl border border-dashed border-border-strong bg-transparent p-3 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground ${focusRingCls}`}
      >
        <Plus className="h-4 w-4" />
        <span>{t('models.setup.showAllServices', { count: rest.length })}</span>
      </button>
    ) : null
    return (
      <div className="space-y-4">
        {renderCardSection('models-section-recommended', 'models.setup.sectionRecommended', view.recommended)}
        {renderCardSection('models-section-common', 'models.setup.sectionCommon', common)}
        {renderCardSection('models-section-all', 'models.setup.sectionAll', visibleRest, showAllCard)}
      </div>
    )
  }

  const renderChoose = () => {
    if (state.segment === 'recommended') {
      if (loading && !state.query.trim()) return <CatalogSkeleton />
      return renderRecommended()
    }
    if (state.segment === 'local') {
      return (
        <ModelLocalProviders
          existingProviders={providers}
          query={state.query}
          onConnected={handlePanelConnected}
          onManageProvider={onManageProvider}
          onOpenAdvanced={onOpenAdvanced}
          onError={(message) => onError?.(message)}
        />
      )
    }
    return (
      <ModelCustomEndpoint
        existingProviders={providers}
        query={state.query}
        onConnected={handlePanelConnected}
        onOpenAdvanced={onOpenAdvanced}
        onError={(message) => onError?.(message)}
      />
    )
  }

  const renderAuth = () => {
    const selection = state.selection
    if (!selection) {
      return (
        <div className="space-y-3">
          <button type="button" onClick={() => dispatch({ type: 'back' })} className={subtleBtnCls}>
            {t('models.setup.back')}
          </button>
        </div>
      )
    }
    if (selection.authType === 'oauth') {
      const card = [...view.recommended, ...view.more].find((item) => item.id === selection.providerId)
      const preset = findPreset(selection.providerId)
      return (
        <OAuthConnectStep
          provider={{
            id: selection.providerId,
            name: selection.providerName || card?.name || selection.providerId,
            oauthLabel: preset?.oauthLabel || card?.oauthLabel || '',
          }}
          onConnected={(flowState) => void handleOAuthConnected(selection, flowState)}
        />
      )
    }
    const card = [...view.recommended, ...view.more].find((item) => item.id === selection.providerId)
    const preset = findPreset(selection.providerId)
    const modelCount = preset?.models?.length || card?.modelCount || 0
    return (
      <ApiKeyConnectStep
        provider={{
          id: selection.providerId,
          name: selection.providerName || card?.name || selection.providerId,
          modelCount,
          oauthLabel: preset?.oauthLabel || card?.oauthLabel || '',
        }}
        onConnect={(apiKey) => handleApiKeyConnect(selection, apiKey)}
      />
    )
  }

  const renderConnecting = () => (
    <div className="mx-auto flex w-full max-w-lg flex-col items-center justify-center gap-3 py-12 text-center" role="status" aria-live="polite" aria-busy="true">
      <span className="grid h-12 w-12 place-items-center rounded-xl border border-border bg-surface-2">
        <Loader2 className="h-5 w-5 animate-spin text-muted-foreground" />
      </span>
      {state.selection?.providerName || state.summary?.providerName ? (
        <h2 className="text-[14px] font-semibold text-foreground">
          {state.selection?.providerName || state.summary?.providerName}
        </h2>
      ) : null}
      <p className="text-[12px] text-muted-foreground">{t('models.setup.connecting')}</p>
      <p className="max-w-sm text-[11px] text-muted-foreground">{t('models.setup.connectingHint')}</p>
    </div>
  )

  const renderDone = () => {
    const summary = state.summary
    if (!summary) return null
    const actions = modelSetupSummaryActions(summary)
    const defaultModelName = summary.defaultModel
      ? `${summary.defaultModel.provider}/${summary.defaultModel.modelId}`
      : ''
    const authLabelKey = summary.authMethod === 'oauth'
      ? 'models.auth.methodOAuth'
      : summary.authMethod === 'apiKey'
        ? 'models.auth.methodApiKey'
        : 'models.auth.methodNone'
    return (
      <div className="mx-auto w-full max-w-2xl space-y-4" role="status" aria-live="polite">
        <div className="flex items-center gap-3">
          <span className="grid h-10 w-10 shrink-0 place-items-center rounded-lg border border-border bg-surface-2">
            <ProviderIcon id={summary.providerId} name={summary.providerName} size={24} />
          </span>
          <div className="min-w-0 flex-1">
            <h2 className="truncate text-[14px] font-semibold text-foreground">
              {t('models.setup.connectedTitle', { provider: summary.providerName })}
            </h2>
            <div className="mt-1 flex flex-wrap items-center gap-1.5">
              <span className={chipCls}>{t(authLabelKey)}</span>
              <span className={chipCls}>{t('models.setup.statusLabel', { status: summary.status })}</span>
            </div>
          </div>
        </div>

        <div className="grid gap-2 sm:grid-cols-3">
          <div className={`${cardCls} min-w-0`}>
            <div className="text-[10px] uppercase tracking-[0.05em] text-muted-foreground">{t('models.setup.baselineCount')}</div>
            <div className="mt-1 text-[15px] font-semibold text-foreground">{summary.baselineImported}</div>
          </div>
          <div className={`${cardCls} min-w-0`}>
            <div className="text-[10px] uppercase tracking-[0.05em] text-muted-foreground">{t('models.setup.discoveredCount')}</div>
            <div className="mt-1 text-[15px] font-semibold text-foreground">{summary.discoveredCount}</div>
            {summary.appendedFromDiscovery > 0 ? (
              <div className="mt-0.5 text-[10px] text-muted-foreground">+{summary.appendedFromDiscovery}</div>
            ) : null}
          </div>
          <div className={`${cardCls} min-w-0`}>
            <div className="text-[10px] uppercase tracking-[0.05em] text-muted-foreground">{t('models.setup.enabledCount')}</div>
            <div className="mt-1 text-[15px] font-semibold text-foreground">{summary.enabledCount}/{summary.totalCount}</div>
          </div>
        </div>

        {summary.enabledScopeAdjusted ? (
          <p className={alertInfoCls}>{t('models.setup.enabledProvider')}</p>
        ) : null}

        {summary.defaultModel ? (
          <div className={`${cardCls} flex flex-wrap items-center justify-between gap-2`}>
            <div className="min-w-0">
              <p className="text-[12px] font-medium text-foreground">
                {t(summary.defaultModel.autoSet ? 'models.setup.defaultSet' : 'models.setup.currentDefault', { model: defaultModelName })}
              </p>
              {summary.defaultModel.autoSet ? (
                <p className="mt-0.5 text-[11px] text-muted-foreground">{t('models.setup.defaultSetHint')}</p>
              ) : null}
            </div>
            {actions.changeDefault.available ? (
              <button type="button" onClick={() => onViewProvider?.(summary.providerId)} className={subtleBtnCls}>
                {t(actions.changeDefault.labelKey)}
              </button>
            ) : null}
          </div>
        ) : null}

        {summary.discoveryWarning ? (
          <div role="alert" className={`${alertWarningCls} space-y-2`}>
            <p className="flex items-start gap-1.5">
              <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span className="min-w-0 break-words">{t('models.setup.discoveryFailed')}</span>
            </p>
            {typeof summary.discoveryWarning === 'string' && summary.discoveryWarning.trim() ? (
              <p className="break-words text-[11px] opacity-90">{summary.discoveryWarning}</p>
            ) : null}
            <p className="text-[11px] opacity-90">{t('models.setup.discoveryRetryHint')}</p>
            <div className="flex flex-wrap items-center gap-2">
              {actions.retryDiscovery.available ? (
                <button type="button" onClick={() => void handleRetryDiscovery()} disabled={retryingDiscovery} className={softBtnCls}>
                  {retryingDiscovery ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
                  {t(actions.retryDiscovery.labelKey)}
                </button>
              ) : null}
              {actions.addModelsManually.available ? (
                <button type="button" onClick={() => onAddModelsManually?.(summary.providerId)} className={subtleBtnCls}>
                  {t(actions.addModelsManually.labelKey)}
                </button>
              ) : null}
            </div>
          </div>
        ) : null}

        {!summary.discoveryWarning && actions.addModelsManually.available ? (
          <div>
            <button type="button" onClick={() => onAddModelsManually?.(summary.providerId)} className={subtleBtnCls}>
              {t(actions.addModelsManually.labelKey)}
            </button>
          </div>
        ) : null}

        <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
          <button type="button" onClick={onStartUsing} className={softBtnCls}>
            {t(actions.startUsing.labelKey)}
          </button>
          <button type="button" onClick={() => onViewProvider?.(summary.providerId)} className={subtleBtnCls}>
            {t(actions.viewModels.labelKey)}
          </button>
        </div>
      </div>
    )
  }

  const renderError = () => {
    const providerName = state.selection?.providerName || state.summary?.providerName || ''
    return (
      <div className="mx-auto w-full max-w-xl space-y-3" role="alert" aria-live="assertive">
        {providerName ? <h2 className="text-[14px] font-semibold text-foreground">{providerName}</h2> : null}
        <div className={`${alertErrorCls} flex items-start gap-2`}>
          <AlertCircle className="mt-0.5 h-4 w-4 shrink-0" />
          <span className="min-w-0 break-words">{state.error || t('models.setup.connectFailed')}</span>
        </div>
        <p className="text-[12px] text-muted-foreground">{t('models.setup.errorHint')}</p>
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" onClick={() => void handleRetryConnect()} className={softBtnCls}>
            <RefreshCw className="h-3.5 w-3.5" /> {t('models.setup.retrySetup')}
          </button>
          <button type="button" onClick={() => dispatch({ type: 'back' })} className={subtleBtnCls}>
            {t('models.setup.back')}
          </button>
        </div>
      </div>
    )
  }

  const showBack = !(embeddedEmpty && state.step === 'choose')
  const handleRootKeyDown = (event) => {
    if (event.key !== 'Escape' || event.defaultPrevented) return
    const embeddedRoot = embeddedEmpty
      && state.step === 'choose'
      && !state.query.trim()
      && !state.showAll
      && !state.revealedMore
      && !showBack
    if (embeddedRoot) return
    event.preventDefault()
    dispatch({ type: 'escape' })
  }

  return (
    <div
      className="flex min-h-[360px] max-h-[calc(100vh-13rem)] min-w-0 flex-col overflow-hidden rounded-xl border border-border bg-card"
      aria-busy={state.step === 'connecting' || undefined}
      onKeyDown={handleRootKeyDown}
      data-add-step={state.step}
      data-add-segment={state.segment}
    >
      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-2.5">
        {showBack ? (
          <button type="button" onClick={() => dispatch({ type: 'back' })} className={subtleBtnCls}>
            <ChevronLeft className="h-3.5 w-3.5" /> {t('models.setup.back')}
          </button>
        ) : null}
        <h2 ref={headingRef} tabIndex={-1} className="min-w-0 flex-1 truncate text-[14px] font-semibold text-foreground outline-none">
          {t('models.setup.title')}
        </h2>
        {state.step === 'choose' && state.segment === 'recommended' ? (
          <ModelRegionSelect
            value={state.regionPreference}
            onChange={(preference) => onRegionPreferenceChange?.(preference)}
          />
        ) : null}
      </div>

      {state.step === 'choose' ? (
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border bg-surface-1/60 px-3 py-2">
          <div className="flex flex-wrap items-center gap-1" role="group" aria-label={t('models.setup.segmentsLabel')}>
            {SEGMENTS.map((segment) => {
              const active = state.segment === segment.value
              return (
                <button
                  key={segment.value}
                  type="button"
                  aria-pressed={active}
                  onClick={() => dispatch({ type: 'segment', segment: segment.value })}
                  className={`min-h-9 max-sm:min-h-11 rounded-lg px-3 text-[12px] font-medium transition-colors ${focusRingCls} ${
                    active
                      ? 'border border-action/35 bg-action/10 text-action-text'
                      : 'border border-transparent text-muted-foreground hover:bg-surface-2 hover:text-foreground'
                  }`}
                >
                  {t(segment.labelKey)}
                </button>
              )
            })}
          </div>
          {state.segment === 'recommended' ? (
            <div className="relative min-w-[160px] flex-1 sm:max-w-xs">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
              <input
                type="search"
                className={`${inputCls} h-9 max-sm:min-h-11 pl-8`}
                value={state.query}
                onChange={(event) => dispatch({ type: 'query', query: event.target.value })}
                placeholder={t('models.setup.searchPlaceholder')}
                aria-label={t('models.setup.searchPlaceholder')}
              />
            </div>
          ) : null}
        </div>
      ) : null}

      <div
        ref={scrollRef}
        className="min-h-0 flex-1 overflow-y-auto px-3 py-4 [scrollbar-gutter:stable]"
        onScroll={(event) => dispatch({ type: 'scroll', scrollTop: event.currentTarget.scrollTop })}
      >
        {state.step === 'choose' && renderChoose()}
        {state.step === 'auth' && renderAuth()}
        {state.step === 'connecting' && renderConnecting()}
        {state.step === 'done' && renderDone()}
        {state.step === 'error' && renderError()}
      </div>
    </div>
  )
}
