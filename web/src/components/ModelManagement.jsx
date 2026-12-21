import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Check, Loader2, Plus, Server } from 'lucide-react'
import { useI18n } from '../lib/i18n'
import {
  batchUpdateModels,
  createModel,
  createProvider,
  deleteModel,
  deleteProvider,
  getProviderPresets,
  getProviders,
  importModels,
  notifyModelCatalogChanged,
  searchModelCatalog,
  setDefaultModel,
  testModel,
  testProvider,
  updateModel,
  updateProvider,
} from '../lib/llm'
import { ConfirmDialog } from './ConfirmDialog'
import { AddModelsModal } from './models/AddModelsModal'
import { AddProviderModal } from './models/AddProviderModal'
import { ModelDetail } from './models/ModelDetail'
import { ModelSidebar } from './models/ModelSidebar'
import { ProviderDetail } from './models/ProviderDetail'
import {
  THINKING_LEVELS,
  catalogModelToImport,
  emptyModel,
  emptyProvider,
  modelToForm,
  normalizedUrl,
  parseJson,
  parseJsonValue,
  providerToForm,
  rowsToHeaders,
  thinkingMapFromForm,
  thinkingMapToForm,
} from './models/helpers'
import { primaryBtnCls, secondaryBtnCls } from './models/ui'

export function ModelManagement({ onError, onSuccess }) {
  const { t } = useI18n()
  const [providers, setProviders] = useState([])
  const [presets, setPresets] = useState([])
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)

  const [selection, setSelection] = useState({ type: 'none' })
  const [expanded, setExpanded] = useState(() => new Set())
  const [sidebarQuery, setSidebarQuery] = useState('')

  const [addProviderOpen, setAddProviderOpen] = useState(false)
  const [addModels, setAddModels] = useState(null)

  const [providerForm, setProviderForm] = useState(emptyProvider)
  const [providerBaseline, setProviderBaseline] = useState(() => JSON.stringify(emptyProvider))
  const [pendingPreset, setPendingPreset] = useState(null)
  const [apiKeyClear, setApiKeyClear] = useState(false)

  const [modelForm, setModelForm] = useState(emptyModel)
  const [modelBaseline, setModelBaseline] = useState(() => JSON.stringify(emptyModel))

  const [formError, setFormError] = useState('')
  const [testState, setTestState] = useState({ phase: 'idle', message: '' })
  const [autofill, setAutofill] = useState({ loading: false, message: '' })
  const [confirm, setConfirm] = useState(null)

  const testRequestRef = useRef(0)

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const data = await getProviders()
      const list = data?.providers || []
      setProviders(list)
      notifyModelCatalogChanged()
      return list
    } catch (error) {
      onError?.(error.message)
      return []
    } finally {
      setLoading(false)
    }
  }, [onError])

  useEffect(() => { void load() }, [load])

  useEffect(() => {
    getProviderPresets()
      .then((data) => setPresets(data?.presets || []))
      .catch(() => setPresets([]))
  }, [])

  const selectedProvider = useMemo(
    () => providers.find((provider) => provider.id === selection.providerId) || null,
    [providers, selection.providerId],
  )
  const selectedModel = useMemo(() => {
    if (selection.type !== 'model') return null
    return selectedProvider?.models?.find((model) => model.id === selection.modelId) || null
  }, [selectedProvider, selection])

  const defaultModel = useMemo(() => {
    for (const provider of providers) {
      const model = (provider.models || []).find((item) => item.is_default)
      if (model) return model
    }
    return null
  }, [providers])
  const findPresetForProvider = useCallback((provider) => {
    if (!provider) return null
    const url = normalizedUrl(provider.base_url)
    return presets.find((preset) => normalizedUrl(preset.base_url) === url)
      || presets.find((preset) => (preset.name || '').toLowerCase() === (provider.name || '').toLowerCase())
      || null
  }, [presets])

  const matchedPreset = useMemo(
    () => (selection.type === 'provider' ? findPresetForProvider(selectedProvider) : null),
    [selection.type, selectedProvider, findPresetForProvider],
  )

  const providerDirty = selection.type === 'new-provider'
    ? JSON.stringify(providerForm) !== JSON.stringify(emptyProvider)
    : selection.type === 'provider'
      ? JSON.stringify(providerForm) !== providerBaseline || apiKeyClear
      : false
  const modelDirty = selection.type === 'new-model'
    ? JSON.stringify(modelForm) !== JSON.stringify(emptyModel)
    : selection.type === 'model'
      ? JSON.stringify(modelForm) !== modelBaseline
      : false
  const dirty = providerDirty || modelDirty
  const selectionActive = selection.type !== 'none'

  const expandProvider = useCallback((providerId) => {
    setExpanded((prev) => {
      if (prev.has(providerId)) return prev
      const next = new Set(prev)
      next.add(providerId)
      return next
    })
  }, [])

  const toggleExpanded = (providerId) => {
    setExpanded((prev) => {
      const next = new Set(prev)
      if (next.has(providerId)) next.delete(providerId)
      else next.add(providerId)
      return next
    })
  }

  const resetTransient = () => {
    setFormError('')
    setTestState({ phase: 'idle', message: '' })
    setAutofill({ loading: false, message: '' })
  }

  const commitSelection = (next) => {
    setSelection(next)
    resetTransient()
    if (next.providerId) expandProvider(next.providerId)
  }

  const guardDirty = (action) => {
    if (!dirty) {
      action()
      return
    }
    setConfirm({
      title: t('models.unsavedTitle'),
      message: t('models.unsavedDiscardConfirm'),
      confirmText: t('models.discardChanges'),
      cancelText: t('common.cancel'),
      variant: 'warning',
      onConfirm: () => action(),
    })
  }

  const applySelectProvider = (provider) => {
    const form = providerToForm(provider)
    setProviderForm(form)
    setProviderBaseline(JSON.stringify(form))
    setApiKeyClear(false)
    setPendingPreset(null)
    commitSelection({ type: 'provider', providerId: provider.id })
  }

  const selectProvider = (provider) => {
    if (selection.type === 'provider' && selection.providerId === provider.id) return
    guardDirty(() => applySelectProvider(provider))
  }

  const selectModel = (provider, model) => {
    if (selection.type === 'model' && selection.modelId === model.id) return
    guardDirty(() => {
      const form = modelToForm(model)
      setModelForm(form)
      setModelBaseline(JSON.stringify(form))
      commitSelection({ type: 'model', providerId: provider.id, modelId: model.id })
    })
  }

  const selectNewModel = (provider) => {
    guardDirty(() => {
      setModelForm(emptyModel)
      setModelBaseline(JSON.stringify(emptyModel))
      commitSelection({ type: 'new-model', providerId: provider.id })
    })
  }

  const applyPreset = (preset) => {
    setAddProviderOpen(false)
    const form = preset ? {
      ...emptyProvider,
      name: preset.name,
      api: preset.api,
      base_url: preset.base_url,
    } : { ...emptyProvider }
    setProviderForm(form)
    setProviderBaseline(JSON.stringify(emptyProvider))
    setPendingPreset(preset || null)
    setApiKeyClear(false)
    commitSelection({ type: 'new-provider' })
  }

  const choosePreset = (preset) => {
    guardDirty(() => applyPreset(preset))
  }

  const selectNone = () => {
    guardDirty(() => {
      setSelection({ type: 'none' })
      resetTransient()
    })
  }

  const setProviderField = (key, value) => {
    setProviderForm((prev) => ({ ...prev, [key]: value }))
    setFormError('')
  }

  const setModelField = (key, value) => {
    setModelForm((prev) => ({ ...prev, [key]: value }))
    setFormError('')
    setAutofill((prev) => (prev.message ? { ...prev, message: '' } : prev))
  }

  const providerPayload = () => {
    const payload = {
      name: providerForm.name.trim(),
      api: providerForm.api,
      base_url: providerForm.base_url.trim(),
      headers: rowsToHeaders(providerForm.headers),
      compat: parseJson(providerForm.compat, 'Compat'),
      is_enabled: providerForm.is_enabled,
    }
    if (providerForm.api_key) payload.api_key = providerForm.api_key
    if (apiKeyClear) payload.api_key = ''
    return payload
  }

  const saveProvider = async () => {
    setSaving(true)
    setFormError('')
    try {
      const payload = providerPayload()
      const created = selection.type === 'new-provider'
      const existingPreset = created ? null : findPresetForProvider(selectedProvider)
      const presetToImport = created ? pendingPreset : existingPreset
      const shouldImport = Boolean(
        presetToImport?.models?.length
        && (created || (selectedProvider?.models?.length || 0) === 0),
      )
      const saved = created
        ? await createProvider(payload)
        : await updateProvider(selectedProvider.id, payload)
      let imported = 0
      let importError = ''
      if (shouldImport) {
        try {
          const items = presetToImport.models.map((model) => catalogModelToImport(model, saved, presetToImport))
          const result = await importModels(saved.id, items)
          imported = result?.added ?? items.length
        } catch (error) {
          importError = error.message
        }
      }
      const list = await load()
      const fresh = list.find((provider) => provider.id === saved.id) || saved
      const form = providerToForm(fresh)
      setProviderForm(form)
      setProviderBaseline(JSON.stringify(form))
      setApiKeyClear(false)
      setPendingPreset(null)
      setSelection({ type: 'provider', providerId: fresh.id })
      expandProvider(fresh.id)
      if (importError) {
        setFormError(importError)
        onError?.(importError)
      } else {
        onSuccess?.(imported
          ? t('models.providerSavedImported', { count: imported })
          : t('models.providerSaved'))
      }
    } catch (error) {
      setFormError(error.message)
      onError?.(error.message)
    } finally {
      setSaving(false)
    }
  }

  const modelPayload = () => {
    const payload = {
      model_id: modelForm.model_id.trim(),
      name: modelForm.name.trim() || undefined,
      api: modelForm.api || undefined,
      base_url: modelForm.base_url.trim() || undefined,
      context_window: modelForm.context_window === '' ? undefined : Number(modelForm.context_window),
      max_tokens: modelForm.max_tokens === '' ? undefined : Number(modelForm.max_tokens),
      reasoning: modelForm.reasoning,
      input: modelForm.image ? ['text', 'image'] : ['text'],
      headers: rowsToHeaders(modelForm.headers),
      compat: parseJson(modelForm.compat, 'Compat'),
      is_enabled: modelForm.is_enabled,
    }
    const costs = [modelForm.cost_input, modelForm.cost_output, modelForm.cost_cache_read, modelForm.cost_cache_write]
    if (costs.some((value) => value !== '')) {
      payload.cost = {
        input: Number(modelForm.cost_input || 0),
        output: Number(modelForm.cost_output || 0),
        cacheRead: Number(modelForm.cost_cache_read || 0),
        cacheWrite: Number(modelForm.cost_cache_write || 0),
      }
    }
    const thinking = thinkingMapFromForm(modelForm.thinking_map)
    if (Object.keys(thinking).length > 0 || selection.type === 'model') {
      payload.thinking_level_map = thinking
    }
    const imageBytes = Number(modelForm.image_max_bytes)
    if (modelForm.image_max_bytes !== '' && Number.isFinite(imageBytes) && imageBytes > 0) {
      payload.input_limits = { images: { resize: { maxBytes: Math.floor(imageBytes) } } }
    } else if (selection.type === 'model' && selectedModel?.input_limits) {
      payload.input_limits = {}
    }
    const tiers = parseJsonValue(modelForm.cost_tiers, 'Cost tiers')
    const hasTiers = Array.isArray(tiers)
      ? tiers.length > 0
      : Boolean(tiers && typeof tiers === 'object' && Object.keys(tiers).length > 0)
    if (hasTiers) payload.cost_tiers = tiers
    else if (selection.type === 'model' && selectedModel?.cost?.tiers) payload.cost_tiers = {}
    return payload
  }

  const saveModel = async () => {
    setSaving(true)
    setFormError('')
    try {
      const payload = modelPayload()
      const created = selection.type === 'new-model'
      const saved = created
        ? await createModel(selection.providerId, payload)
        : await updateModel(selectedModel.id, payload)
      const list = await load()
      const freshProvider = list.find((provider) => provider.id === selection.providerId)
      const freshModel = freshProvider?.models?.find((model) => model.id === saved.id) || saved
      const form = modelToForm(freshModel)
      setModelForm(form)
      setModelBaseline(JSON.stringify(form))
      setSelection({ type: 'model', providerId: selection.providerId, modelId: freshModel.id })
      expandProvider(selection.providerId)
      onSuccess?.(t('models.modelSaved'))
    } catch (error) {
      setFormError(error.message)
      onError?.(error.message)
    } finally {
      setSaving(false)
    }
  }

  const discardChanges = () => {
    if (selection.type === 'provider' && selectedProvider) {
      const form = providerToForm(selectedProvider)
      setProviderForm(form)
      setProviderBaseline(JSON.stringify(form))
      setApiKeyClear(false)
    } else if (selection.type === 'new-provider') {
      setProviderForm(emptyProvider)
      setProviderBaseline(JSON.stringify(emptyProvider))
      setPendingPreset(null)
      setApiKeyClear(false)
    } else if (selection.type === 'model' && selectedModel) {
      const form = modelToForm(selectedModel)
      setModelForm(form)
      setModelBaseline(JSON.stringify(form))
    } else if (selection.type === 'new-model') {
      setModelForm(emptyModel)
      setModelBaseline(JSON.stringify(emptyModel))
    }
    setFormError('')
    setAutofill({ loading: false, message: '' })
  }

  const runTestProvider = async () => {
    if (!selectedProvider) return
    const requestId = ++testRequestRef.current
    setTestState({ phase: 'running', message: t('models.testing') })
    try {
      const result = await testProvider(selectedProvider.id)
      if (requestId !== testRequestRef.current) return
      if (result.ok) {
        const parts = [
          t('models.testSuccess'),
          result.status ? `HTTP ${result.status}` : null,
          result.latency_ms != null ? `${result.latency_ms}ms` : null,
          result.model_count != null ? t('models.modelCountShort', { count: result.model_count }) : null,
        ].filter(Boolean)
        setTestState({ phase: 'success', message: parts.join(' · ') })
      } else {
        const parts = [t('models.testFailed'), result.status ? `HTTP ${result.status}` : null, result.error].filter(Boolean)
        setTestState({ phase: 'error', message: parts.join(' · ') })
      }
    } catch (error) {
      if (requestId !== testRequestRef.current) return
      setTestState({ phase: 'error', message: error.message })
    }
  }

  const runTestModel = async () => {
    if (!selectedModel) return
    const requestId = ++testRequestRef.current
    setTestState({ phase: 'running', message: t('models.testing') })
    try {
      const result = await testModel(selectedModel.id)
      if (requestId !== testRequestRef.current) return
      if (result.ok) {
        const parts = [
          t('models.testSuccess'),
          result.status ? `HTTP ${result.status}` : null,
          result.latency_ms != null ? `${result.latency_ms}ms` : null,
        ].filter(Boolean)
        setTestState({ phase: 'success', message: parts.join(' · ') })
      } else {
        const parts = [t('models.testFailed'), result.status ? `HTTP ${result.status}` : null, result.error].filter(Boolean)
        setTestState({ phase: 'error', message: parts.join(' · ') })
      }
    } catch (error) {
      if (requestId !== testRequestRef.current) return
      setTestState({ phase: 'error', message: error.message })
    }
  }

  const fillModelFromCatalog = async () => {
    const query = modelForm.model_id.trim()
    if (!query) return
    setAutofill({ loading: true, message: '' })
    try {
      const data = await searchModelCatalog({
        q: query,
        provider: selectedProvider?.name || '',
        base_url: selectedProvider?.base_url || '',
        limit: 20,
      })
      const entries = data?.entries || []
      const normalizedQuery = query.toLowerCase()
      const exact = entries.filter((entry) => (entry.model_id || '').toLowerCase() === normalizedQuery)
      const match = exact[0] || entries[0]
      if (!match) {
        setAutofill({ loading: false, message: t('models.catalogNoMatch') })
        return
      }
      const next = { ...modelForm }
      let filled = 0
      if (!next.name && match.name) { next.name = match.name; filled += 1 }
      if (!next.api && match.api && match.api !== selectedProvider?.api) { next.api = match.api; filled += 1 }
      if (!next.base_url && match.base_url && normalizedUrl(match.base_url) !== normalizedUrl(selectedProvider?.base_url)) {
        next.base_url = match.base_url
        filled += 1
      }
      if (match.context_window && next.context_window === '') {
        next.context_window = String(match.context_window)
        filled += 1
      }
      if (match.max_tokens && next.max_tokens === '') {
        next.max_tokens = String(match.max_tokens)
        filled += 1
      }
      if (match.reasoning && !next.reasoning) { next.reasoning = true; filled += 1 }
      if (match.input?.includes('image') && !next.image) { next.image = true; filled += 1 }
      if (match.cost) {
        const costFields = [
          ['cost_input', match.cost.input],
          ['cost_output', match.cost.output],
          ['cost_cache_read', match.cost.cacheRead],
          ['cost_cache_write', match.cost.cacheWrite],
        ]
        for (const [key, value] of costFields) {
          if (next[key] === '' && value !== undefined && value !== null) {
            next[key] = String(value)
            filled += 1
          }
        }
      }
      if (match.thinking_level_map && THINKING_LEVELS.every((level) => !next.thinking_map?.[level])) {
        next.thinking_map = thinkingMapToForm(match.thinking_level_map)
        filled += 1
      }
      if (match.compat && next.compat.trim() === '{}') {
        next.compat = JSON.stringify(match.compat, null, 2)
        filled += 1
      }
      if (match.cost_tiers && next.cost_tiers.trim() === '{}') {
        next.cost_tiers = JSON.stringify(match.cost_tiers, null, 2)
        filled += 1
      }
      setModelForm(next)
      setAutofill({
        loading: false,
        message: filled > 0 ? t('models.catalogFilled', { count: filled }) : t('models.catalogNothingFilled'),
      })
    } catch (error) {
      setAutofill({ loading: false, message: error.message })
      onError?.(error.message)
    }
  }

  const setDefault = async (model) => {
    try {
      await setDefaultModel(model.id)
      await load()
      onSuccess?.(t('models.defaultSaved'))
    } catch (error) {
      onError?.(error.message)
    }
  }

  const setBatchEnabled = async (enabled) => {
    if (!selectedProvider) return
    try {
      await batchUpdateModels({ provider_id: selectedProvider.id, is_enabled: enabled })
      await load()
      onSuccess?.(t('models.batchUpdated', { count: selectedProvider.models?.length || 0 }))
    } catch (error) {
      setFormError(error.message)
      onError?.(error.message)
    }
  }

  const requestDeleteProvider = () => {
    if (!selectedProvider) return
    const target = selectedProvider
    setConfirm({
      title: t('common.delete'),
      message: t('models.deleteMessage', { name: target.name }),
      confirmText: t('common.delete'),
      cancelText: t('common.cancel'),
      onConfirm: async () => {
        try {
          await deleteProvider(target.id)
          await load()
          setSelection({ type: 'none' })
          resetTransient()
          onSuccess?.(t('models.deleted'))
        } catch (error) {
          onError?.(error.message)
        }
      },
    })
  }

  const requestDeleteModel = () => {
    if (!selectedModel) return
    const target = selectedModel
    const providerId = selection.providerId
    setConfirm({
      title: t('common.delete'),
      message: t('models.deleteMessage', { name: target.name || target.model_id }),
      confirmText: t('common.delete'),
      cancelText: t('common.cancel'),
      onConfirm: async () => {
        try {
          await deleteModel(target.id)
          const list = await load()
          const provider = list.find((item) => item.id === providerId)
          if (provider) {
            const form = providerToForm(provider)
            setProviderForm(form)
            setProviderBaseline(JSON.stringify(form))
            setSelection({ type: 'provider', providerId })
          } else {
            setSelection({ type: 'none' })
          }
          resetTransient()
          onSuccess?.(t('models.deleted'))
        } catch (error) {
          onError?.(error.message)
        }
      },
    })
  }

  const handleModelsImported = async (count) => {
    setAddModels(null)
    await load()
    onSuccess?.(t('models.imported', { count }))
  }

  const summary = useMemo(() => {
    let models = 0
    let enabled = 0
    for (const provider of providers) {
      for (const model of provider.models || []) {
        models += 1
        if (model.is_enabled) enabled += 1
      }
    }
    return { models, enabled }
  }, [providers])

  const saveLabel = (() => {
    if (selection.type === 'new-provider') {
      if (pendingPreset?.models?.length) {
        return saving
          ? t('models.savingImporting')
          : t('models.saveAndImport')
      }
      return saving ? t('common.saving') : t('models.saveProvider')
    }
    if (selection.type === 'new-model') return saving ? t('common.saving') : t('models.saveModel')
    return saving ? t('common.saving') : t('models.saveChanges')
  })()

  const statusText = formError
    ? formError
    : saving
      ? t('models.saving')
      : dirty
        ? t('models.unsavedChanges')
        : (selection.type === 'new-provider' || selection.type === 'new-model')
          ? t('models.nothingEntered')
          : t('models.allSaved')

  const addModelsProvider = addModels
    ? providers.find((provider) => provider.id === addModels.providerId) || null
    : null

  return (
    <div className="flex min-h-0 flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px] text-muted-foreground">
          <span>{t('models.summaryProviders', { count: providers.length })}</span>
          <span>{t('models.summaryModels', { count: summary.models })}</span>
          <span>{t('models.summaryEnabled', { count: summary.enabled })}</span>
          {defaultModel ? (
            <span>{t('models.summaryDefault', { name: defaultModel.name || defaultModel.model_id })}</span>
          ) : null}
        </div>
        <button type="button" onClick={() => setAddProviderOpen(true)} className={primaryBtnCls}>
          <Plus className="h-3.5 w-3.5" /> {t('models.addProvider')}
        </button>
      </div>

      <div className="grid min-h-[540px] md:grid-cols-[280px_minmax(0,1fr)]">
        <div className={`min-h-0 min-w-0 flex-col md:sticky md:top-0 md:flex md:max-h-[calc(100vh-9rem)] md:self-start ${selectionActive ? 'hidden' : 'flex flex-1'}`}>
          <ModelSidebar
            providers={providers}
            loading={loading}
            selection={selection}
            expanded={expanded}
            onToggleExpanded={toggleExpanded}
            query={sidebarQuery}
            onQueryChange={setSidebarQuery}
            onSelectProvider={selectProvider}
            onSelectModel={selectModel}
            onAddModel={selectNewModel}
            presetForProvider={findPresetForProvider}
          />
        </div>

        <section className={`min-w-0 ${selectionActive ? 'block' : 'hidden md:block'}`}>
          <div className="min-w-0 pb-4 md:pl-5">
            {selection.type === 'none' ? (
              <div className="flex h-full min-h-[320px] flex-col items-center justify-center gap-3 text-center">
                <span className="grid h-12 w-12 place-items-center rounded-xl border border-border bg-surface-2 text-muted-foreground">
                  <Server className="h-5 w-5" />
                </span>
                <div>
                  <p className="text-[13px] font-medium text-foreground">{t('models.emptySelectionTitle')}</p>
                  <p className="mt-1 max-w-xs text-[11px] text-muted-foreground">{t('models.selectHint')}</p>
                </div>
              </div>
            ) : selection.type === 'new-provider' || selection.type === 'provider' ? (
              <ProviderDetail
                key={selection.type === 'new-provider' ? 'new-provider' : selectedProvider?.id}
                existing={selection.type === 'provider'}
                provider={selectedProvider}
                form={providerForm}
                setField={setProviderField}
                preset={pendingPreset}
                matchedPreset={matchedPreset}
                apiKeyClear={apiKeyClear}
                onRequestClearKey={() => {
                  setApiKeyClear(true)
                  setProviderField('api_key', '')
                }}
                onCancelClearKey={() => setApiKeyClear(false)}
                testState={testState}
                onTest={runTestProvider}
                onOpenAddModels={(tab) => {
                  if (selectedProvider) setAddModels({ providerId: selectedProvider.id, tab })
                }}
                onBatchEnabled={setBatchEnabled}
                onDelete={requestDeleteProvider}
                onBack={selectNone}
              />
            ) : (
              <ModelDetail
                key={selection.type === 'new-model' ? `new-model-${selection.providerId}` : selectedModel?.id}
                existing={selection.type === 'model'}
                provider={selectedProvider}
                model={selectedModel}
                form={modelForm}
                setField={setModelField}
                testState={testState}
                onTest={runTestModel}
                autofill={autofill}
                onAutofill={fillModelFromCatalog}
                onSetDefault={() => { if (selectedModel) void setDefault(selectedModel) }}
                onDelete={requestDeleteModel}
                onBack={selectNone}
              />
            )}
          </div>

          {selectionActive ? (
            <div className="sticky bottom-0 z-10 flex flex-wrap items-center justify-between gap-2 bg-card/95 py-3 shadow-[0_-6px_16px_-14px_rgba(0,0,0,0.35)] backdrop-blur md:pl-5">
              <div className={`min-w-0 flex-1 truncate text-[11px] ${formError ? 'text-destructive' : 'text-muted-foreground'}`}>
                {statusText}
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <button
                  type="button"
                  onClick={discardChanges}
                  disabled={!dirty || saving}
                  className={secondaryBtnCls}
                >
                  {t('models.discardChanges')}
                </button>
                <button
                  type="button"
                  onClick={() => { void (selection.type === 'provider' || selection.type === 'new-provider' ? saveProvider() : saveModel()) }}
                  disabled={!dirty || saving}
                  className={primaryBtnCls}
                >
                  {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Check className="h-3.5 w-3.5" />}
                  {saveLabel}
                </button>
              </div>
            </div>
          ) : null}
        </section>
      </div>

      <AddProviderModal
        open={addProviderOpen}
        presets={presets}
        onClose={() => setAddProviderOpen(false)}
        onSelect={choosePreset}
      />

      <AddModelsModal
        open={Boolean(addModels)}
        provider={addModelsProvider}
        presets={presets}
        initialTab={addModels?.tab || 'catalog'}
        onClose={() => setAddModels(null)}
        onImported={handleModelsImported}
        onError={(message) => onError?.(message)}
      />

      <ConfirmDialog
        isOpen={Boolean(confirm)}
        onClose={() => setConfirm(null)}
        onConfirm={() => { confirm?.onConfirm?.() }}
        title={confirm?.title}
        message={confirm?.message}
        confirmText={confirm?.confirmText}
        cancelText={confirm?.cancelText}
        variant={confirm?.variant || 'destructive'}
      />
    </div>
  )
}
