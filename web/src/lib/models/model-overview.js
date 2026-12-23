/**
 * Connected-services overview pure model (ActForce §D1/§6.6).
 *
 * Merges `GET /api/llm/providers` (including legacy API-key providers that
 * predate the auth columns) with static catalog ordering into overview cards.
 */

import {
  compareProviderPriority,
  getProviderCatalogEntry,
  mergeProviderPresets,
  resolveProviderRegion,
} from './provider-catalog.js'
import { analyzeBaseUrl, isLoopbackHost, isRecord } from './provider-endpoint.js'

const LOCAL_PROVIDER_IDS = new Set([
  'ollama',
  'lm-studio',
  'llama-cpp',
  'localai',
  'vllm',
  'sglang',
  'openai-compatible',
])

function firstDefined(source, keys) {
  for (const key of keys) {
    if (source && source[key] !== undefined && source[key] !== null) return source[key]
  }
  return undefined
}

function stringValue(value) {
  return typeof value === 'string' ? value.trim() : ''
}

export function isLocalProviderEntry(id, entry = {}) {
  if (LOCAL_PROVIDER_IDS.has(id)) return true
  const baseUrl = stringValue(entry.base_url ?? entry.baseUrl ?? entry.baseUrl)
  if (!baseUrl) return false
  const analysis = analyzeBaseUrl(baseUrl)
  if (!analysis.ok) return false
  return analysis.info.loopback || isLoopbackHost(analysis.info.hostname)
}

function modelIdOf(model) {
  return stringValue(model?.model_id ?? model?.modelId ?? model?.id)
}

function modelEnabledOf(model) {
  if (!model || typeof model !== 'object') return false
  if (typeof model.is_enabled === 'boolean') return model.is_enabled
  if (typeof model.isEnabled === 'boolean') return model.isEnabled
  if (typeof model.enabled === 'boolean') return model.enabled
  return true
}

function modelDefaultOf(model) {
  return Boolean(model && (model.is_default === true || model.isDefault === true))
}

function normalizeViewProvider(raw, presetNames, presetAuth = null) {
  if (!raw || typeof raw !== 'object') return null
  const id = stringValue(raw.id ?? raw.providerId ?? raw.provider_id)
  if (!id) return null
  const rawModels = Array.isArray(raw.models) ? raw.models : null
  const models = rawModels || []
  const totalCount = rawModels
    ? models.length
    : Math.max(0, Number(raw.modelCount ?? raw.totalCount ?? 0) || 0)
  let enabledCount
  if (rawModels) {
    enabledCount = models.filter(modelEnabledOf).length
  } else if (typeof raw.enabledCount === 'number') {
    enabledCount = Math.max(0, raw.enabledCount)
  } else {
    enabledCount = totalCount
  }
  enabledCount = Math.min(enabledCount, totalCount)

  const rawAuthType = stringValue(firstDefined(raw, ['auth_type', 'authType'])).toLowerCase()
  const oauthConnectedRaw = firstDefined(raw, ['oauth_connected', 'oauthConnected'])
  const apiKeySetRaw = firstDefined(raw, ['api_key_set', 'apiKeySet'])
  const oauthStatusRaw = stringValue(firstDefined(raw, ['oauth_status', 'oauthStatus']))
  const oauthLabel = stringValue(firstDefined(raw, ['oauth_label', 'oauthLabel'])) || null
  const apiKeyPresent = apiKeySetRaw === true
    || (typeof raw.api_key === 'string' && raw.api_key.trim().length > 0)
    || (typeof raw.apiKey === 'string' && raw.apiKey.trim().length > 0)
  const oauthConnected = oauthConnectedRaw === true
    || (oauthConnectedRaw === undefined && rawAuthType === 'oauth' && oauthStatusRaw === 'connected')
  const supportedAuth = Array.isArray(presetAuth?.get(id)) ? presetAuth.get(id) : []
  const oauthCapable = supportedAuth.includes('oauth') || rawAuthType === 'oauth' || oauthConnected

  let authType = rawAuthType
  if (!authType) {
    if (oauthConnected) authType = 'oauth'
    else if (apiKeyPresent) authType = 'api_key'
    else authType = 'none'
  }
  if (authType === 'apikey' || authType === 'api_key' || authType === 'apikey') authType = 'api_key'
  if (authType === 'oauth') authType = 'oauth'

  const oauthStatus = oauthStatusRaw || (authType === 'oauth'
    ? (oauthConnected ? 'connected' : 'expired')
    : 'disconnected')
  const providerEnabled = firstDefined(raw, ['is_enabled', 'isEnabled']) !== false
  const baseUrl = stringValue(firstDefined(raw, ['base_url', 'baseUrl']))
  const api = stringValue(raw.api)
  const name = stringValue(raw.name) || stringValue(raw.displayName) || presetNames.get(id) || id

  const needsReauth = (authType === 'oauth'
    && (oauthStatus === 'error' || oauthStatus === 'expired' || (oauthConnectedRaw === false && oauthStatus === 'error')))
    || (oauthCapable && !oauthConnected && authType !== 'api_key' && !apiKeyPresent)
  const local = isLocalProviderEntry(id, { base_url: baseUrl, baseUrl })
  let accessType
  if (authType === 'oauth' || oauthConnected || (oauthCapable && authType !== 'api_key' && !apiKeyPresent)) accessType = 'subscription'
  else if (authType === 'api_key' || apiKeyPresent) accessType = 'apiKey'
  else if (local) accessType = 'local'
  else accessType = 'custom'

  let status
  let statusReason = null
  if (needsReauth) {
    status = 'reauth'
    statusReason = 'reauth'
  } else if (!providerEnabled) {
    status = 'disabled'
    statusReason = 'provider-disabled'
  } else if (enabledCount === 0) {
    status = 'disabled'
    statusReason = totalCount === 0 ? 'no-models' : 'no-enabled-models'
  } else {
    status = 'available'
  }

  const authMethod = authType === 'oauth'
    ? 'oauth'
    : (authType === 'api_key' ? 'apiKey' : 'none')

  return {
    id,
    name,
    api,
    baseUrl,
    providerEnabled,
    authType,
    authMethod,
    apiKeySet: apiKeyPresent,
    oauthConnected,
    oauthStatus,
    oauthLabel,
    authMethods: supportedAuth,
    accessType,
    status,
    statusReason,
    needsReauth,
    requiresReauth: needsReauth,
    enabledCount,
    totalCount,
    modelCount: totalCount,
    sortOrder: Number(firstDefined(raw, ['sort_order', 'sortOrder']) ?? 0) || 0,
    models,
  }
}

function readDefaultModel(input, providers) {
  const raw = input.defaultModel
  if (isRecord(raw)) {
    const provider = stringValue(raw.provider ?? raw.providerId)
    const modelId = stringValue(raw.modelId ?? raw.model_id ?? raw.id)
    if (provider && modelId) return { provider, modelId }
  }
  for (const provider of providers) {
    for (const model of provider.models) {
      if (modelDefaultOf(model)) {
        const modelId = modelIdOf(model)
        if (modelId) return { provider: provider.id, modelId }
      }
    }
  }
  return null
}

/**
 * Sort connected services: holder of the current default model first, then the
 * current region's catalog priority and localized name.
 */
export function sortOverviewServices(services, region, locale = 'en') {
  return [...services].sort((left, right) => {
    const defaultDiff = Number(right.isDefault) - Number(left.isDefault)
    if (defaultDiff !== 0) return defaultDiff
    const priority = compareProviderPriority(left, right, region, locale)
    if (priority !== 0) return priority
    const orderDiff = (left.sortOrder ?? 0) - (right.sortOrder ?? 0)
    if (orderDiff !== 0) return orderDiff
    return String(left.id).localeCompare(String(right.id))
  })
}

export function buildModelOverview(input = {}) {
  const preference = input.preference || input.regionPreference || 'auto'
  const locale = input.locale || 'en'
  const region = resolveProviderRegion(preference, locale)

  const rawProviders = Array.isArray(input.providers)
    ? input.providers
    : (Array.isArray(input.providerViews) ? input.providerViews : [])
  const presets = mergeProviderPresets(input.presets || input.catalog || [])
  const presetNames = new Map(presets.map((preset) => [preset.id, preset.name]))
  const presetAuth = new Map(presets.map((preset) => [
    preset.id,
    Array.isArray(preset.authMethods) ? preset.authMethods : [],
  ]))
  const normalized = rawProviders
    .map((raw) => normalizeViewProvider(raw, presetNames, presetAuth))
    .filter(Boolean)
  const globalDefault = readDefaultModel(input, normalized)

  const services = normalized.map((provider) => {
    const isDefault = Boolean(globalDefault && globalDefault.provider === provider.id)
    return {
      id: provider.id,
      name: provider.name,
      api: provider.api,
      baseUrl: provider.baseUrl,
      kind: provider.accessType === 'subscription' ? 'oauth' : (provider.accessType === 'custom' ? 'custom' : provider.accessType),
      accessType: provider.accessType,
      authType: provider.authType,
      authMethod: provider.authMethod,
      apiKeySet: provider.apiKeySet,
      oauthConnected: provider.oauthConnected,
      oauthStatus: provider.oauthStatus,
      oauthLabel: provider.oauthLabel,
      authMethods: provider.authMethods,
      providerEnabled: provider.providerEnabled,
      status: provider.status,
      statusReason: provider.statusReason,
      needsReauth: provider.needsReauth,
      requiresReauth: provider.needsReauth,
      statusLabelKey: modelOverviewStatusLabelKey(provider.status),
      enabledCount: provider.enabledCount,
      totalCount: provider.totalCount,
      modelCount: provider.totalCount,
      isDefault,
      defaultModelId: isDefault ? globalDefault.modelId : null,
      sortOrder: provider.sortOrder,
      catalogued: hasStaticMetadata(provider.id),
    }
  })

  const sorted = sortOverviewServices(services, region, locale)
  return {
    region,
    services: sorted,
    isEmpty: sorted.length === 0,
  }
}

function hasStaticMetadata(id) {
  // Avoid exporting another predicate: tagline/recommendedModels presence is
  // enough to distinguish known metadata from the empty fallback entry.
  const entry = getProviderCatalogEntry(id)
  return Boolean(entry && (entry.tagline || entry.keyUrl || entry.docsUrl || entry.recommendedModels.length > 0 || Object.keys(entry.tiers).length > 0))
}

export function isEmptyModelOverview(view) {
  return !view || !Array.isArray(view.services) || view.services.length === 0
}

export function modelOverviewStatusLabelKey(status) {
  if (status === 'reauth') return 'models.overview.statusReauth'
  if (status === 'disabled') return 'models.overview.statusDisabled'
  return 'models.overview.statusAvailable'
}
