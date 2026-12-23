/**
 * Custom endpoint validation, manual model drafts and connect payload builders
 * (ActForce §D6). Uses the same URL normalization and connect request shapes as
 * the ActForce `/api/llm/providers/connect` route.
 */

import {
  analyzeBaseUrl,
  defaultProviderNameFromUrl,
  findProviderByBaseUrl,
  isRecord,
  normalizeConnectModel,
  normalizeConnectModels,
  normalizeProviderBaseUrl,
  sanitizeSecretMessage,
  slugifyProviderId,
  uniqueProviderId,
  uniqueProviderName,
} from './provider-endpoint.js'

export const CUSTOM_API_OPTIONS = Object.freeze([
  'openai-completions',
  'openai-responses',
  'anthropic-messages',
])

export function isCustomApiFormat(value) {
  return CUSTOM_API_OPTIONS.includes(value)
}

// ── Headers / compat conversion ──────────────────────────────────────────────

export function headersToRows(headers) {
  if (!isRecord(headers)) return []
  return Object.entries(headers).map(([key, value]) => ({
    key,
    value: typeof value === 'string' ? value : (value == null ? '' : String(value)),
  }))
}

export function headersFromRows(rows) {
  const out = {}
  for (const row of Array.isArray(rows) ? rows : []) {
    if (!row || typeof row !== 'object') continue
    const key = String(row.key == null ? '' : row.key).trim()
    if (!key) continue
    const raw = row.value
    if (raw === undefined || raw === null) continue
    out[key] = typeof raw === 'string' ? raw : String(raw)
  }
  return out
}

/** Accept a record, a row array, or a JSON object string. Returns null if invalid. */
export function normalizeHeadersInput(input) {
  if (input === undefined || input === null || input === '') return {}
  if (Array.isArray(input)) return headersFromRows(input)
  if (isRecord(input)) return headersFromRows(headersToRows(input))
  if (typeof input === 'string') {
    const trimmed = input.trim()
    if (!trimmed) return {}
    try {
      const parsed = JSON.parse(trimmed)
      if (!isRecord(parsed)) return null
      return headersFromRows(headersToRows(parsed))
    } catch {
      return null
    }
  }
  return null
}

export function parseCompatInput(input) {
  if (input === undefined || input === null || input === '') return {}
  if (isRecord(input)) return input
  if (typeof input === 'string') {
    const trimmed = input.trim()
    if (!trimmed) return {}
    try {
      const parsed = JSON.parse(trimmed)
      return isRecord(parsed) ? parsed : null
    } catch {
      return null
    }
  }
  return null
}

// ── Manual model drafts ──────────────────────────────────────────────────────

export function createManualModelDraft() {
  return {
    id: '',
    name: '',
    contextWindow: '',
    maxTokens: '',
    reasoning: false,
    image: false,
  }
}

export function isBlankManualModelDraft(draft) {
  if (!draft || typeof draft !== 'object') return true
  return !String(draft.id ?? '').trim()
    && !String(draft.name ?? '').trim()
    && !String(draft.contextWindow ?? '').trim()
    && !String(draft.maxTokens ?? '').trim()
    && !draft.reasoning
    && !draft.image
    && !String(draft.api ?? '').trim()
    && !String(draft.baseUrl ?? '').trim()
    && !draft.inputLimits
    && !draft.cost
    && !draft.costTiers
    && !draft.thinkingLevelMap
    && !draft.headers
    && !draft.compat
    && !(Array.isArray(draft.input) && draft.input.length > 0)
}

export function parsePositiveIntegerText(raw) {
  const trimmed = String(raw == null ? '' : raw).trim()
  if (!trimmed || !/^\d+$/.test(trimmed)) return undefined
  const value = Number(trimmed)
  return Number.isSafeInteger(value) && value > 0 ? value : undefined
}

function parseJsonObjectValue(value) {
  if (value === undefined || value === null || value === '') return undefined
  if (typeof value === 'string') {
    const trimmed = value.trim()
    if (!trimmed) return undefined
    try {
      const parsed = JSON.parse(trimmed)
      return parsed
    } catch {
      return null
    }
  }
  if (typeof value === 'object') return value
  return null
}

function parseInputLimits(value) {
  if (value === undefined || value === null || value === '') return undefined
  if (typeof value === 'string') {
    const trimmed = value.trim()
    if (!trimmed) return undefined
    try {
      const parsed = JSON.parse(trimmed)
      return isRecord(parsed) ? parsed : null
    } catch {
      return null
    }
  }
  return isRecord(value) ? value : null
}

function parseCost(value) {
  if (value === undefined || value === null || value === '') return undefined
  let source = value
  if (typeof value === 'string') {
    const trimmed = value.trim()
    if (!trimmed) return undefined
    try {
      source = JSON.parse(trimmed)
    } catch {
      return null
    }
  }
  if (!isRecord(source)) return null
  const out = {}
  const map = {
    input: ['input'],
    output: ['output'],
    cacheRead: ['cacheRead', 'cache_read'],
    cacheWrite: ['cacheWrite', 'cache_write'],
  }
  for (const [target, keys] of Object.entries(map)) {
    for (const key of keys) {
      if (source[key] === undefined || source[key] === null || source[key] === '') continue
      const numeric = typeof source[key] === 'string' ? Number(source[key]) : source[key]
      if (typeof numeric !== 'number' || !Number.isFinite(numeric) || numeric < 0) return null
      out[target] = numeric
      break
    }
  }
  return out
}

function parseCostTiers(value) {
  const parsed = parseJsonObjectValue(value)
  if (parsed === undefined) return undefined
  if (parsed === null) return null
  return Array.isArray(parsed) || isRecord(parsed) ? parsed : null
}

function parseThinkingLevelMap(value) {
  const parsed = parseJsonObjectValue(value)
  if (parsed === undefined) return undefined
  if (parsed === null) return null
  return isRecord(parsed) ? parsed : null
}

function parseModelHeaders(value) {
  if (value === undefined || value === null || value === '') return undefined
  const parsed = normalizeHeadersInput(value)
  return parsed === null ? null : (Object.keys(parsed).length ? parsed : undefined)
}

function parseModelCompat(value) {
  if (value === undefined || value === null || value === '') return undefined
  const parsed = parseCompatInput(value)
  return parsed === null ? null : (Object.keys(parsed).length ? parsed : undefined)
}

function parseInputModalities(draft) {
  if (Array.isArray(draft.input)) {
    const list = Array.from(new Set(draft.input
      .filter((item) => typeof item === 'string')
      .map((item) => item.trim().toLowerCase())
      .filter((item) => item === 'text' || item === 'image')))
    if (list.length > 0) return list
  }
  if (draft.image) return ['text', 'image']
  return undefined
}

/** Validate one manual model draft and convert it to ConnectModelInput. */
export function validateManualModelDraft(draft, context = {}) {
  const errors = []
  const id = String(draft?.id ?? '').trim()
  if (!id) {
    errors.push('modelIdRequired')
  }
  const seen = context.seenIds instanceof Set ? context.seenIds : null
  if (id && seen && seen.has(id)) {
    errors.push('modelDuplicate')
  }

  const api = String(draft?.api ?? '').trim()
  if (api && !isCustomApiFormat(api)) errors.push('modelApiInvalid')

  let baseUrl
  const rawBaseUrl = String(draft?.baseUrl ?? '').trim()
  if (rawBaseUrl) {
    const normalized = normalizeProviderBaseUrl(api && isCustomApiFormat(api) ? api : 'openai-completions', rawBaseUrl)
    if (!normalized) errors.push('modelBaseUrlInvalid')
    else baseUrl = normalized
  }

  const contextWindow = String(draft?.contextWindow ?? '').trim()
    ? parsePositiveIntegerText(draft.contextWindow)
    : undefined
  const maxTokens = String(draft?.maxTokens ?? '').trim()
    ? parsePositiveIntegerText(draft.maxTokens)
    : undefined
  if ((String(draft?.contextWindow ?? '').trim() && contextWindow === undefined)
    || (String(draft?.maxTokens ?? '').trim() && maxTokens === undefined)) {
    errors.push('modelNumberInvalid')
  }

  const inputLimits = parseInputLimits(draft?.inputLimits)
  if (inputLimits === null) errors.push('modelInputLimitsInvalid')
  const cost = parseCost(draft?.cost)
  if (cost === null) errors.push('modelCostInvalid')
  const costTiers = parseCostTiers(draft?.costTiers)
  if (costTiers === null) errors.push('modelCostTiersInvalid')
  const thinkingLevelMap = parseThinkingLevelMap(draft?.thinkingLevelMap)
  if (thinkingLevelMap === null) errors.push('modelThinkingMapInvalid')
  const headers = parseModelHeaders(draft?.headers)
  if (headers === null) errors.push('modelHeadersInvalid')
  const compat = parseModelCompat(draft?.compat)
  if (compat === null) errors.push('modelCompatInvalid')

  if (errors.length > 0) return { ok: false, model: null, errors }

  const model = { modelId: id }
  const name = String(draft?.name ?? '').trim()
  if (name) model.name = name
  if (api) model.api = api
  if (baseUrl) model.baseUrl = baseUrl
  if (contextWindow !== undefined) model.contextWindow = contextWindow
  if (maxTokens !== undefined) model.maxTokens = maxTokens
  if (draft?.reasoning === true) model.reasoning = true
  const input = parseInputModalities(draft || {})
  if (input) model.input = input
  if (inputLimits) model.inputLimits = inputLimits
  if (cost && Object.keys(cost).length > 0) model.cost = cost
  if (costTiers !== undefined) model.costTiers = costTiers
  if (thinkingLevelMap && Object.keys(thinkingLevelMap).length > 0) {
    model.thinkingLevelMap = thinkingLevelMap
  }
  if (headers) model.headers = headers
  if (compat) model.compat = compat
  return { ok: true, model, errors: [] }
}

export function manualModelDraftToConnectModel(draft) {
  const result = validateManualModelDraft(draft)
  return result.ok ? result.model : null
}

// ── Validation ───────────────────────────────────────────────────────────────

export function findReusableCustomProvider(existingProviders, baseUrl, api) {
  const existing = Array.isArray(existingProviders) ? existingProviders : []
  const normalized = normalizeProviderBaseUrl(api, baseUrl)
  if (!normalized) return undefined
  return existing.find((provider) => {
    if (!provider || typeof provider !== 'object') return false
    const providerApi = provider.api || 'openai-completions'
    if (providerApi !== api) return false
    const providerBase = provider.base_url ?? provider.baseUrl ?? ''
    return normalizeProviderBaseUrl(providerApi, providerBase) === normalized
  })
}

function nameConflict(name, normalizedBaseUrl, api, existingProviders) {
  if (!name || !normalizedBaseUrl) return false
  const lowerName = name.toLowerCase()
  const derivedId = slugifyProviderId(name).toLowerCase()
  const match = existingProviders.find((provider) => {
    if (!provider || typeof provider !== 'object') return false
    const providerId = String(provider.id ?? '').trim().toLowerCase()
    const providerName = String(provider.name ?? '').trim().toLowerCase()
    return providerId === derivedId || providerName === lowerName || providerId === lowerName
  })
  if (!match) return false
  const matchApi = match.api || 'openai-completions'
  const matchBase = normalizeProviderBaseUrl(matchApi, match.base_url ?? match.baseUrl ?? '')
  return !(matchApi === api && matchBase === normalizedBaseUrl)
}

export function validateCustomEndpoint(input = {}, existingProviders = []) {
  const fieldErrors = {}
  const existing = Array.isArray(existingProviders) ? existingProviders : []
  const analysis = analyzeBaseUrl(input.baseUrl)
  let baseUrl
  if (!analysis.ok) {
    fieldErrors.baseUrl = analysis.reason === 'empty' ? 'baseUrlRequired' : 'baseUrlInvalid'
  } else {
    baseUrl = analysis.info
  }

  const api = String(input.api ?? '').trim()
  let apiValid = false
  if (!api) fieldErrors.api = 'apiRequired'
  else if (!isCustomApiFormat(api)) fieldErrors.api = 'apiInvalid'
  else apiValid = true

  const effectiveApi = apiValid ? api : 'openai-completions'
  let normalizedBaseUrl
  if (baseUrl) {
    normalizedBaseUrl = normalizeProviderBaseUrl(effectiveApi, input.baseUrl)
    if (!normalizedBaseUrl) {
      fieldErrors.baseUrl = 'baseUrlInvalid'
      baseUrl = undefined
    } else {
      baseUrl = { ...baseUrl, normalized: normalizedBaseUrl }
    }
  }

  const name = String(input.name ?? '').trim()
  if (name && baseUrl && apiValid && nameConflict(name, normalizedBaseUrl, api, existing)) {
    fieldErrors.name = 'nameConflict'
  }

  const headers = normalizeHeadersInput(input.headers)
  if (headers === null) fieldErrors.headers = 'headersInvalid'
  const compat = parseCompatInput(input.compat)
  if (compat === null) fieldErrors.compat = 'compatInvalid'

  const manualModels = []
  const seenIds = new Set()
  for (const draft of Array.isArray(input.manualModels) ? input.manualModels : []) {
    if (isBlankManualModelDraft(draft)) continue
    const result = validateManualModelDraft(draft, { seenIds })
    if (!result.ok) {
      fieldErrors.models = fieldErrors.models || result.errors[0]
      continue
    }
    seenIds.add(result.model.modelId)
    manualModels.push(result.model)
  }

  let defaultName
  if (baseUrl) {
    defaultName = uniqueProviderName(defaultProviderNameFromUrl(baseUrl.normalized), existing)
  }
  const reuseProvider = baseUrl && apiValid
    ? findReusableCustomProvider(existing, normalizedBaseUrl, api)
    : undefined

  return {
    fieldErrors,
    ...(baseUrl ? { baseUrl } : {}),
    ...(normalizedBaseUrl ? { normalizedBaseUrl } : {}),
    ...(reuseProvider ? { reuseProvider } : {}),
    ...(defaultName ? { defaultName } : {}),
    headers,
    compat,
    manualModels,
  }
}

// ── Discovery result -> connect payload ──────────────────────────────────────

export function customDiscoveryModels(response) {
  const raw = Array.isArray(response)
    ? response
    : (response && Array.isArray(response.models) ? response.models : [])
  return normalizeConnectModels(raw)
}

export function needsManualModelFallback(discoveredModels, manualModels) {
  const discovered = Array.isArray(discoveredModels) ? discoveredModels.filter(Boolean) : []
  const manual = Array.isArray(manualModels) ? manualModels.filter(Boolean) : []
  return discovered.length === 0 && manual.length === 0
}

export function mergeConnectModels(discovered, manual) {
  const merged = new Map()
  for (const raw of Array.isArray(discovered) ? discovered : []) {
    const item = normalizeConnectModel(raw)
    if (!item) continue
    merged.set(item.modelId, { ...item })
  }
  for (const raw of Array.isArray(manual) ? manual : []) {
    const item = normalizeConnectModel(raw)
    if (!item) continue
    const previous = merged.get(item.modelId) || {}
    merged.set(item.modelId, { ...previous, ...item, modelId: item.modelId })
  }
  return [...merged.values()]
}

export function buildCustomConnectRequest(options = {}) {
  const input = options.input || {}
  const existingProviders = Array.isArray(options.existingProviders) ? options.existingProviders : []
  const validation = validateCustomEndpoint(input, existingProviders)
  if (Object.keys(validation.fieldErrors).length > 0) {
    return { ok: false, validation }
  }

  const baseUrl = validation.normalizedBaseUrl
  const api = String(input.api).trim()
  const explicitName = String(input.name ?? '').trim()
  const reuse = validation.reuseProvider
  const name = explicitName || String(reuse?.name ?? '').trim() || validation.defaultName
    || defaultProviderNameFromUrl(baseUrl)
  const id = reuse?.id || uniqueProviderId(
    slugifyProviderId(explicitName || name),
    existingProviders.map((provider) => provider?.id).filter(Boolean),
  )

  const models = mergeConnectModels(options.discoveredModels || [], validation.manualModels)
  if (models.length === 0 && options.requireModels !== false) {
    const reuseHasModels = Boolean(
      reuse && (
        (Array.isArray(reuse.models) && reuse.models.length > 0)
        || (typeof reuse.modelCount === 'number' && reuse.modelCount > 0)
      ),
    )
    if (!reuseHasModels) {
      validation.fieldErrors.models = validation.fieldErrors.models || 'modelRequired'
      return { ok: false, validation, requiresManualModels: true }
    }
  }

  const apiKey = String(input.apiKey ?? '').trim()
  const auth = apiKey ? { method: 'apiKey', apiKey } : { method: 'none' }
  const request = {
    intent: 'custom',
    providerId: id,
    name,
    api,
    baseUrl,
    auth,
  }
  if (models.length > 0) request.models = models
  if (validation.headers && Object.keys(validation.headers).length > 0) {
    request.headers = validation.headers
  }
  if (validation.compat && Object.keys(validation.compat).length > 0) {
    request.compat = validation.compat
  }
  if (typeof input.discover === 'boolean') request.discover = input.discover
  return { ok: true, request, validation }
}

// ── Server error mapping / redaction ─────────────────────────────────────────

const SERVER_FIELD_MAP = {
  name: 'name',
  api: 'api',
  baseUrl: 'baseUrl',
  base_url: 'baseUrl',
  headers: 'headers',
  compat: 'compat',
  models: 'models',
  'auth.apiKey': 'apiKey',
  'auth.api_key': 'apiKey',
  auth: 'apiKey',
  intent: 'form',
}

export function mapConnectErrorToFieldErrors(error, secrets = []) {
  const data = error && typeof error === 'object'
    ? (error.data && typeof error.data === 'object' ? error.data : error)
    : {}
  const field = (error && error.field) || data.field || ''
  const rawCode = (data.error && typeof data.error === 'string' && data.error)
    || (error && error.code)
    || ''
  const detail = (data.detail && typeof data.detail === 'string' && data.detail)
    || (data.message && typeof data.message === 'string' && data.message)
    || (error && error.message)
    || ''
  const mappedField = SERVER_FIELD_MAP[field] || (field ? 'form' : null)
  const fieldErrors = {}
  if (mappedField) {
    let code = 'invalid'
    const lowerDetail = detail.toLowerCase()
    if (mappedField === 'name' || rawCode === 'name_conflict') code = 'nameConflict'
    else if (mappedField === 'api') code = 'apiInvalid'
    else if (mappedField === 'baseUrl') code = 'baseUrlInvalid'
    else if (mappedField === 'headers') code = 'headersInvalid'
    else if (mappedField === 'compat') code = 'compatInvalid'
    else if (mappedField === 'apiKey') code = 'apiKeyInvalid'
    else if (mappedField === 'models') {
      if (lowerDetail.includes('duplicate')) code = 'modelDuplicate'
      else if (lowerDetail.includes('required')) code = 'modelRequired'
      else if (lowerDetail.includes('model_id') || lowerDetail.includes('modelId') || lowerDetail.includes('model entry')) {
        code = 'modelInvalid'
      } else code = 'modelsInvalid'
    }
    fieldErrors[mappedField] = code
  }
  return {
    fieldErrors,
    message: sanitizeEndpointErrorMessage(detail, secrets),
  }
}

export function sanitizeEndpointErrorMessage(message, apiKey) {
  return sanitizeSecretMessage(message, Array.isArray(apiKey) ? apiKey : [apiKey])
}

export { findProviderByBaseUrl, normalizeProviderBaseUrl }
