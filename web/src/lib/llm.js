import {
  getAuthHeaders,
  getStoredToken,
  tryRefreshAccessToken,
  reportAuthExpired,
} from './auth.js'
import { collectSecretValues, sanitizeSecretMessage } from './models/provider-endpoint.js'

export const DEFAULT_REQUEST_TIMEOUT_MS = 20_000

function createTimeoutError() {
  const error = new Error('Request timed out')
  error.name = 'TimeoutError'
  error.code = 'timeout'
  error.timeout = true
  return error
}

function createAbortError() {
  const error = new Error('Request aborted')
  error.name = 'AbortError'
  error.code = 'aborted'
  error.aborted = true
  return error
}

export function sanitizeErrorText(message, secrets = []) {
  return sanitizeSecretMessage(message, secrets)
}

function safeAuthHeaders() {
  try {
    return getAuthHeaders() || {}
  } catch {
    return {}
  }
}

function bodySecrets(body) {
  if (!body || typeof body !== 'string') return []
  try {
    return collectSecretValues(JSON.parse(body))
  } catch {
    return []
  }
}

function headerSecrets(headers) {
  const values = []
  for (const [key, value] of Object.entries(headers || {})) {
    if (!/^(?:authorization|x-api-key|api-key)$/i.test(key)) continue
    if (typeof value !== 'string') continue
    values.push(value)
    const bearer = /^Bearer\s+(.+)$/i.exec(value.trim())
    if (bearer && bearer[1]) values.push(bearer[1])
  }
  return values
}

export async function request(path, options = {}) {
  const {
    timeoutMs = DEFAULT_REQUEST_TIMEOUT_MS,
    signal,
    fetchImpl,
    secrets = [],
    headers: optionHeaders,
    body,
    ...fetchOptions
  } = options

  if (signal && signal.aborted) {
    throw createAbortError()
  }

  const isForm = typeof FormData !== 'undefined' && body instanceof FormData
  const finalBody = body !== undefined && body !== null && !isForm && typeof body !== 'string'
    ? JSON.stringify(body)
    : body
  const buildHeaders = () => ({
    ...safeAuthHeaders(),
    ...(finalBody ? { 'Content-Type': 'application/json' } : {}),
    ...(optionHeaders || {}),
  })
  const headers = buildHeaders()
  const collectedSecrets = [...new Set([
    ...bodySecrets(finalBody),
    ...headerSecrets(headers),
    ...(Array.isArray(secrets) ? secrets : [secrets])
      .map((value) => String(value == null ? '' : value).trim())
      .filter(Boolean),
  ])]
  const doFetch = fetchImpl || (typeof fetch !== 'undefined' ? fetch : null)
  if (!doFetch) throw new Error('fetch is unavailable')

  const controller = typeof AbortController !== 'undefined' ? new AbortController() : null
  let timedOut = false
  let aborted = false
  let timer = null
  let onAbort = null
  let rejectTimeout = null
  let rejectAbort = null

  const timeoutPromise = new Promise((_, reject) => {
    rejectTimeout = reject
  })
  const abortPromise = new Promise((_, reject) => {
    rejectAbort = reject
  })

  if (signal) {
    onAbort = () => {
      aborted = true
      try { controller?.abort() } catch {}
      rejectAbort(createAbortError())
    }
    if (typeof signal.addEventListener === 'function') {
      signal.addEventListener('abort', onAbort, { once: true })
    }
  }
  if (timeoutMs > 0 && Number.isFinite(timeoutMs)) {
    timer = setTimeout(() => {
      timedOut = true
      try { controller?.abort() } catch {}
      rejectTimeout(createTimeoutError())
    }, timeoutMs)
  }

  const work = (async () => {
    const send = () => doFetch(path, {
      ...fetchOptions,
      ...(finalBody !== undefined ? { body: finalBody } : {}),
      headers: buildHeaders(),
      ...(controller ? { signal: controller.signal } : {}),
    })
    let response = await send()
    if (response.status === 401 && typeof localStorage !== 'undefined' && getStoredToken()) {
      if (await tryRefreshAccessToken()) {
        response = await send()
      }
      if (response.status === 401) reportAuthExpired()
    }
    let text = ''
    if (typeof response.text === 'function') {
      text = await response.text()
    } else if (typeof response.json === 'function') {
      const parsed = await response.json()
      text = parsed === null || parsed === undefined ? '' : JSON.stringify(parsed)
    }
    let data = null
    if (text) {
      try {
        data = JSON.parse(text)
      } catch {
        data = { detail: text }
      }
    }
    if (!response.ok) {
      const rawMessage = (data && typeof data === 'object' && (
        (typeof data.detail === 'string' && data.detail)
        || (typeof data.message === 'string' && data.message)
        || (typeof data.error === 'string' && data.error)
      )) || `HTTP ${response.status}`
      const error = new Error(sanitizeSecretMessage(rawMessage, collectedSecrets))
      error.status = response.status
      error.data = data
      if (data && typeof data === 'object') {
        if (typeof data.error === 'string') error.code = data.error
        if (typeof data.field === 'string') error.field = data.field
      }
      throw error
    }
    return data
  })()

  try {
    return await Promise.race([work, timeoutPromise, abortPromise])
  } catch (error) {
    if (error && (error.name === 'TimeoutError' || error.name === 'AbortError')) {
      throw error
    }
    if (timedOut) throw createTimeoutError()
    if (aborted || (signal && signal.aborted)) throw createAbortError()
    if (error && error.name === 'AbortError') {
      throw createAbortError()
    }
    const message = sanitizeSecretMessage(
      error && error.message ? error.message : String(error),
      collectedSecrets,
    )
    const wrapped = new Error(message)
    if (error && error.status !== undefined) wrapped.status = error.status
    if (error && error.data !== undefined) wrapped.data = error.data
    if (error && error.code !== undefined) wrapped.code = error.code
    if (error && error.field !== undefined) wrapped.field = error.field
    throw wrapped
  } finally {
    if (timer) clearTimeout(timer)
    if (signal && onAbort && typeof signal.removeEventListener === 'function') {
      signal.removeEventListener('abort', onAbort)
    }
  }
}

export function getModelCatalog(options = {}) {
  return request('/api/llm/catalog', options)
}

const MODEL_CATALOG_CHANGED_EVENT = 'actforce:model-catalog-changed'

export function notifyModelCatalogChanged() {
  if (typeof window === 'undefined') return
  try {
    window.dispatchEvent(new Event(MODEL_CATALOG_CHANGED_EVENT))
  } catch {
    // ignore event dispatch failures
  }
}

export function onModelCatalogChanged(handler) {
  if (typeof window === 'undefined') return () => {}
  const listener = () => handler()
  window.addEventListener(MODEL_CATALOG_CHANGED_EVENT, listener)
  return () => window.removeEventListener(MODEL_CATALOG_CHANGED_EVENT, listener)
}

export function getProviders(options = {}) {
  return request('/api/llm/providers', options)
}

export function getProviderPresets(options = {}) {
  return request('/api/llm/provider-presets', options)
}

export function searchModelCatalog({ q = '', provider = '', base_url = '', limit = 100 } = {}, options = {}) {
  const params = new URLSearchParams()
  if (q) params.set('q', q)
  if (provider) params.set('provider', provider)
  if (base_url) params.set('base_url', base_url)
  if (limit) params.set('limit', String(limit))
  const query = params.toString()
  return request(`/api/llm/model-catalog/search${query ? `?${query}` : ''}`, options)
}

export function batchUpdateModels(payload, options = {}) {
  return request('/api/llm/models/batch', {
    ...options,
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

export function createProvider(payload, options = {}) {
  return request('/api/llm/providers', {
    ...options,
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

export function updateProvider(id, payload, options = {}) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}`, {
    ...options,
    method: 'PATCH',
    body: JSON.stringify(payload),
  })
}

export function deleteProvider(id, options = {}) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}`, {
    ...options,
    method: 'DELETE',
  })
}

export function testProvider(id, options = {}) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}/test`, {
    ...options,
    method: 'POST',
  })
}

export function discoverModels(id, options = {}) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}/discover`, {
    ...options,
    method: 'POST',
  })
}

export function importModels(id, models, options = {}) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}/models/import`, {
    ...options,
    method: 'POST',
    body: JSON.stringify({ models }),
  })
}

export function createModel(providerId, payload, options = {}) {
  return request(`/api/llm/providers/${encodeURIComponent(providerId)}/models`, {
    ...options,
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

export function updateModel(id, payload, options = {}) {
  return request(`/api/llm/models/${encodeURIComponent(id)}`, {
    ...options,
    method: 'PATCH',
    body: JSON.stringify(payload),
  })
}

export function deleteModel(id, options = {}) {
  return request(`/api/llm/models/${encodeURIComponent(id)}`, {
    ...options,
    method: 'DELETE',
  })
}

export function testModel(id, options = {}) {
  return request(`/api/llm/models/${encodeURIComponent(id)}/test`, {
    ...options,
    method: 'POST',
  })
}

export function setDefaultModel(id, options = {}) {
  return request(`/api/llm/models/${encodeURIComponent(id)}/default`, {
    ...options,
    method: 'POST',
  })
}

// ── Stateless discovery, atomic connect, model refresh ───────────────────────

export function discoverProvider(payload = {}, options = {}) {
  return request('/api/llm/providers/discover', {
    ...options,
    method: 'POST',
    body: JSON.stringify(payload || {}),
  })
}

export function connectProvider(payload = {}, options = {}) {
  return request('/api/llm/providers/connect', {
    ...options,
    method: 'POST',
    body: JSON.stringify(payload || {}),
  })
}

export function refreshModels(payload = { stale: true }, options = {}) {
  return request('/api/llm/models/refresh', {
    ...options,
    method: 'POST',
    body: JSON.stringify(payload || {}),
  })
}

// ── Local provider probing ───────────────────────────────────────────────────

export function probeLocalProviders(options = {}) {
  return request('/api/llm/local-providers/probe', {
    ...options,
    method: 'POST',
  })
}

// ── Provider usage ───────────────────────────────────────────────────────────

export function queryProviderUsage(providerIdOrPayload, options = {}) {
  const payload = typeof providerIdOrPayload === 'string'
    ? { providerId: providerIdOrPayload }
    : (providerIdOrPayload && typeof providerIdOrPayload === 'object'
      ? providerIdOrPayload
      : {})
  return request('/api/llm/provider-usage/query', {
    ...options,
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

// ── OAuth flow client calls ──────────────────────────────────────────────────

export function startOAuth(providerId, options = {}) {
  return request(`/api/llm/oauth/${encodeURIComponent(providerId)}/start`, {
    ...options,
    method: 'POST',
  })
}

export function replyOAuth(flowId, payload = {}, options = {}) {
  const body = typeof payload === 'string' ? { value: payload } : (payload || {})
  return request(`/api/llm/oauth/${encodeURIComponent(flowId)}/reply`, {
    ...options,
    method: 'POST',
    body: JSON.stringify(body),
  })
}

export function cancelOAuth(flowId, options = {}) {
  return request(`/api/llm/oauth/${encodeURIComponent(flowId)}/cancel`, {
    ...options,
    method: 'POST',
  })
}

export function logoutProviderOAuth(providerId, options = {}) {
  return request(`/api/llm/providers/${encodeURIComponent(providerId)}/oauth`, {
    ...options,
    method: 'DELETE',
  })
}
