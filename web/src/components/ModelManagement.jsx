import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { useI18n } from '../lib/i18n'
import {
  getProviderPresets,
  getProviders,
  notifyModelCatalogChanged,
  onModelCatalogChanged,
} from '../lib/llm'
import {
  backAddFlow,
  createAddFlowState,
  defaultAddSegmentForView,
  escapeAddFlow,
  openAddFlow,
  reduceAddFlow,
} from '../lib/models/model-add-flow'
import { runOAuthModelSetup } from '../lib/models/model-setup'
import { buildModelOverview } from '../lib/models/model-overview'
import { onModelsRefreshed } from '../lib/models/model-refresh'
import {
  isProviderRegionPreference,
  loadProviderRegionPreference,
  saveProviderRegionPreference,
} from '../lib/models/provider-catalog'
import { normalizedUrl } from './models/helpers'
import { AddModelService } from './models/AddModelService'
import { ModelAdvancedEditor } from './models/ModelAdvancedEditor'
import { ModelProviderDetailScreen } from './models/ModelProviderDetailScreen'
import { ModelsOverview } from './models/ModelsOverview'

function isAbortError(error) {
  return Boolean(error && (error.name === 'AbortError' || error.aborted || error.code === 'aborted'))
}

export function ModelManagement({
  onError,
  onSuccess,
  onClose,
  initialView = 'overview',
  initialProviderId = null,
  initialAddSegment = null,
}) {
  const { t, locale } = useI18n()
  const navigate = useNavigate()
  const onErrorRef = useRef(onError)
  const onSuccessRef = useRef(onSuccess)
  onErrorRef.current = onError
  onSuccessRef.current = onSuccess

  const [providers, setProviders] = useState([])
  const [presets, setPresets] = useState([])
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState(null)
  const [screen, setScreen] = useState(() => (
    ['overview', 'add', 'detail', 'advanced'].includes(initialView) ? initialView : 'overview'
  ))
  const [detailProviderId, setDetailProviderId] = useState(initialProviderId || null)
  const [advancedRequest, setAdvancedRequest] = useState(() => (
    initialProviderId && initialView === 'advanced'
      ? { providerId: initialProviderId, type: 'provider', nonce: Date.now() }
      : { providerId: null, type: null, nonce: Date.now() }
  ))
  const [regionPreference, setRegionPreference] = useState(() => loadProviderRegionPreference())
  const [addState, setAddState] = useState(() => {
    const base = createAddFlowState(loadProviderRegionPreference())
    const segment = initialAddSegment || defaultAddSegmentForView(true)
    return openAddFlow(base, segment)
  })

  const addButtonRef = useRef(null)
  const advancedButtonRef = useRef(null)
  const previousScreenRef = useRef(screen)
  const reloadInFlightRef = useRef(null)
  const reloadQueuedRef = useRef(false)
  const mountedRef = useRef(true)
  const initialFocusProviderIdRef = useRef(initialProviderId)

  const reloadProviders = useCallback(async ({ showLoading = false } = {}) => {
    if (showLoading) setLoading(true)
    if (reloadInFlightRef.current) {
      reloadQueuedRef.current = true
      return reloadInFlightRef.current
    }
    const request = (async () => {
      try {
        const data = await getProviders()
        const list = data?.providers || []
        if (mountedRef.current) {
          setProviders(list)
          setLoadError(null)
        }
        return list
      } catch (error) {
        if (mountedRef.current) setLoadError(error?.message || String(error || ''))
        onErrorRef.current?.(error?.message || String(error || ''))
        return []
      } finally {
        if (showLoading && mountedRef.current) setLoading(false)
      }
    })()
    reloadInFlightRef.current = request
    try {
      return await request
    } finally {
      if (reloadInFlightRef.current === request) {
        reloadInFlightRef.current = null
        if (reloadQueuedRef.current && mountedRef.current) {
          reloadQueuedRef.current = false
          void reloadProviders({ showLoading: false })
        }
      }
    }
  }, [])

  useEffect(() => {
    mountedRef.current = true
    let active = true
    const run = async () => {
      setLoading(true)
      try {
        const [providerData, presetData] = await Promise.all([
          getProviders(),
          getProviderPresets().catch(() => ({ presets: [] })),
        ])
        if (!active) return
        setProviders(providerData?.providers || [])
        setPresets(presetData?.presets || [])
        setLoadError(null)
      } catch (error) {
        if (!active) return
        setLoadError(error?.message || String(error || ''))
        onErrorRef.current?.(error?.message || String(error || ''))
      } finally {
        if (active) setLoading(false)
      }
    }
    void run()
    return () => {
      active = false
      mountedRef.current = false
    }
  }, [])

  const initialPropsRef = useRef({ view: initialView, segment: initialAddSegment, providerId: initialProviderId })
  useEffect(() => {
    const prev = initialPropsRef.current
    if (prev.view === initialView && prev.segment === initialAddSegment && prev.providerId === initialProviderId) return
    initialPropsRef.current = { view: initialView, segment: initialAddSegment, providerId: initialProviderId }
    if (initialView === 'add') {
      const segment = initialAddSegment || defaultAddSegmentForView(presets.length > 0)
      setAddState((current) => {
        const opened = openAddFlow(current, segment)
        return reduceAddFlow(opened, { type: 'region', preference: regionPreference })
      })
      setScreen('add')
    } else if (initialView === 'detail' && initialProviderId) {
      initialFocusProviderIdRef.current = initialProviderId
      setDetailProviderId(initialProviderId)
      setScreen('detail')
    } else if (initialView === 'advanced') {
      setAdvancedRequest({
        providerId: initialProviderId || null,
        type: initialProviderId ? 'provider' : null,
        nonce: Date.now(),
      })
      setScreen('advanced')
    } else {
      setScreen('overview')
    }
  }, [initialView, initialAddSegment, initialProviderId, presets.length, regionPreference])

  useEffect(() => {
    const unsubscribeRefresh = onModelsRefreshed(() => {
      void reloadProviders({ showLoading: false })
    })
    const unsubscribeCatalog = onModelCatalogChanged(() => {
      void reloadProviders({ showLoading: false })
    })
    return () => {
      unsubscribeRefresh?.()
      unsubscribeCatalog?.()
    }
  }, [reloadProviders])

  useEffect(() => {
    const previous = previousScreenRef.current
    if (previous === screen) return
    previousScreenRef.current = screen
    const restore = () => {
      if (screen === 'overview') {
        if (previous === 'detail' && initialFocusProviderIdRef.current) {
          const id = initialFocusProviderIdRef.current
          const nodes = document.querySelectorAll('[data-provider-id]')
          for (const node of nodes) {
            if (node.getAttribute('data-provider-id') === id) {
              const button = node.querySelector('button')
              if (button) {
                button.focus()
                return
              }
              break
            }
          }
        }
        if (previous === 'add' || previous === 'detail') {
          (addButtonRef.current || advancedButtonRef.current)?.focus()
        } else if (previous === 'advanced') {
          (advancedButtonRef.current || addButtonRef.current)?.focus()
        }
      }
    }
    const timer = setTimeout(restore, 0)
    return () => clearTimeout(timer)
  }, [screen])

  const overview = useMemo(() => buildModelOverview({
    providers,
    presets,
    preference: regionPreference,
    locale,
  }), [providers, presets, regionPreference, locale])

  const selectedDetailProvider = useMemo(
    () => providers.find((provider) => provider.id === detailProviderId) || null,
    [providers, detailProviderId],
  )

  const handleRegionPreferenceChange = useCallback((preference) => {
    if (!isProviderRegionPreference(preference)) return
    setRegionPreference(preference)
    saveProviderRegionPreference(preference)
    setAddState((current) => reduceAddFlow(current, { type: 'region', preference }))
  }, [])

  const openAdd = useCallback((segment) => {
    const hasRecommended = presets.length > 0
    const fallbackSegment = defaultAddSegmentForView(hasRecommended)
    const nextSegment = segment || fallbackSegment
    setAddState((current) => {
      const opened = openAddFlow(current, nextSegment)
      return reduceAddFlow(opened, { type: 'region', preference: regionPreference })
    })
    setScreen('add')
  }, [presets.length, regionPreference])

  const openAdvanced = useCallback((providerId = null, type = providerId ? 'provider' : null) => {
    setAdvancedRequest({ providerId, type, nonce: Date.now() })
    setScreen('advanced')
  }, [])

  const openDetail = useCallback((providerId) => {
    initialFocusProviderIdRef.current = providerId || null
    setDetailProviderId(providerId)
    setScreen('detail')
  }, [])

  const handleAddEvent = useCallback((event) => {
    if (!event || typeof event !== 'object') return
    if (event.type === 'back' || event.type === 'escape') {
      // In the empty overview root, let Escape bubble to the settings shell.
      if (
        event.type === 'escape'
        && screen === 'overview'
        && overview.isEmpty
        && addState.step === 'choose'
        && !addState.query.trim()
        && !addState.showAll
        && !addState.revealedMore
      ) {
        return
      }
      const result = event.type === 'back' ? backAddFlow(addState) : escapeAddFlow(addState)
      setAddState(result.state)
      if (result.exitTo) {
        setScreen('overview')
      }
      return
    }
    const next = reduceAddFlow(addState, event)
    setAddState(next)
    if (screen === 'overview' && overview.isEmpty && next.step !== 'choose') {
      setScreen('add')
    }
  }, [addState, screen, overview.isEmpty])

  const handleStartUsing = useCallback(() => {
    try { notifyModelCatalogChanged() } catch {}
    if (onClose) {
      onClose()
      return
    }
    navigate('/chat')
  }, [navigate, onClose])

  const handleOAuthConnected = useCallback(async (provider) => {
    if (!provider?.id) return
    const url = normalizedUrl(provider.base_url)
    const preset = presets.find((item) => item.id === provider.id)
      || presets.find((item) => normalizedUrl(item.base_url) === url)
      || presets.find((item) => (item.name || '').toLowerCase() === (provider.name || '').toLowerCase())
      || null
    try {
      if (preset) {
        await runOAuthModelSetup({
          preset,
          providerId: provider.id,
          providerName: provider.name || preset.name || provider.id,
          intent: 'recommended',
          baseline: 'catalog',
          timeoutMs: 20_000,
        })
      }
    } catch (error) {
      if (!isAbortError(error)) {
        onErrorRef.current?.(error?.message || t('models.auth.oauthSetupWarning'))
      }
    } finally {
      try { notifyModelCatalogChanged() } catch {}
      await reloadProviders({ showLoading: false })
    }
  }, [presets, reloadProviders, t])

  const handleAuthChanged = useCallback(async () => {
    try { notifyModelCatalogChanged() } catch {}
    await reloadProviders({ showLoading: false })
  }, [reloadProviders])

  const handleAddModelsManually = useCallback((providerId) => {
    setAdvancedRequest({ providerId, type: 'new-model', nonce: Date.now() })
    setScreen('advanced')
  }, [])

  const addService = (
    <AddModelService
      state={addState}
      onEvent={handleAddEvent}
      providers={providers}
      presets={presets}
      loading={loading}
      locale={locale}
      embeddedEmpty={screen === 'overview' && overview.isEmpty}
      onRegionPreferenceChange={handleRegionPreferenceChange}
      onManageProvider={openDetail}
      onOpenAdvanced={() => openAdvanced()}
      onStartUsing={handleStartUsing}
      onViewProvider={openDetail}
      onAddModelsManually={handleAddModelsManually}
      onError={(message) => onErrorRef.current?.(message)}
    />
  )

  if (screen === 'advanced') {
    return (
      <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto pr-1">
        <ModelAdvancedEditor
          key={advancedRequest.nonce}
          providers={providers}
          presets={presets}
          loading={loading}
          onReload={() => reloadProviders({ showLoading: false })}
          onBackToOverview={() => setScreen('overview')}
          onError={(message) => onErrorRef.current?.(message)}
          onSuccess={(message) => onSuccessRef.current?.(message)}
          onOAuthConnected={handleOAuthConnected}
          onAuthChanged={handleAuthChanged}
          initialSelection={advancedRequest.providerId
            ? { type: advancedRequest.type || 'provider', providerId: advancedRequest.providerId }
            : null}
        />
      </div>
    )
  }

  if (screen === 'detail') {
    return (
      <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto pr-1">
        <ModelProviderDetailScreen
          key={detailProviderId || 'detail'}
          provider={selectedDetailProvider}
          providers={providers}
          presets={presets}
          onReload={() => reloadProviders({ showLoading: false })}
          onBack={() => setScreen('overview')}
          onOpenAdvanced={(providerId) => openAdvanced(providerId, 'provider')}
          onAuthChanged={handleAuthChanged}
          onOAuthConnected={handleOAuthConnected}
          onError={(message) => onErrorRef.current?.(message)}
          onSuccess={(message) => onSuccessRef.current?.(message)}
        />
      </div>
    )
  }

  if (screen === 'add') {
    return <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">{addService}</div>
  }

  return (
    <div className={`flex min-h-0 min-w-0 flex-1 flex-col ${overview.isEmpty ? 'overflow-hidden' : 'overflow-y-auto pr-1'}`}>
      <ModelsOverview
        overview={overview}
        loading={loading}
        loadError={loadError}
        regionPreference={regionPreference}
        onRegionPreferenceChange={handleRegionPreferenceChange}
        onAddService={() => openAdd()}
        onOpenAdvanced={() => openAdvanced()}
        onManageProvider={openDetail}
        addButtonRef={addButtonRef}
        advancedButtonRef={advancedButtonRef}
        emptyAdd={loading ? null : addService}
      />
    </div>
  )
}
