import { useEffect, useMemo, useRef, useState } from 'react'
import { AlertCircle, ChevronDown, Loader2, Plus, Trash2 } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { discoverProvider } from '../../lib/llm'
import {
  CUSTOM_API_OPTIONS,
  buildCustomConnectRequest,
  createManualModelDraft,
  customDiscoveryModels,
  findReusableCustomProvider,
  isBlankManualModelDraft,
  mapConnectErrorToFieldErrors,
  sanitizeEndpointErrorMessage,
  validateCustomEndpoint,
} from '../../lib/models/custom-endpoint'
import { analyzeBaseUrl, defaultProviderNameFromUrl, uniqueProviderName } from '../../lib/models/provider-endpoint'
import { runModelSetup } from '../../lib/models/model-setup'
import { thinkingMapFromForm, thinkingMapToForm } from './helpers'
import { ApiKeyField } from './ModelAuthPanels'
import {
  Field,
  KeyValueEditor,
  ThinkingLevelMapEditor,
  alertErrorCls,
  alertInfoCls,
  alertWarningCls,
  areaCls,
  cardCls,
  chipCls,
  inputCls,
  smallSecondaryBtnCls,
  softBtnCls,
  subtleBtnCls,
} from './ui'

const FIELD_ERROR_KEYS = {
  baseUrlRequired: 'models.setup.custom.baseUrlRequired',
  baseUrlInvalid: 'models.setup.custom.baseUrlInvalid',
  apiRequired: 'models.setup.custom.apiRequired',
  apiInvalid: 'models.setup.custom.apiInvalid',
  nameConflict: 'models.setup.custom.nameConflict',
  headersInvalid: 'models.setup.custom.headersInvalid',
  compatInvalid: 'models.setup.custom.compatInvalid',
  modelRequired: 'models.setup.custom.modelRequired',
  modelIdRequired: 'models.setup.custom.modelIdRequired',
  modelDuplicate: 'models.setup.custom.modelDuplicate',
  modelApiInvalid: 'models.setup.custom.modelApiInvalid',
  modelBaseUrlInvalid: 'models.setup.custom.modelBaseUrlInvalid',
  modelNumberInvalid: 'models.setup.custom.modelNumberInvalid',
  modelInputLimitsInvalid: 'models.setup.custom.modelInputLimitsInvalid',
  modelCostInvalid: 'models.setup.custom.modelCostInvalid',
  modelCostTiersInvalid: 'models.setup.custom.modelCostTiersInvalid',
  modelThinkingMapInvalid: 'models.setup.custom.modelThinkingMapInvalid',
  modelHeadersInvalid: 'models.setup.custom.modelHeadersInvalid',
  modelCompatInvalid: 'models.setup.custom.modelCompatInvalid',
  modelsInvalid: 'models.setup.custom.modelsInvalid',
  modelInvalid: 'models.setup.custom.modelInvalid',
  apiKeyInvalid: 'models.setup.custom.apiKeyInvalid',
  form: 'models.setup.custom.formInvalid',
  invalid: 'models.setup.custom.formInvalid',
}

function isAbortError(error) {
  return Boolean(error && (error.name === 'AbortError' || error.aborted || error.code === 'aborted'))
}

function FieldError({ code, id }) {
  const { t } = useI18n()
  if (!code) return null
  const key = FIELD_ERROR_KEYS[code] || 'models.setup.custom.formInvalid'
  return <p id={id} className="text-[11px] text-destructive" role="alert">{t(key)}</p>
}

function createRow(key) {
  return {
    key,
    id: '',
    name: '',
    api: '',
    baseUrl: '',
    contextWindow: '',
    maxTokens: '',
    reasoning: false,
    image: false,
    inputLimits: '',
    costInput: '',
    costOutput: '',
    costCacheRead: '',
    costCacheWrite: '',
    costTiers: '',
    thinkingMap: thinkingMapToForm({}),
    headersText: '',
    compatText: '',
  }
}

function rowToDraft(row) {
  const draft = {
    ...createManualModelDraft(),
    id: row.id,
    name: row.name,
    api: row.api,
    baseUrl: row.baseUrl,
    contextWindow: row.contextWindow,
    maxTokens: row.maxTokens,
    reasoning: row.reasoning,
    image: row.image,
  }
  if (String(row.inputLimits || '').trim()) draft.inputLimits = row.inputLimits
  const cost = {
    input: row.costInput,
    output: row.costOutput,
    cacheRead: row.costCacheRead,
    cacheWrite: row.costCacheWrite,
  }
  if (Object.values(cost).some((value) => String(value || '').trim() !== '')) draft.cost = cost
  if (String(row.costTiers || '').trim()) draft.costTiers = row.costTiers
  const thinking = thinkingMapFromForm(row.thinkingMap)
  if (Object.keys(thinking).length > 0) draft.thinkingLevelMap = thinking
  if (String(row.headersText || '').trim()) draft.headers = row.headersText
  if (String(row.compatText || '').trim()) draft.compat = row.compatText
  return draft
}

export function ModelCustomEndpoint({
  existingProviders = [],
  query = '',
  onConnected,
  onOpenAdvanced,
  onError,
}) {
  const { t } = useI18n()
  const [name, setName] = useState('')
  const [api, setApi] = useState('openai-completions')
  const [baseUrl, setBaseUrl] = useState('')
  const [apiKey, setApiKey] = useState('')
  const [headerRows, setHeaderRows] = useState([])
  const [compatText, setCompatText] = useState('{}')
  const [advancedOpen, setAdvancedOpen] = useState(false)
  const [manualMode, setManualMode] = useState(false)
  const [manualRows, setManualRows] = useState([])
  const nextRowKeyRef = useRef(1)
  const [fieldErrors, setFieldErrors] = useState({})
  const [errorMessage, setErrorMessage] = useState(null)
  const [errorStage, setErrorStage] = useState(null)
  const [busy, setBusy] = useState(null)
  const busyRef = useRef(false)
  const aliveRef = useRef(true)
  const controllerRef = useRef(null)

  useEffect(() => {
    aliveRef.current = true
    return () => {
      aliveRef.current = false
      controllerRef.current?.abort()
      controllerRef.current = null
      busyRef.current = false
    }
  }, [])

  const urlAnalysis = useMemo(() => analyzeBaseUrl(baseUrl), [baseUrl])
  const defaultName = useMemo(() => (
    urlAnalysis.ok
      ? uniqueProviderName(defaultProviderNameFromUrl(urlAnalysis.info.normalized), existingProviders)
      : ''
  ), [urlAnalysis, existingProviders])
  const reusable = useMemo(() => (
    urlAnalysis.ok ? findReusableCustomProvider(existingProviders, urlAnalysis.info.normalized, api) : undefined
  ), [urlAnalysis, existingProviders, api])

  const clearFieldError = (field) => {
    setFieldErrors((current) => {
      if (!current[field]) return current
      const next = { ...current }
      delete next[field]
      return next
    })
  }

  const addManualRow = () => {
    const key = nextRowKeyRef.current
    nextRowKeyRef.current += 1
    setManualRows((current) => [...current, createRow(key)])
    clearFieldError('models')
  }

  const updateManualRow = (key, patch) => {
    setManualRows((current) => current.map((row) => (row.key === key ? { ...row, ...patch } : row)))
    clearFieldError('models')
  }

  const removeManualRow = (key) => {
    setManualRows((current) => current.filter((row) => row.key !== key))
    clearFieldError('models')
  }

  const currentInput = () => {
    const manualModels = manualRows
      .map(rowToDraft)
      .filter((draft) => !isBlankManualModelDraft(draft))
    return {
      name,
      api,
      baseUrl,
      apiKey,
      headers: headerRows,
      compat: compatText,
      manualModels,
    }
  }

  const handleSubmit = async (forceDiscovery = false) => {
    if (busyRef.current) return
    const input = currentInput()
    const validation = validateCustomEndpoint(input, existingProviders)
    const nextErrors = { ...validation.fieldErrors }
    if (manualMode && !forceDiscovery && validation.manualModels.length === 0) {
      nextErrors.models = nextErrors.models || 'modelRequired'
    }
    setFieldErrors(nextErrors)
    if (nextErrors.headers || nextErrors.compat) setAdvancedOpen(true)
    if (Object.keys(nextErrors).length > 0) {
      setErrorMessage(null)
      setErrorStage(null)
      return
    }
    if (!validation.baseUrl) return

    busyRef.current = true
    controllerRef.current?.abort()
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null
    controllerRef.current = controller
    setErrorMessage(null)
    setErrorStage(null)
    let stage = 'connect'
    try {
      let discovered = []
      if (!(manualMode && !forceDiscovery)) {
        stage = 'discovery'
        setBusy('discovering')
        try {
          const response = await discoverProvider({
            providerName: input.name.trim() || validation.defaultName || defaultProviderNameFromUrl(validation.baseUrl.normalized),
            baseUrl: validation.baseUrl.normalized,
            api: input.api.trim(),
            ...(input.apiKey.trim() ? { apiKey: input.apiKey.trim() } : {}),
            ...(validation.headers && Object.keys(validation.headers).length > 0 ? { headers: validation.headers } : {}),
            ...(controller ? { signal: controller.signal } : {}),
            timeoutMs: 12_000,
          })
          discovered = customDiscoveryModels(response)
        } catch (error) {
          if (!aliveRef.current || controller?.signal.aborted || isAbortError(error)) return
          setErrorMessage(sanitizeEndpointErrorMessage(error?.message || String(error || ''), input.apiKey))
          setErrorStage('discovery')
          return
        }
        if (!aliveRef.current || controller?.signal.aborted) return
        if (discovered.length === 0) {
          setManualMode(true)
          setFieldErrors({})
          setErrorMessage(null)
          setErrorStage(null)
          return
        }
      }

      stage = 'connect'
      setBusy('connecting')
      const built = buildCustomConnectRequest({
        input,
        existingProviders,
        discoveredModels: manualMode && !forceDiscovery ? [] : discovered,
      })
      if (!built.ok) {
        setFieldErrors((current) => ({ ...current, ...built.validation.fieldErrors }))
        if (built.requiresManualModels) setManualMode(true)
        if (built.validation.fieldErrors.headers || built.validation.fieldErrors.compat) setAdvancedOpen(true)
        return
      }
      const summary = await runModelSetup({
        payload: built.request,
        secrets: input.apiKey.trim() ? [input.apiKey.trim()] : [],
        ...(controller ? { signal: controller.signal } : {}),
        timeoutMs: 20_000,
      })
      if (!aliveRef.current || controller?.signal.aborted) return
      busyRef.current = false
      if (controllerRef.current === controller) controllerRef.current = null
      if (aliveRef.current) setBusy(null)
      onConnected?.(summary)
    } catch (error) {
      if (!aliveRef.current || controller?.signal.aborted || isAbortError(error)) return
      const secrets = input.apiKey.trim() ? [input.apiKey.trim()] : []
      const mapped = mapConnectErrorToFieldErrors(error, secrets)
      const mappedErrors = mapped.fieldErrors || {}
      if (Object.keys(mappedErrors).length > 0) {
        setFieldErrors((current) => ({ ...current, ...mappedErrors }))
      }
      if (mappedErrors.headers || mappedErrors.compat) setAdvancedOpen(true)
      const message = mapped.message || sanitizeEndpointErrorMessage(error?.message || String(error || ''), secrets)
      setErrorMessage(message)
      setErrorStage(stage)
      if (onError && message) onError(message)
    } finally {
      if (controllerRef.current === controller) controllerRef.current = null
      if (!controller?.signal.aborted) {
        busyRef.current = false
        if (aliveRef.current) setBusy(null)
      }
    }
  }

  const renderManualModels = () => (
    <section className="space-y-2.5" aria-labelledby="models-custom-manual-title">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <h4 id="models-custom-manual-title" className="text-[12px] font-semibold text-foreground">
            {t('models.setup.custom.manualModels')}
          </h4>
          <p className="mt-0.5 text-[11px] text-muted-foreground">
            {t('models.setup.custom.manualModelsHint')}
          </p>
        </div>
        <button type="button" onClick={addManualRow} className={smallSecondaryBtnCls}>
          <Plus className="h-3 w-3" /> {t('models.setup.custom.addModel')}
        </button>
      </div>
      <FieldError code={fieldErrors.models} id="models-custom-models-error" />
      {manualRows.length === 0 ? (
        <p className="rounded-lg border border-dashed border-border px-3 py-2 text-[11px] text-muted-foreground">
          {manualMode ? t('models.setup.custom.manualContinueHint') : t('models.setup.custom.manualModelsEmpty')}
        </p>
      ) : null}
      {manualRows.map((row) => (
        <article key={row.key} className={`${cardCls} space-y-3`}>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className={chipCls}>{row.id || t('models.setup.custom.newModelRow')}</span>
            <button
              type="button"
              onClick={() => removeManualRow(row.key)}
              className="inline-flex min-h-8 max-sm:min-h-11 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-muted-foreground hover:border-destructive/40 hover:text-destructive focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              aria-label={t('models.setup.custom.removeModel')}
            >
              <Trash2 className="h-3 w-3" /> {t('models.setup.custom.removeModel')}
            </button>
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <Field label={t('models.setup.custom.modelIdLabel')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11 font-mono`}
                value={row.id}
                onChange={(event) => updateManualRow(row.key, { id: event.target.value })}
                autoComplete="off"
                spellCheck={false}
              />
            </Field>
            <Field label={t('models.setup.custom.modelNameLabel')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11`}
                value={row.name}
                onChange={(event) => updateManualRow(row.key, { name: event.target.value })}
                autoComplete="off"
              />
            </Field>
            <Field label={t('models.setup.custom.modelApiOverride')}>
              <select
                className={`${inputCls} h-9 max-sm:min-h-11`}
                value={row.api}
                onChange={(event) => updateManualRow(row.key, { api: event.target.value })}
              >
                <option value="">{t('models.inherit')}</option>
                {CUSTOM_API_OPTIONS.map((option) => (
                  <option key={option} value={option}>{option}</option>
                ))}
              </select>
            </Field>
            <Field label={t('models.setup.custom.modelBaseUrlOverride')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11 font-mono`}
                value={row.baseUrl}
                onChange={(event) => updateManualRow(row.key, { baseUrl: event.target.value })}
                placeholder={t('models.inherit')}
                autoComplete="off"
                spellCheck={false}
              />
            </Field>
            <Field label={t('models.contextWindow')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11`}
                type="number"
                min="1"
                value={row.contextWindow}
                onChange={(event) => updateManualRow(row.key, { contextWindow: event.target.value })}
              />
            </Field>
            <Field label={t('models.maxTokens')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11`}
                type="number"
                min="1"
                value={row.maxTokens}
                onChange={(event) => updateManualRow(row.key, { maxTokens: event.target.value })}
              />
            </Field>
          </div>
          <div className="flex flex-wrap items-center gap-4 text-[12px] text-muted-foreground">
            <label className="flex items-center gap-2">
              <input
                type="checkbox"
                checked={row.reasoning}
                onChange={(event) => updateManualRow(row.key, { reasoning: event.target.checked })}
              />
              {t('models.reasoning')}
            </label>
            <label className="flex items-center gap-2">
              <input
                type="checkbox"
                checked={row.image}
                onChange={(event) => updateManualRow(row.key, { image: event.target.checked })}
              />
              {t('models.imageInput')}
            </label>
          </div>

          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
            <Field label={t('models.costInput')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11`}
                type="number"
                min="0"
                step="0.0001"
                value={row.costInput}
                onChange={(event) => updateManualRow(row.key, { costInput: event.target.value })}
              />
            </Field>
            <Field label={t('models.costOutput')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11`}
                type="number"
                min="0"
                step="0.0001"
                value={row.costOutput}
                onChange={(event) => updateManualRow(row.key, { costOutput: event.target.value })}
              />
            </Field>
            <Field label={t('models.costCacheRead')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11`}
                type="number"
                min="0"
                step="0.0001"
                value={row.costCacheRead}
                onChange={(event) => updateManualRow(row.key, { costCacheRead: event.target.value })}
              />
            </Field>
            <Field label={t('models.costCacheWrite')}>
              <input
                className={`${inputCls} h-9 max-sm:min-h-11`}
                type="number"
                min="0"
                step="0.0001"
                value={row.costCacheWrite}
                onChange={(event) => updateManualRow(row.key, { costCacheWrite: event.target.value })}
              />
            </Field>
          </div>

          <div className="grid gap-3 md:grid-cols-2">
            <Field label={t('models.costTiers')}>
              <textarea
                className={`${areaCls} font-mono`}
                value={row.costTiers}
                onChange={(event) => updateManualRow(row.key, { costTiers: event.target.value })}
                placeholder='[{"inputTokensAbove": 200000, "input": 4, "output": 18}]'
              />
            </Field>
            <Field label={t('models.setup.custom.modelInputLimitsLabel')} hint={t('models.setup.custom.modelInputLimitsHint')}>
              <textarea
                className={`${areaCls} font-mono`}
                value={row.inputLimits}
                onChange={(event) => updateManualRow(row.key, { inputLimits: event.target.value })}
                placeholder='{"images":{"resize":{"maxBytes":10485760}}}'
              />
            </Field>
          </div>

          <div>
            <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">{t('models.setup.custom.modelThinkingMap')}</div>
            <ThinkingLevelMapEditor
              value={row.thinkingMap}
              onChange={(value) => updateManualRow(row.key, { thinkingMap: value })}
            />
          </div>
        </article>
      ))}
    </section>
  )

  const anyBusy = busy !== null
  const statusMessage = busy === 'discovering'
    ? t('models.setup.custom.discovering')
    : busy === 'connecting'
      ? t('models.setup.custom.connecting')
      : null

  return (
    <section className="space-y-4" aria-label={t('models.setup.customPlaceholderTitle')} aria-busy={anyBusy || undefined}>
      <div>
        <h3 className="text-[13px] font-semibold text-foreground">{t('models.setup.customPlaceholderTitle')}</h3>
        <p className="mt-0.5 text-[11px] text-muted-foreground">{t('models.setup.custom.subtitle')}</p>
      </div>
      <form className="space-y-4" onSubmit={(event) => { event.preventDefault(); void handleSubmit(false) }} noValidate>
        <div className={`${cardCls} space-y-3`}>
          <Field label={t('models.setup.custom.nameLabel')} hint={t('models.setup.custom.nameHint')}>
            <input
              id="models-custom-name"
              className={`${inputCls} h-9 max-sm:min-h-11`}
              value={name}
              onChange={(event) => { setName(event.target.value); clearFieldError('name') }}
              placeholder={defaultName
                ? t('models.setup.custom.namePlaceholder', { host: defaultName })
                : t('models.setup.custom.namePlaceholderEmpty')}
              aria-invalid={fieldErrors.name ? true : undefined}
              aria-describedby={fieldErrors.name ? 'models-custom-name-error' : undefined}
              autoComplete="off"
            />
          </Field>
          <FieldError code={fieldErrors.name} id="models-custom-name-error" />

          <Field label={t('models.setup.custom.apiLabel')}>
            <select
              id="models-custom-api"
              className={`${inputCls} h-9 max-sm:min-h-11`}
              value={api}
              onChange={(event) => { setApi(event.target.value); clearFieldError('api'); clearFieldError('name') }}
              aria-invalid={fieldErrors.api ? true : undefined}
              aria-describedby={fieldErrors.api ? 'models-custom-api-error' : undefined}
            >
              {CUSTOM_API_OPTIONS.map((option) => (
                <option key={option} value={option}>{option}</option>
              ))}
            </select>
          </Field>
          <FieldError code={fieldErrors.api} id="models-custom-api-error" />

          <Field label={t('models.setup.custom.baseUrlLabel')}>
            <input
              id="models-custom-base-url"
              className={`${inputCls} h-9 max-sm:min-h-11 font-mono`}
              type="url"
              inputMode="url"
              value={baseUrl}
              onChange={(event) => { setBaseUrl(event.target.value); clearFieldError('baseUrl'); clearFieldError('name') }}
              placeholder={t('models.setup.custom.baseUrlPlaceholder')}
              aria-invalid={fieldErrors.baseUrl ? true : undefined}
              aria-describedby={fieldErrors.baseUrl ? 'models-custom-base-url-error' : undefined}
              autoComplete="off"
              spellCheck={false}
            />
          </Field>
          <FieldError code={fieldErrors.baseUrl} id="models-custom-base-url-error" />
          {reusable ? (
            <p className={`${alertInfoCls}`} role="status">
              {t('models.setup.custom.reuseHint', { provider: reusable.name?.trim() || reusable.id })}
            </p>
          ) : null}

          <ApiKeyField
            value={apiKey}
            onChange={(value) => { setApiKey(value); clearFieldError('apiKey') }}
            placeholder={t('models.setup.custom.apiKeyPlaceholder')}
            hint={t('models.setup.custom.apiKeyHint')}
          />
          <FieldError code={fieldErrors.apiKey} />
        </div>

        {manualMode ? (
          <div className={`${alertWarningCls} space-y-2`} role="status" aria-live="polite">
            <p className="font-medium">{t('models.setup.custom.noModelsTitle')}</p>
            <p>{t('models.setup.custom.noModelsBody')}</p>
            <button
              type="button"
              disabled={anyBusy}
              onClick={() => { setManualMode(false); setErrorMessage(null); setErrorStage(null); void handleSubmit(true) }}
              className={subtleBtnCls}
            >
              {t('models.setup.custom.retryDiscovery')}
            </button>
          </div>
        ) : null}

        {manualMode ? renderManualModels() : null}

        {errorMessage ? (
          <div className={`${alertErrorCls} space-y-2`} role="alert" aria-live="assertive">
            <p className="flex items-start gap-1.5">
              <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <span className="min-w-0 break-words">
                {errorStage === 'discovery'
                  ? t('models.setup.custom.discoveryFailed', { error: errorMessage })
                  : t('models.setup.custom.connectFailed', { error: errorMessage })}
              </span>
            </p>
            <div className="flex flex-wrap items-center gap-2">
              <button type="button" disabled={anyBusy} onClick={() => void handleSubmit(false)} className={softBtnCls}>
                {t('models.setup.retrySetup')}
              </button>
              {errorStage === 'discovery' ? (
                <button
                  type="button"
                  disabled={anyBusy}
                  onClick={() => { setErrorMessage(null); setErrorStage(null); setManualMode(true) }}
                  className={subtleBtnCls}
                >
                  {t('models.setup.custom.useManualModels')}
                </button>
              ) : null}
            </div>
          </div>
        ) : null}

        {statusMessage ? (
          <p className="flex items-center gap-2 text-[12px] text-muted-foreground" role="status" aria-live="polite">
            <Loader2 className="h-3.5 w-3.5 animate-spin" /> {statusMessage}
          </p>
        ) : null}

        <div className="rounded-lg border border-border bg-card">
          <button
            type="button"
            className="flex w-full items-center justify-between gap-3 px-3 py-2.5 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            aria-expanded={advancedOpen}
            aria-controls="models-custom-advanced"
            onClick={() => setAdvancedOpen((open) => !open)}
          >
            <span className="min-w-0">
              <span className="block text-[12px] font-medium text-foreground">{t('models.setup.custom.advancedToggle')}</span>
              <span className="mt-0.5 block text-[11px] text-muted-foreground">{t('models.setup.custom.advancedHint')}</span>
            </span>
            <ChevronDown className={`h-4 w-4 shrink-0 text-muted-foreground transition-transform ${advancedOpen ? 'rotate-180' : ''}`} />
          </button>
          {advancedOpen ? (
            <div id="models-custom-advanced" className="space-y-4 border-t border-border px-3 py-3">
              <div>
                <div className="mb-1 text-[11px] font-medium text-muted-foreground">{t('models.headers')}</div>
                <KeyValueEditor
                  rows={headerRows}
                  onChange={(rows) => { setHeaderRows(rows); clearFieldError('headers') }}
                />
                <FieldError code={fieldErrors.headers} />
              </div>
              <Field label={t('models.compat')} hint={t('models.compatHint')}>
                <textarea
                  className={`${areaCls} font-mono`}
                  value={compatText}
                  onChange={(event) => { setCompatText(event.target.value); clearFieldError('compat') }}
                  aria-invalid={fieldErrors.compat ? true : undefined}
                />
              </Field>
              <FieldError code={fieldErrors.compat} />
              {!manualMode ? renderManualModels() : null}
              {onOpenAdvanced ? (
                <div className="flex justify-end">
                  <button type="button" onClick={onOpenAdvanced} className={subtleBtnCls}>
                    {t('models.setup.openAdvanced')}
                  </button>
                </div>
              ) : null}
            </div>
          ) : null}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button type="submit" disabled={anyBusy} aria-busy={anyBusy || undefined} className={softBtnCls}>
            {anyBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
            {busy === 'discovering'
              ? t('models.setup.custom.discovering')
              : busy === 'connecting'
                ? t('models.setup.custom.connecting')
                : manualMode
                  ? t('models.setup.custom.connectWithManual')
                  : t('models.setup.custom.connect')}
          </button>
        </div>
      </form>
    </section>
  )
}
