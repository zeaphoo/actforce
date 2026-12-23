/**
 * "Connect and use" orchestration for one provider (ActForce §D4/D7).
 *
 * The server's `POST /api/llm/providers/connect` performs the transactional
 * baseline import, credential merge, default-model fallback and best-effort
 * upstream discovery in one call. This module builds/forwards the payload,
 * enforces client-side timeout/abort bounds, normalizes the response summary,
 * dispatches refresh events after writes, and retries discovery without
 * re-sending or rewriting credentials.
 */

import {
  connectProvider as defaultConnectProvider,
  discoverModels as defaultDiscoverModels,
  importModels as defaultImportModels,
  notifyModelCatalogChanged as defaultNotifyModelCatalogChanged,
} from '../llm.js'
import { dispatchModelsRefreshed as defaultDispatchModelsRefreshed } from './model-refresh.js'
import {
  collectSecretValues,
  isRecord,
  normalizeConnectModel,
  parseConnectProviderResponse,
  sanitizeSecretMessage,
} from './provider-endpoint.js'

export const DEFAULT_SETUP_TIMEOUT_MS = 20_000
export const DEFAULT_SETUP_DISCOVERY_TIMEOUT_MS = 15_000

export class ModelSetupError extends Error {
  constructor(message, options = {}) {
    super(sanitizeSecretMessage(message, options.secrets || []))
    this.name = 'ModelSetupError'
    this.stage = options.stage || 'connect'
    this.timeout = options.timeout === true
    this.aborted = options.aborted === true
    if (options.status !== undefined) this.status = options.status
    if (options.code !== undefined) this.code = options.code
    if (options.field !== undefined) this.field = options.field
    if (options.data !== undefined) this.data = options.data
  }
}

function timeoutError(stage, secrets) {
  return new ModelSetupError('Request timed out', { stage, timeout: true, code: 'timeout', secrets })
}

function abortedError(stage, secrets) {
  return new ModelSetupError('Request aborted', { stage, aborted: true, code: 'aborted', secrets })
}

function sanitizeThrown(error, stage, secrets) {
  if (error instanceof ModelSetupError) {
    return new ModelSetupError(error.message, {
      stage: error.stage || stage,
      timeout: error.timeout,
      aborted: error.aborted,
      status: error.status,
      code: error.code,
      field: error.field,
      data: error.data,
      secrets,
    })
  }
  const rawMessage = error && error.message ? error.message : String(error || 'Request failed')
  return new ModelSetupError(rawMessage, {
    stage,
    timeout: Boolean(error && (error.timeout || error.name === 'TimeoutError' || error.code === 'timeout')),
    aborted: Boolean(error && (error.aborted || error.name === 'AbortError' || error.code === 'aborted')),
    status: error && error.status,
    code: error && error.code,
    field: error && error.field,
    data: error && (error.data !== undefined ? error.data : undefined),
    secrets,
  })
}

async function executeWithTimeout(task, { timeoutMs, signal, stage, secrets }) {
  if (signal && signal.aborted) throw abortedError(stage, secrets)
  const controller = typeof AbortController !== 'undefined' ? new AbortController() : null
  let timedOut = false
  let aborted = false
  let timer = null
  let onAbort = null
  let rejectTimeout
  let rejectAbort
  const timeoutPromise = new Promise((_, reject) => { rejectTimeout = reject })
  const abortPromise = new Promise((_, reject) => { rejectAbort = reject })

  if (signal) {
    onAbort = () => {
      aborted = true
      try { controller?.abort() } catch {}
      rejectAbort(abortedError(stage, secrets))
    }
    if (typeof signal.addEventListener === 'function') {
      signal.addEventListener('abort', onAbort, { once: true })
    }
  }
  if (timeoutMs > 0 && Number.isFinite(timeoutMs)) {
    timer = setTimeout(() => {
      timedOut = true
      try { controller?.abort() } catch {}
      rejectTimeout(timeoutError(stage, secrets))
    }, timeoutMs)
  }

  const work = Promise.resolve().then(() => task(controller ? controller.signal : undefined))
  try {
    return await Promise.race([work, timeoutPromise, abortPromise])
  } catch (error) {
    if (timedOut) throw timeoutError(stage, secrets)
    if (aborted || (signal && signal.aborted)) throw abortedError(stage, secrets)
    if (error instanceof ModelSetupError) throw error
    if (error && error.name === 'TimeoutError') throw timeoutError(stage, secrets)
    if (error && error.name === 'AbortError') throw abortedError(stage, secrets)
    throw sanitizeThrown(error, stage, secrets)
  } finally {
    if (timer) clearTimeout(timer)
    if (signal && onAbort && typeof signal.removeEventListener === 'function') {
      signal.removeEventListener('abort', onAbort)
    }
  }
}

function buildPayloadFromOptions(options) {
  const source = options.payload || options.request
  if (isRecord(source)) return { ...source }
  if (isRecord(options.preset)) {
    return buildPresetConnectPayload(options.preset, options.auth, options)
  }
  const payload = {}
  const keys = [
    'intent', 'providerId', 'providerName', 'name', 'api', 'baseUrl',
    'auth', 'models', 'baseline', 'headers', 'compat', 'discover',
  ]
  for (const key of keys) {
    if (options[key] !== undefined) payload[key] = options[key]
  }
  return payload
}

/** Build a connect payload for a recommended/catalog preset. */
export function buildPresetConnectPayload(preset = {}, auth, options = {}) {
  const providerId = preset.id || preset.providerId || options.providerId
  const name = preset.name || options.name || providerId
  const baseUrl = preset.base_url ?? preset.baseUrl ?? options.baseUrl
  const payload = {
    intent: options.intent || 'recommended',
    ...(providerId ? { providerId } : {}),
    ...(preset.name ? { providerName: preset.name } : {}),
    name,
    api: preset.api || options.api,
    baseUrl,
    ...(auth ? { auth } : {}),
    ...(options.models ? { models: options.models } : {}),
    baseline: options.baseline || 'catalog',
    ...(options.headers ? { headers: options.headers } : {}),
    ...(options.compat ? { compat: options.compat } : {}),
    ...(options.discover !== undefined ? { discover: options.discover } : {}),
  }
  return payload
}

function numberOr(value, fallback) {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback
}

function booleanOr(value, fallback) {
  return typeof value === 'boolean' ? value : fallback
}

function normalizeDefaultModel(value, providerId) {
  if (!isRecord(value)) return null
  const provider = typeof value.provider === 'string' ? value.provider.trim() : ''
  const modelId = typeof value.modelId === 'string'
    ? value.modelId.trim()
    : (typeof value.model_id === 'string' ? value.model_id.trim() : '')
  if (!provider || !modelId) return null
  return {
    provider,
    modelId,
    autoSet: value.autoSet === true,
  }
}

function inferCountsFromProvider(provider) {
  const models = Array.isArray(provider?.models) ? provider.models : []
  return {
    totalCount: models.length,
    enabledCount: models.filter((model) => model && model.is_enabled !== false && model.isEnabled !== false).length,
  }
}

/** Normalize the `/api/llm/providers/connect` response into UI summary fields. */
export function normalizeModelSetupSummary(response, fallback = {}) {
  const parsed = parseConnectProviderResponse(response) || {}
  const provider = parsed.provider || response?.provider || fallback.provider || null
  const rawSummary = (parsed.summary || response?.summary || {}) || {}
  const providerId = parsed.providerId
    || rawSummary.providerId
    || provider?.id
    || fallback.providerId
    || ''
  const providerName = rawSummary.providerName
    || provider?.name
    || fallback.providerName
    || providerId
  const fallbackCounts = inferCountsFromProvider(provider)
  const enabledCount = numberOr(rawSummary.enabledCount, fallbackCounts.enabledCount)
  const totalCount = numberOr(rawSummary.totalCount, fallbackCounts.totalCount)
  const rawWarning = rawSummary.discoveryWarning
  const discoveryWarning = typeof rawWarning === 'string' && rawWarning.trim()
    ? rawWarning
    : (rawWarning && typeof rawWarning === 'object' ? rawWarning : null)
  const defaultModel = normalizeDefaultModel(rawSummary.defaultModel, providerId)
  const authMethod = typeof rawSummary.authMethod === 'string' && rawSummary.authMethod
    ? rawSummary.authMethod
    : (provider?.auth_type === 'oauth' || provider?.authType === 'oauth'
      ? 'oauth'
      : (provider?.auth_type === 'api_key' || provider?.authType === 'api_key' || provider?.api_key_set
        ? 'apiKey'
        : 'none'))
  const summary = {
    providerId,
    providerName,
    status: parsed.status || response?.status || 'created',
    authMethod,
    baselineImported: numberOr(rawSummary.baselineImported, 0),
    discoveredCount: numberOr(rawSummary.discoveredCount, 0),
    appendedFromDiscovery: numberOr(rawSummary.appendedFromDiscovery, 0),
    enabledCount,
    totalCount,
    defaultModel,
    enabledScopeAdjusted: booleanOr(rawSummary.enabledScopeAdjusted, false),
    discoveryWarning: discoveryWarning || null,
    reauthRequired: rawSummary.reauthRequired === true,
    canRetryDiscovery: Boolean(discoveryWarning),
    hasAvailableModels: enabledCount > 0,
  }
  return summary
}

function dispatchSetupEvents(options) {
  const notify = options.notifyModelCatalogChanged
    || options.notifyCatalogChanged
    || defaultNotifyModelCatalogChanged
  const dispatch = options.dispatchModelsRefreshed
    || options.dispatchRefreshed
    || defaultDispatchModelsRefreshed
  try { notify?.() } catch {}
  try { dispatch?.() } catch {}
}

function resolveApi(options) {
  const api = options.api || {}
  return {
    connectProvider: options.connectProvider || api.connectProvider || defaultConnectProvider,
    discoverModels: options.discoverModels || api.discoverModels || defaultDiscoverModels,
    importModels: options.importModels || api.importModels || defaultImportModels,
  }
}

function fetchOption(options) {
  return options.fetchImpl || options.fetch || null
}

function apiRequestOptions(options, signal, secrets) {
  const fetchImpl = fetchOption(options)
  return {
    ...(fetchImpl ? { fetchImpl } : {}),
    ...(signal ? { signal } : {}),
    timeoutMs: 0,
    secrets,
  }
}

/**
 * Run the connect-and-use flow for one provider.
 * Returns the normalized summary. On connect failure throws ModelSetupError
 * with stage/timeout/aborted/status/field metadata and sanitized message.
 */
export async function runModelSetup(options = {}) {
  const payload = buildPayloadFromOptions(options)
  const secrets = collectSecretValues(payload, options.secrets)
  const api = resolveApi(options)
  const timeoutMs = options.timeoutMs ?? DEFAULT_SETUP_TIMEOUT_MS
  const signal = options.signal

  const response = await executeWithTimeout(
    (internalSignal) => api.connectProvider(
      payload,
      apiRequestOptions(options, internalSignal, secrets),
    ),
    { timeoutMs, signal, stage: 'connect', secrets },
  )
  const summary = normalizeModelSetupSummary(response, {
    providerId: payload.providerId,
    providerName: payload.providerName || payload.name,
  })
  dispatchSetupEvents(options)
  return summary
}

/**
 * After a successful OAuth login flow, run the regular connect orchestration
 * with `auth: { method: "oauth" }` (credentials are already stored server-side).
 */
export function runOAuthModelSetup(options = {}) {
  const base = buildPayloadFromOptions(options)
  const payload = {
    intent: 'recommended',
    baseline: 'catalog',
    ...base,
    auth: { method: 'oauth' },
  }
  return runModelSetup({ ...options, payload })
}

export const completeOAuthModelSetup = runOAuthModelSetup
export const completeOAuthConnect = runOAuthModelSetup
export const connectAfterOAuth = runOAuthModelSetup

function toImportModel(raw) {
  const model = normalizeConnectModel(raw)
  if (!model) return null
  const out = { model_id: model.modelId }
  if (model.name) out.name = model.name
  if (model.api) out.api = model.api
  if (model.baseUrl) out.base_url = model.baseUrl
  if (typeof model.reasoning === 'boolean') out.reasoning = model.reasoning
  if (Array.isArray(model.input) && model.input.length) out.input = model.input
  if (isRecord(model.inputLimits)) out.input_limits = model.inputLimits
  if (typeof model.contextWindow === 'number') out.context_window = model.contextWindow
  if (typeof model.maxTokens === 'number') out.max_tokens = model.maxTokens
  if (isRecord(model.cost)) {
    const input = model.cost.input
    const output = model.cost.output
    if (typeof input === 'number' && typeof output === 'number') {
      const cacheRead = typeof model.cost.cacheRead === 'number'
        ? model.cost.cacheRead
        : (typeof model.cost.cache_read === 'number' ? model.cost.cache_read : 0)
      const cacheWrite = typeof model.cost.cacheWrite === 'number'
        ? model.cost.cacheWrite
        : (typeof model.cost.cache_write === 'number' ? model.cost.cache_write : 0)
      out.cost = { input, output, cacheRead, cacheWrite }
    }
  }
  if (model.costTiers !== undefined) out.cost_tiers = model.costTiers
  if (isRecord(model.headers)) out.headers = model.headers
  if (isRecord(model.compat)) out.compat = model.compat
  if (isRecord(model.thinkingLevelMap)) out.thinking_level_map = model.thinkingLevelMap
  return out
}

/**
 * Retry only the upstream discovery/merge step. Never calls connect and never
 * rewrites provider credentials; appends missing models via the import route.
 * Discovery failure is returned as a retryable summary warning, not thrown.
 */
export async function retryModelSetupDiscovery(options = {}) {
  const previous = options.summary || options.previousSummary || null
  const providerId = String(options.providerId || previous?.providerId || '').trim()
  if (!providerId) throw new ModelSetupError('providerId is required', { stage: 'discovery' })
  const secrets = collectSecretValues(
    { auth: options.auth, apiKey: options.apiKey, api_key: options.apiKey },
    options.secrets,
  )
  const api = resolveApi(options)
  const timeoutMs = options.timeoutMs ?? DEFAULT_SETUP_DISCOVERY_TIMEOUT_MS
  const signal = options.signal

  const failedSummary = (message) => ({
    ...(previous || {
      providerId,
      providerName: options.providerName || providerId,
      status: 'merged',
      authMethod: 'none',
      baselineImported: 0,
      discoveredCount: 0,
      appendedFromDiscovery: 0,
      enabledCount: 0,
      totalCount: 0,
      defaultModel: null,
      enabledScopeAdjusted: false,
      reauthRequired: false,
      hasAvailableModels: false,
    }),
    discoveredCount: previous?.discoveredCount ?? 0,
    discoveryWarning: sanitizeSecretMessage(message, secrets),
    canRetryDiscovery: true,
  })

  try {
    const discoveredResponse = await executeWithTimeout(
      (internalSignal) => api.discoverModels(
        providerId,
        apiRequestOptions(options, internalSignal, secrets),
      ),
      { timeoutMs, signal, stage: 'discovery', secrets },
    )
    const rawModels = Array.isArray(discoveredResponse)
      ? discoveredResponse
      : (Array.isArray(discoveredResponse?.models) ? discoveredResponse.models : [])
    const missing = []
    const discoveredIds = new Set()
    for (const raw of rawModels) {
      if (!raw || typeof raw !== 'object') continue
      const importModel = toImportModel(raw)
      if (!importModel || discoveredIds.has(importModel.model_id)) continue
      discoveredIds.add(importModel.model_id)
      if (raw.already_added === true || raw.alreadyAdded === true) continue
      missing.push(importModel)
    }

    let added = 0
    if (missing.length > 0) {
      const importResponse = await executeWithTimeout(
        (internalSignal) => api.importModels(
          providerId,
          missing,
          apiRequestOptions(options, internalSignal, secrets),
        ),
        { timeoutMs, signal, stage: 'discovery-import', secrets },
      )
      added = numberOr(importResponse?.added, missing.length)
    }

    const previousSummary = previous || {
      providerId,
      providerName: options.providerName || providerId,
      status: 'merged',
      authMethod: 'none',
      baselineImported: 0,
      enabledCount: 0,
      totalCount: 0,
      defaultModel: null,
      enabledScopeAdjusted: false,
      reauthRequired: false,
    }
    const totalCount = numberOr(previousSummary.totalCount, 0) + added
    const enabledCount = Math.min(
      totalCount,
      numberOr(previousSummary.enabledCount, 0) + added,
    )
    const summary = {
      ...previousSummary,
      discoveredCount: discoveredIds.size,
      appendedFromDiscovery: numberOr(previousSummary.appendedFromDiscovery, 0) + added,
      totalCount,
      enabledCount,
      discoveryWarning: null,
      canRetryDiscovery: false,
      hasAvailableModels: enabledCount > 0,
      defaultModel: previousSummary.defaultModel ?? null,
    }
    if (added > 0) dispatchSetupEvents(options)
    return summary
  } catch (error) {
    const sanitized = sanitizeThrown(error, 'discovery', secrets)
    return failedSummary(sanitized.message)
  }
}

// ── Summary actions / state machine ──────────────────────────────────────────

export function modelSetupSummaryActions(summary) {
  const hasWarning = summary.discoveryWarning !== null && summary.discoveryWarning !== undefined
  const defaultModel = summary.defaultModel || null
  return {
    startUsing: {
      available: true,
      labelKey: 'models.setup.startUsing',
      closeSettings: true,
      refreshModels: true,
    },
    viewModels: {
      available: true,
      labelKey: 'models.setup.viewModels',
      providerId: summary.providerId,
      destination: { type: 'provider-detail', providerId: summary.providerId },
    },
    retryDiscovery: {
      available: Boolean(summary.canRetryDiscovery || hasWarning),
      labelKey: 'models.setup.retryDiscovery',
    },
    addModelsManually: {
      available: hasWarning || summary.totalCount === 0 || summary.enabledCount === 0,
      labelKey: 'models.setup.addModelsManually',
      providerId: summary.providerId,
    },
    changeDefault: {
      available: defaultModel !== null,
      labelKey: 'models.setup.changeDefault',
      providerId: summary.providerId,
    },
  }
}

export function createModelSetupState() {
  return {
    status: 'idle',
    providerId: null,
    providerName: null,
    summary: null,
    error: null,
    actionEffect: null,
    canRetryDiscovery: false,
  }
}

export function reduceModelSetupState(state, event) {
  if (!event || typeof event !== 'object') return state
  switch (event.type) {
    case 'reset':
      return createModelSetupState()
    case 'begin':
      return {
        ...createModelSetupState(),
        status: 'connecting',
        providerId: event.providerId,
        providerName: event.providerName,
      }
    case 'retry-discovery':
      if (!state.providerId) return state
      return {
        ...state,
        status: 'connecting',
        summary: null,
        error: null,
        actionEffect: null,
        canRetryDiscovery: false,
      }
    case 'done':
      return {
        status: 'done',
        providerId: event.summary.providerId,
        providerName: event.summary.providerName,
        summary: event.summary,
        error: null,
        actionEffect: null,
        canRetryDiscovery: Boolean(event.summary.canRetryDiscovery),
      }
    case 'fail':
    case 'failed':
      return {
        ...state,
        status: 'error',
        error: event.message,
        actionEffect: null,
        canRetryDiscovery: false,
      }
    case 'action': {
      if (state.status !== 'done' || !state.summary) return state
      if (event.action === 'start-using') {
        return {
          ...state,
          status: 'starting',
          actionEffect: {
            type: 'close-settings',
            refreshModels: true,
            providerId: state.summary.providerId,
          },
        }
      }
      return {
        ...state,
        status: 'viewing',
        actionEffect: {
          type: 'open-provider-detail',
          providerId: state.summary.providerId,
        },
      }
    }
    case 'back':
      if (state.status === 'starting' || state.status === 'viewing') {
        return { ...state, status: 'done', actionEffect: null }
      }
      return state
    default:
      return state
  }
}
