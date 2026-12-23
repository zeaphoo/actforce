/**
 * Local runtime presets and pure helpers for the Local add-service segment
 * (ActForce §D5). Probing itself stays server-side and only targets fixed
 * loopback presets; this module only parses the response, validates manual
 * addresses and builds connect payloads.
 */

import {
  analyzeBaseUrl,
  defaultProviderNameFromUrl,
  findProviderByBaseUrl,
  isLoopbackHost,
  normalizeBaseUrl,
  normalizeConnectModels,
  normalizeProviderBaseUrl,
  slugifyProviderId,
  uniqueProviderId,
  uniqueProviderName,
} from './provider-endpoint.js'

export const LOCAL_PROVIDER_PRESETS = Object.freeze([
  {
    kind: 'ollama',
    providerId: 'ollama',
    nameKey: 'models.setup.local.presetOllama',
    docsUrl: 'https://docs.ollama.com/',
    commands: ['ollama serve'],
  },
  {
    kind: 'lm-studio',
    providerId: 'lm-studio',
    nameKey: 'models.setup.local.presetLmStudio',
    docsUrl: 'https://lmstudio.ai/docs/developer/core/server',
    commands: ['lms server start'],
  },
  {
    kind: 'llama-cpp',
    providerId: 'llama-cpp',
    nameKey: 'models.setup.local.presetLlamaCpp',
    docsUrl: 'https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md',
    commands: ['llama-server -m model.gguf --port 8080'],
  },
  {
    kind: 'vllm',
    providerId: 'vllm',
    nameKey: 'models.setup.local.presetVllm',
    docsUrl: 'https://docs.vllm.ai/',
    commands: ['vllm serve <model> --port 8000'],
  },
  {
    kind: 'sglang',
    providerId: 'sglang',
    nameKey: 'models.setup.local.presetSglang',
    docsUrl: 'https://docs.sglang.ai/',
    commands: ['python -m sglang.launch_server --model-path <model> --port 30000'],
  },
  {
    kind: 'localai',
    providerId: 'localai',
    nameKey: 'models.setup.local.presetLocalAi',
    docsUrl: 'https://localai.io/',
    commands: ['local-ai run'],
  },
  {
    kind: 'openai-compatible',
    providerId: 'openai-compatible',
    nameKey: 'models.setup.local.presetOpenAiCompatible',
    docsUrl: 'https://platform.openai.com/docs/api-reference/models',
    commands: [],
  },
])

const FALLBACK_PRESET = LOCAL_PROVIDER_PRESETS[LOCAL_PROVIDER_PRESETS.length - 1]

const KIND_ALIASES = {
  'lmstudio': 'lm-studio',
  'llama.cpp': 'llama-cpp',
  'llamacpp': 'llama-cpp',
  'llama_cpp': 'llama-cpp',
  'openai': 'openai-compatible',
}

export function localPresetForKind(kind) {
  const normalized = String(kind == null ? '' : kind).trim().toLowerCase()
  const mapped = KIND_ALIASES[normalized] || normalized
  return LOCAL_PROVIDER_PRESETS.find((preset) => preset.kind === mapped || preset.providerId === mapped)
    || FALLBACK_PRESET
}

export const LOCAL_START_HINT_KINDS = Object.freeze(['ollama', 'lm-studio', 'llama-cpp'])

export function localStartHintPresets() {
  return LOCAL_START_HINT_KINDS.map((kind) => localPresetForKind(kind))
}

function stringValue(value) {
  return typeof value === 'string' ? value.trim() : ''
}

/** Defensive parse of POST /api/llm/local-providers/probe. */
export function parseLocalProbeResponse(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return { candidates: [], results: [] }
  }
  const candidates = []
  for (const raw of Array.isArray(value.candidates) ? value.candidates : []) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) continue
    const kind = stringValue(raw.kind)
    const baseUrl = stringValue(raw.baseUrl ?? raw.base_url)
    const name = stringValue(raw.name) || kind
    if (!kind || !baseUrl) continue
    const models = Array.isArray(raw.models)
      ? raw.models.map(stringValue).filter(Boolean)
      : []
    const rawCount = raw.modelCount ?? raw.model_count
    const modelCount = typeof rawCount === 'number' && Number.isFinite(rawCount) && rawCount >= 0
      ? Math.floor(rawCount)
      : models.length
    candidates.push({ kind, name, baseUrl, modelCount, models })
  }
  const results = []
  for (const raw of Array.isArray(value.results) ? value.results : []) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) continue
    const kind = stringValue(raw.kind)
    const baseUrl = stringValue(raw.baseUrl ?? raw.base_url)
    if (!kind || !baseUrl) continue
    results.push({
      kind,
      name: stringValue(raw.name) || kind,
      baseUrl,
      reachable: raw.reachable === true,
      error: typeof raw.error === 'string' ? raw.error : null,
    })
  }
  return { candidates, results }
}

function normalizeExistingBaseUrl(provider) {
  const raw = provider?.base_url ?? provider?.baseUrl ?? ''
  return normalizeBaseUrl(raw)
}

/**
 * Validate a manually entered local address and derive warning flags. Remote
 * (non-loopback) hosts and plain HTTP are warnings, never hard failures.
 */
export function validateLocalAddress(raw) {
  const analysis = analyzeBaseUrl(raw)
  if (!analysis.ok) {
    return {
      ok: false,
      error: analysis.reason === 'empty' ? 'baseUrlRequired' : 'baseUrlInvalid',
      reason: analysis.reason,
      warnings: [],
      warningList: [],
    }
  }
  const info = analysis.info
  const remote = !info.loopback
  const plainHttp = info.plainHttp
  const warningList = []
  if (remote) warningList.push('remote')
  if (plainHttp) warningList.push('plain-http')
  return {
    ok: true,
    normalized: info.normalized,
    hostname: info.hostname,
    loopback: info.loopback,
    remote,
    plainHttp,
    warnings: { remote, plainHttp },
    warningList,
  }
}

export const analyzeLocalAddress = validateLocalAddress

/**
 * Default provider id for a one-click local connection: same normalized Base
 * URL reuses its existing provider; a taken id at another address gets `-2`,
 * `-3`, …; otherwise the preset's own id.
 */
export function localProviderIdFor(kind, baseUrl, existingProviders) {
  const existing = Array.isArray(existingProviders) ? existingProviders : []
  const existingMatch = findProviderByBaseUrl(existing, baseUrl)
  if (existingMatch && existingMatch.id) return existingMatch.id
  const base = localPresetForKind(kind).providerId
  return uniqueProviderId(base, existing.map((provider) => provider.id).filter(Boolean))
}

export function manualLocalIdentity(baseUrl, existingProviders) {
  const existing = Array.isArray(existingProviders) ? existingProviders : []
  const analysis = analyzeBaseUrl(baseUrl)
  if (!analysis.ok) {
    return {
      id: uniqueProviderId('local', existing.map((provider) => provider.id).filter(Boolean)),
      name: uniqueProviderName('local', existing),
    }
  }
  const match = findProviderByBaseUrl(existing, analysis.info.normalized)
  if (match && match.id) {
    return {
      id: match.id,
      name: stringValue(match.name) || match.id,
    }
  }
  const name = uniqueProviderName(defaultProviderNameFromUrl(analysis.info.normalized), existing)
  const id = uniqueProviderId(slugifyProviderId(name), existing.map((provider) => provider.id).filter(Boolean))
  return { id, name }
}

function localModelEntries(models) {
  return normalizeConnectModels(models || [])
}

function authForApiKey(apiKey) {
  const trimmed = stringValue(apiKey)
  return trimmed
    ? { method: 'apiKey', apiKey: trimmed }
    : { method: 'none' }
}

/**
 * Body for POST /api/llm/providers/connect for a probed local runtime.
 * Uses openai-completions, no API key by default, and passes probe/discovered
 * sample models.
 */
export function buildLocalConnectRequest(input = {}) {
  const analysis = analyzeBaseUrl(input.baseUrl)
  if (!analysis.ok) return null
  const normalized = normalizeProviderBaseUrl('openai-completions', analysis.info.normalized)
    || analysis.info.normalized
  const existing = Array.isArray(input.existingProviders) ? input.existingProviders : []
  const existingMatch = findProviderByBaseUrl(existing, normalized)
  const preset = localPresetForKind(input.kind)
  const id = existingMatch?.id || localProviderIdFor(input.kind, normalized, existing)
  const name = existingMatch?.name?.trim()
    || stringValue(input.name)
    || uniqueProviderName(preset.providerId, existing)
  const models = localModelEntries(input.models)
  return {
    intent: 'local',
    providerId: id,
    name,
    api: 'openai-completions',
    baseUrl: normalized,
    auth: authForApiKey(input.apiKey),
    ...(models.length > 0 ? { models } : {}),
    ...(typeof input.discover === 'boolean' ? { discover: input.discover } : {}),
  }
}

export function buildManualLocalConnectRequest(input = {}) {
  const analysis = analyzeBaseUrl(input.baseUrl)
  if (!analysis.ok) return null
  const normalized = normalizeProviderBaseUrl('openai-completions', analysis.info.normalized)
    || analysis.info.normalized
  const existing = Array.isArray(input.existingProviders) ? input.existingProviders : []
  const identity = manualLocalIdentity(normalized, existing)
  const models = localModelEntries(input.models)
  return {
    intent: 'local',
    providerId: identity.id,
    name: stringValue(input.name) || identity.name,
    api: 'openai-completions',
    baseUrl: normalized,
    auth: authForApiKey(input.apiKey),
    ...(models.length > 0 ? { models } : {}),
    ...(typeof input.discover === 'boolean' ? { discover: input.discover } : {}),
  }
}

/** Fallback model entries from probe sample names when discovery cannot run. */
export function probeSampleModels(candidate) {
  const names = Array.isArray(candidate?.models) ? candidate.models : []
  const seen = new Set()
  const out = []
  for (const raw of names) {
    const id = stringValue(raw)
    if (!id || seen.has(id)) continue
    seen.add(id)
    out.push({ modelId: id })
  }
  return out
}

export function normalizeProbeBaseUrl(raw) {
  return normalizeProviderBaseUrl('openai-completions', raw)
}

export { isLoopbackHost, normalizeBaseUrl, analyzeBaseUrl, findProviderByBaseUrl }
