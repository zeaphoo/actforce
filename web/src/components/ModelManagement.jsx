import { useCallback, useEffect, useMemo, useState } from 'react'
import { Check, Loader2, Plus, RefreshCw, Server, Star, Trash2, X } from 'lucide-react'
import { useI18n } from '../lib/i18n'
import { ConfirmDialog } from './ConfirmDialog'
import {
  createModel,
  createProvider,
  deleteModel,
  deleteProvider,
  discoverModels,
  getProviderPresets,
  getProviders,
  importModels,
  setDefaultModel,
  testModel,
  testProvider,
  updateModel,
  updateProvider,
} from '../lib/llm'

const API_OPTIONS = [
  { value: 'openai-completions', label: 'OpenAI Completions' },
  { value: 'openai-responses', label: 'OpenAI Responses' },
  { value: 'anthropic-messages', label: 'Anthropic Messages' },
]

const inputCls =
  'h-8 w-full rounded-md border border-border bg-background px-2 text-[12px] text-foreground outline-none placeholder:text-muted-foreground/60 focus:border-primary'
const areaCls =
  'min-h-[72px] w-full rounded-md border border-border bg-background px-2 py-1.5 font-mono text-[11px] text-foreground outline-none placeholder:text-muted-foreground/60 focus:border-primary'

const emptyProvider = {
  name: '',
  api: 'openai-completions',
  base_url: '',
  api_key: '',
  headers: '{}',
  compat: '{}',
  is_enabled: true,
}

const emptyModel = {
  model_id: '',
  name: '',
  api: '',
  base_url: '',
  context_window: '',
  max_tokens: '',
  reasoning: false,
  image: false,
  is_enabled: true,
  headers: '{}',
  compat: '{}',
  cost_input: '',
  cost_output: '',
  cost_cache_read: '',
  cost_cache_write: '',
}

function Field({ label, children, hint }) {
  return (
    <label className="block">
      <span className="mb-1 block text-[11px] font-medium text-muted-foreground">{label}</span>
      {children}
      {hint ? <span className="mt-1 block text-[10px] text-muted-foreground">{hint}</span> : null}
    </label>
  )
}

function parseJson(text, label) {
  const value = text.trim()
  if (!value) return {}
  try {
    const parsed = JSON.parse(value)
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) return parsed
  } catch {}
  throw new Error(`${label} JSON invalid`)
}

function providerToForm(provider) {
  return {
    name: provider.name || '',
    api: provider.api || 'openai-completions',
    base_url: provider.base_url || '',
    api_key: '',
    headers: JSON.stringify(provider.headers || {}, null, 2),
    compat: JSON.stringify(provider.compat || {}, null, 2),
    is_enabled: Boolean(provider.is_enabled),
  }
}

function modelToForm(model) {
  return {
    model_id: model.model_id || '',
    name: model.name || '',
    api: model.api || '',
    base_url: model.base_url || '',
    context_window: model.context_window ?? '',
    max_tokens: model.max_tokens ?? '',
    reasoning: Boolean(model.reasoning),
    image: Boolean(model.input?.includes('image')),
    is_enabled: Boolean(model.is_enabled),
    headers: JSON.stringify(model.headers || {}, null, 2),
    compat: JSON.stringify(model.compat || {}, null, 2),
    cost_input: model.cost?.input ?? '',
    cost_output: model.cost?.output ?? '',
    cost_cache_read: model.cost?.cacheRead ?? '',
    cost_cache_write: model.cost?.cacheWrite ?? '',
  }
}

export function ModelManagement({ onError, onSuccess }) {
  const { t } = useI18n()
  const [providers, setProviders] = useState([])
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [selection, setSelection] = useState({ type: 'none' })
  const [providerForm, setProviderForm] = useState(emptyProvider)
  const [modelForm, setModelForm] = useState(emptyModel)
  const [apiKeyClear, setApiKeyClear] = useState(false)
  const [discover, setDiscover] = useState({ open: false, loading: false, models: [], selected: [] })
  const [presetPickerOpen, setPresetPickerOpen] = useState(false)
  const [presetSearch, setPresetSearch] = useState('')
  const [presets, setPresets] = useState([])
  const [pendingPreset, setPendingPreset] = useState(null)
  const [confirm, setConfirm] = useState(null)

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const data = await getProviders()
      setProviders(data?.providers || [])
    } catch (error) {
      onError?.(error.message)
    } finally {
      setLoading(false)
    }
  }, [onError])

  useEffect(() => { load() }, [load])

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

  useEffect(() => {
    if (selection.type === 'provider' && selectedProvider) {
      setProviderForm(providerToForm(selectedProvider))
      setApiKeyClear(false)
    }
  }, [selection.type, selectedProvider])

  useEffect(() => {
    if (selection.type === 'model' && selectedModel) {
      setModelForm(modelToForm(selectedModel))
    }
    if (selection.type === 'new-model') {
      setModelForm(emptyModel)
    }
  }, [selection.type, selectedModel])

  const setProviderField = (key, value) => setProviderForm((prev) => ({ ...prev, [key]: value }))

  const choosePreset = (preset) => {
    setPendingPreset(preset || null)
    setSelection({ type: 'new-provider' })
    setProviderForm(preset ? {
      ...emptyProvider,
      name: preset.name,
      api: preset.api,
      base_url: preset.base_url,
    } : emptyProvider)
    setApiKeyClear(false)
    setPresetPickerOpen(false)
    setPresetSearch('')
  }
  const setModelField = (key, value) => setModelForm((prev) => ({ ...prev, [key]: value }))

  const providerPayload = () => {
    const headers = parseJson(providerForm.headers, 'Headers')
    const compat = parseJson(providerForm.compat, 'Compat')
    const payload = {
      name: providerForm.name.trim(),
      api: providerForm.api,
      base_url: providerForm.base_url.trim(),
      headers,
      compat,
      is_enabled: providerForm.is_enabled,
    }
    if (providerForm.api_key) payload.api_key = providerForm.api_key
    if (apiKeyClear) payload.api_key = ''
    return payload
  }

  const saveProvider = async () => {
    setSaving(true)
    try {
      const payload = providerPayload()
      const created = selection.type === 'new-provider'
      const saved = created
        ? await createProvider(payload)
        : await updateProvider(selectedProvider.id, payload)
      if (created && pendingPreset?.models?.length) {
        for (const model of pendingPreset.models) {
          await createModel(saved.id, {
            model_id: model.model_id,
            name: model.name,
            context_window: model.context_window,
            max_tokens: model.max_tokens,
            reasoning: model.reasoning,
            input: model.input,
          })
        }
        setPendingPreset(null)
      }
      await load()
      setSelection({ type: 'provider', providerId: saved.id })
      onSuccess?.(t('models.providerSaved'))
    } catch (error) {
      onError?.(error.message)
    } finally {
      setSaving(false)
    }
  }

  const modelPayload = () => {
    const headers = parseJson(modelForm.headers, 'Headers')
    const compat = parseJson(modelForm.compat, 'Compat')
    const payload = {
      model_id: modelForm.model_id.trim(),
      name: modelForm.name.trim() || undefined,
      api: modelForm.api || undefined,
      base_url: modelForm.base_url.trim() || undefined,
      context_window: modelForm.context_window === '' ? undefined : Number(modelForm.context_window),
      max_tokens: modelForm.max_tokens === '' ? undefined : Number(modelForm.max_tokens),
      reasoning: modelForm.reasoning,
      input: modelForm.image ? ['text', 'image'] : ['text'],
      headers,
      compat,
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
    return payload
  }

  const saveModel = async () => {
    setSaving(true)
    try {
      const payload = modelPayload()
      const saved = selection.type === 'new-model'
        ? await createModel(selection.providerId, payload)
        : await updateModel(selectedModel.id, payload)
      await load()
      setSelection({ type: 'model', providerId: selection.providerId, modelId: saved.id })
      onSuccess?.(t('models.modelSaved'))
    } catch (error) {
      onError?.(error.message)
    } finally {
      setSaving(false)
    }
  }

  const runTestProvider = async () => {
    if (!selectedProvider) return
    try {
      const result = await testProvider(selectedProvider.id)
      if (result.ok) onSuccess?.(t('models.testOk', { latency: result.latency_ms ?? '-' }))
      else onError?.(result.error || t('models.testFailed'))
    } catch (error) {
      onError?.(error.message)
    }
  }

  const runTestModel = async () => {
    if (!selectedModel) return
    try {
      const result = await testModel(selectedModel.id)
      if (result.ok) onSuccess?.(t('models.testOk', { latency: result.latency_ms ?? '-' }))
      else onError?.(result.error || t('models.testFailed'))
    } catch (error) {
      onError?.(error.message)
    }
  }

  const openDiscover = async () => {
    if (!selectedProvider) return
    setDiscover({ open: true, loading: true, models: [], selected: [] })
    try {
      const data = await discoverModels(selectedProvider.id)
      setDiscover({ open: true, loading: false, models: data?.models || [], selected: [] })
    } catch (error) {
      setDiscover((prev) => ({ ...prev, loading: false }))
      onError?.(error.message)
    }
  }

  const toggleDiscover = (modelId) => {
    setDiscover((prev) => ({
      ...prev,
      selected: prev.selected.includes(modelId)
        ? prev.selected.filter((id) => id !== modelId)
        : [...prev.selected, modelId],
    }))
  }

  const addDiscovered = async () => {
    const items = discover.models
      .filter((model) => discover.selected.includes(model.model_id))
      .map((model) => ({ model_id: model.model_id, name: model.name || undefined }))
    if (items.length === 0) return
    try {
      const result = await importModels(selectedProvider.id, items)
      setDiscover({ open: false, loading: false, models: [], selected: [] })
      await load()
      onSuccess?.(t('models.imported', { count: result?.added ?? items.length }))
    } catch (error) {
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

  const performDelete = async () => {
    if (!confirm) return
    try {
      if (confirm.type === 'provider') {
        await deleteProvider(confirm.id)
        setSelection({ type: 'none' })
      } else {
        await deleteModel(confirm.id)
        setSelection({ type: 'provider', providerId: confirm.providerId })
      }
      setConfirm(null)
      await load()
      onSuccess?.(t('models.deleted'))
    } catch (error) {
      onError?.(error.message)
    }
  }

  const renderModelRow = (provider, model) => (
    <button
      key={model.id}
      type="button"
      onClick={() => setSelection({ type: 'model', providerId: provider.id, modelId: model.id })}
      className={`flex h-7 w-full items-center gap-1.5 rounded-sm pl-7 pr-2 text-left text-[12px] transition-colors ${
        selection.type === 'model' && selection.modelId === model.id
          ? 'bg-primary-soft font-medium text-foreground'
          : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground'
      }`}
    >
      <span className="min-w-0 flex-1 truncate">{model.name || model.model_id}</span>
      {model.reasoning ? <span className="rounded-sm bg-primary-soft px-1 text-[9px] text-primary-text">T</span> : null}
      {model.is_default ? <Star className="h-3 w-3 fill-current text-primary-text" /> : null}
    </button>
  )

  return (
    <div className="grid min-h-[520px] grid-cols-1 gap-4 md:grid-cols-[260px_minmax(0,1fr)]">
      <aside className="min-w-0 rounded-md border border-border">
        <div className="flex h-9 items-center justify-between border-b border-border px-2">
          <span className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
            {t('models.providers')}
          </span>
          <button
            type="button"
            onClick={() => setPresetPickerOpen(true)}
            className="grid h-6 w-6 place-items-center rounded-sm text-muted-foreground hover:bg-surface-2 hover:text-foreground"
            title={t('models.addProvider')}
          >
            <Plus className="h-3.5 w-3.5" />
          </button>
        </div>
        <div className="max-h-[560px] overflow-auto p-1.5">
          {loading ? (
            <div className="flex items-center gap-2 px-2 py-3 text-[12px] text-muted-foreground">
              <Loader2 className="h-3.5 w-3.5 animate-spin" /> {t('common.loading')}
            </div>
          ) : providers.length === 0 ? (
            <div className="px-2 py-6 text-center text-[12px] text-muted-foreground">{t('models.empty')}</div>
          ) : providers.map((provider) => (
            <div key={provider.id} className="mb-1">
              <button
                type="button"
                onClick={() => setSelection({ type: 'provider', providerId: provider.id })}
                className={`flex h-8 w-full items-center gap-1.5 rounded-sm px-2 text-left text-[12px] transition-colors ${
                  selection.providerId === provider.id
                    ? 'bg-primary-soft font-medium text-foreground'
                    : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground'
                }`}
              >
                <Server className="h-3.5 w-3.5 shrink-0" />
                <span className="min-w-0 flex-1 truncate">{provider.name}</span>
                {!provider.is_enabled ? <span className="text-[9px] text-muted-foreground">{t('models.disabled')}</span> : null}
                <span className="text-[10px] text-muted-foreground">{provider.models?.length || 0}</span>
              </button>
              {(provider.models || []).map((model) => renderModelRow(provider, model))}
              <button
                type="button"
                onClick={() => setSelection({ type: 'new-model', providerId: provider.id })}
                className="flex h-7 w-full items-center gap-1 rounded-sm pl-7 pr-2 text-left text-[11px] text-muted-foreground hover:bg-surface-2 hover:text-foreground"
              >
                <Plus className="h-3 w-3" /> {t('models.addModel')}
              </button>
            </div>
          ))}
        </div>
      </aside>

      <section className="min-w-0 rounded-md border border-border p-4">
        {selection.type === 'none' ? (
          <div className="flex h-full min-h-[300px] items-center justify-center text-[12px] text-muted-foreground">
            {t('models.selectHint')}
          </div>
        ) : selection.type === 'new-provider' || selection.type === 'provider' ? (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-[13px] font-semibold">
                {selection.type === 'new-provider' ? t('models.addProvider') : providerForm.name || t('models.provider')}
              </h2>
              <div className="flex items-center gap-1.5">
                {selection.type === 'provider' ? (
                  <>
                    <button type="button" onClick={runTestProvider} className="h-7 rounded-md border border-border px-2 text-[11px] hover:bg-surface-2">
                      {t('models.test')}
                    </button>
                    <button type="button" onClick={openDiscover} className="h-7 rounded-md border border-border px-2 text-[11px] hover:bg-surface-2">
                      {t('models.discover')}
                    </button>
                    <button
                      type="button"
                      onClick={() => setConfirm({ type: 'provider', id: selectedProvider.id, title: selectedProvider.name })}
                      className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                      title={t('common.delete')}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </>
                ) : null}
              </div>
            </div>

            <div className="grid gap-3 md:grid-cols-2">
              <Field label={t('models.name')}>
                <input className={inputCls} value={providerForm.name} onChange={(e) => setProviderField('name', e.target.value)} placeholder="OpenAI" />
              </Field>
              <Field label={t('models.api')}>
                <select className={inputCls} value={providerForm.api} onChange={(e) => setProviderField('api', e.target.value)}>
                  {API_OPTIONS.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
                </select>
              </Field>
              <Field label="Base URL" hint={t('models.baseUrlHint')}>
                <input className={inputCls} value={providerForm.base_url} onChange={(e) => setProviderField('base_url', e.target.value)} placeholder="https://api.openai.com/v1" />
              </Field>
              <Field label="API Key" hint={selection.type === 'provider' && selectedProvider?.api_key_set ? t('models.keyKeepHint', { hint: selectedProvider.api_key_hint || '••••' }) : undefined}>
                <div className="flex gap-1">
                  <input className={inputCls} type="password" value={providerForm.api_key} onChange={(e) => { setProviderField('api_key', e.target.value); setApiKeyClear(false) }} autoComplete="off" />
                  {selection.type === 'provider' && selectedProvider?.api_key_set ? (
                    <button type="button" onClick={() => { setApiKeyClear(true); setProviderField('api_key', '') }} className="h-8 shrink-0 rounded-md border border-border px-2 text-[10px] text-muted-foreground hover:bg-surface-2">
                      {t('models.clearKey')}
                    </button>
                  ) : null}
                </div>
                {apiKeyClear ? <span className="mt-1 block text-[10px] text-destructive">{t('models.keyWillClear')}</span> : null}
              </Field>
            </div>

            <div className="grid gap-3 md:grid-cols-2">
              <Field label={t('models.headers')}>
                <textarea className={areaCls} value={providerForm.headers} onChange={(e) => setProviderField('headers', e.target.value)} />
              </Field>
              <Field label={t('models.compat')}>
                <textarea className={areaCls} value={providerForm.compat} onChange={(e) => setProviderField('compat', e.target.value)} />
              </Field>
            </div>

            <label className="flex items-center gap-2 text-[12px] text-muted-foreground">
              <input type="checkbox" checked={providerForm.is_enabled} onChange={(e) => setProviderField('is_enabled', e.target.checked)} />
              {t('models.enabled')}
            </label>

            <div className="flex justify-end">
              <button type="button" onClick={saveProvider} disabled={saving} className="flex h-8 items-center gap-1.5 rounded-md bg-action px-3 text-[12px] text-action-foreground hover:bg-action/90 disabled:opacity-50">
                {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Check className="h-3.5 w-3.5" />}
                {t('common.save')}
              </button>
            </div>
          </div>
        ) : (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-[13px] font-semibold">{modelForm.name || modelForm.model_id || t('models.model')}</h2>
              <div className="flex items-center gap-1.5">
                {selection.type === 'model' ? (
                  <>
                    <button type="button" onClick={runTestModel} className="h-7 rounded-md border border-border px-2 text-[11px] hover:bg-surface-2">{t('models.test')}</button>
                    <button type="button" onClick={() => setDefault(selectedModel)} disabled={selectedModel?.is_default} className="h-7 rounded-md border border-border px-2 text-[11px] hover:bg-surface-2 disabled:opacity-50">
                      {t('models.setDefault')}
                    </button>
                    <button
                      type="button"
                      onClick={() => setConfirm({ type: 'model', id: selectedModel.id, providerId: selectedModel.provider_id, title: selectedModel.name || selectedModel.model_id })}
                      className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                      title={t('common.delete')}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </>
                ) : null}
              </div>
            </div>

            <div className="grid gap-3 md:grid-cols-2">
              <Field label="Model ID">
                <input className={inputCls} value={modelForm.model_id} onChange={(e) => setModelField('model_id', e.target.value)} placeholder="gpt-4.1" />
              </Field>
              <Field label={t('models.name')}>
                <input className={inputCls} value={modelForm.name} onChange={(e) => setModelField('name', e.target.value)} placeholder="GPT-4.1" />
              </Field>
              <Field label={t('models.apiOverride')}>
                <select className={inputCls} value={modelForm.api} onChange={(e) => setModelField('api', e.target.value)}>
                  <option value="">{t('models.inherit')}</option>
                  {API_OPTIONS.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}
                </select>
              </Field>
              <Field label={t('models.baseUrlOverride')}>
                <input className={inputCls} value={modelForm.base_url} onChange={(e) => setModelField('base_url', e.target.value)} placeholder={t('models.inherit')} />
              </Field>
              <Field label={t('models.contextWindow')}>
                <input className={inputCls} type="number" min="1" value={modelForm.context_window} onChange={(e) => setModelField('context_window', e.target.value)} placeholder="32768" />
              </Field>
              <Field label={t('models.maxTokens')}>
                <input className={inputCls} type="number" min="1" value={modelForm.max_tokens} onChange={(e) => setModelField('max_tokens', e.target.value)} placeholder="8192" />
              </Field>
            </div>

            <div className="flex flex-wrap gap-4 text-[12px] text-muted-foreground">
              <label className="flex items-center gap-2"><input type="checkbox" checked={modelForm.reasoning} onChange={(e) => setModelField('reasoning', e.target.checked)} /> {t('models.reasoning')}</label>
              <label className="flex items-center gap-2"><input type="checkbox" checked={modelForm.image} onChange={(e) => setModelField('image', e.target.checked)} /> {t('models.imageInput')}</label>
              <label className="flex items-center gap-2"><input type="checkbox" checked={modelForm.is_enabled} onChange={(e) => setModelField('is_enabled', e.target.checked)} /> {t('models.enabled')}</label>
            </div>

            <div>
              <div className="mb-1 text-[11px] font-medium text-muted-foreground">{t('models.costPerMillion')}</div>
              <div className="grid gap-3 md:grid-cols-4">
                <Field label={t('models.costInput')}><input className={inputCls} type="number" min="0" step="0.0001" value={modelForm.cost_input} onChange={(e) => setModelField('cost_input', e.target.value)} /></Field>
                <Field label={t('models.costOutput')}><input className={inputCls} type="number" min="0" step="0.0001" value={modelForm.cost_output} onChange={(e) => setModelField('cost_output', e.target.value)} /></Field>
                <Field label={t('models.costCacheRead')}><input className={inputCls} type="number" min="0" step="0.0001" value={modelForm.cost_cache_read} onChange={(e) => setModelField('cost_cache_read', e.target.value)} /></Field>
                <Field label={t('models.costCacheWrite')}><input className={inputCls} type="number" min="0" step="0.0001" value={modelForm.cost_cache_write} onChange={(e) => setModelField('cost_cache_write', e.target.value)} /></Field>
              </div>
            </div>

            <div className="grid gap-3 md:grid-cols-2">
              <Field label={t('models.headers')}><textarea className={areaCls} value={modelForm.headers} onChange={(e) => setModelField('headers', e.target.value)} /></Field>
              <Field label={t('models.compat')}><textarea className={areaCls} value={modelForm.compat} onChange={(e) => setModelField('compat', e.target.value)} /></Field>
            </div>

            <div className="flex justify-end">
              <button type="button" onClick={saveModel} disabled={saving} className="flex h-8 items-center gap-1.5 rounded-md bg-action px-3 text-[12px] text-action-foreground hover:bg-action/90 disabled:opacity-50">
                {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Check className="h-3.5 w-3.5" />}
                {t('common.save')}
              </button>
            </div>
          </div>
        )}
      </section>

      {presetPickerOpen ? (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4" onClick={() => setPresetPickerOpen(false)}>
          <div className="flex max-h-[80vh] w-full max-w-2xl flex-col overflow-hidden rounded-lg border border-border bg-background shadow-dialog" onClick={(e) => e.stopPropagation()}>
            <div className="flex items-center justify-between border-b border-border px-4 py-3">
              <div>
                <h3 className="text-[13px] font-semibold">{t('models.addProviderTitle')}</h3>
                <p className="mt-0.5 text-[10px] text-muted-foreground">{t('models.presetHint')}</p>
              </div>
              <button type="button" onClick={() => setPresetPickerOpen(false)} className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-surface-2">
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
            <div className="border-b border-border px-3 py-2">
              <input
                className={inputCls}
                value={presetSearch}
                onChange={(e) => setPresetSearch(e.target.value)}
                placeholder={t('models.searchProviders')}
                autoFocus
              />
            </div>
            <div className="min-h-0 flex-1 overflow-auto p-2">
              <button
                type="button"
                onClick={() => choosePreset(null)}
                className="mb-2 flex w-full items-center gap-2 rounded-md border border-dashed border-border px-3 py-2 text-left hover:bg-surface-2"
              >
                <Plus className="h-4 w-4 text-muted-foreground" />
                <span className="min-w-0 flex-1">
                  <span className="block text-[12px] font-medium">{t('models.customProvider')}</span>
                  <span className="block text-[10px] text-muted-foreground">{t('models.customProviderHint')}</span>
                </span>
              </button>
              <div className="grid gap-2 sm:grid-cols-2">
                {presets
                  .filter((preset) => {
                    const q = presetSearch.trim().toLowerCase()
                    return !q || preset.name.toLowerCase().includes(q) || preset.id.toLowerCase().includes(q)
                  })
                  .map((preset) => (
                    <button
                      key={preset.id}
                      type="button"
                      onClick={() => choosePreset(preset)}
                      className="flex min-w-0 items-center gap-2 rounded-md border border-border px-3 py-2 text-left hover:border-primary hover:bg-surface-2"
                    >
                      <span className="min-w-0 flex-1">
                        <span className="block truncate text-[12px] font-medium">{preset.name}</span>
                        <span className="block truncate text-[10px] text-muted-foreground">{preset.base_url}</span>
                        <span className="block text-[10px] text-muted-foreground">{t('models.presetModelCount', { count: preset.models?.length || 0 })}</span>
                      </span>
                    </button>
                  ))}
              </div>
            </div>
          </div>
        </div>
      ) : null}

      {discover.open ? (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4" onClick={() => setDiscover({ open: false, loading: false, models: [], selected: [] })}>
          <div className="flex max-h-[80vh] w-full max-w-xl flex-col overflow-hidden rounded-lg border border-border bg-background shadow-dialog" onClick={(e) => e.stopPropagation()}>
            <div className="flex items-center justify-between border-b border-border px-4 py-3">
              <h3 className="text-[13px] font-semibold">{t('models.discoverTitle')}</h3>
              <button type="button" onClick={openDiscover} className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-surface-2">
                <RefreshCw className="h-3.5 w-3.5" />
              </button>
            </div>
            <div className="min-h-0 flex-1 overflow-auto p-2">
              {discover.loading ? (
                <div className="flex items-center gap-2 p-4 text-[12px] text-muted-foreground"><Loader2 className="h-4 w-4 animate-spin" /> {t('common.loading')}</div>
              ) : discover.models.length === 0 ? (
                <div className="p-4 text-[12px] text-muted-foreground">{t('models.noModels')}</div>
              ) : discover.models.map((model) => (
                <label key={model.model_id} className={`flex items-center gap-2 rounded-sm px-2 py-1.5 text-[12px] ${model.already_added ? 'opacity-50' : 'hover:bg-surface-2'}`}>
                  <input
                    type="checkbox"
                    disabled={model.already_added}
                    checked={model.already_added || discover.selected.includes(model.model_id)}
                    onChange={() => toggleDiscover(model.model_id)}
                  />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate">{model.name || model.model_id}</span>
                    {model.name && model.name !== model.model_id ? <code className="block truncate text-[10px] text-muted-foreground">{model.model_id}</code> : null}
                  </span>
                  {model.already_added ? <span className="text-[10px] text-muted-foreground">{t('models.alreadyAdded')}</span> : null}
                </label>
              ))}
            </div>
            <div className="flex items-center justify-between border-t border-border px-3 py-2">
              <span className="text-[11px] text-muted-foreground">{t('models.selectedCount', { count: discover.selected.length })}</span>
              <button type="button" onClick={addDiscovered} disabled={discover.selected.length === 0} className="h-7 rounded-md bg-action px-3 text-[11px] text-action-foreground disabled:opacity-50">
                {t('models.addSelected')}
              </button>
            </div>
          </div>
        </div>
      ) : null}

      <ConfirmDialog
        isOpen={Boolean(confirm)}
        onClose={() => setConfirm(null)}
        onConfirm={performDelete}
        title={t('common.delete')}
        message={t('models.deleteMessage', { name: confirm?.title || '' })}
        confirmText={t('common.delete')}
        cancelText={t('common.cancel')}
      />
    </div>
  )
}
