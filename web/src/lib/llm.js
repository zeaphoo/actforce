import { getAuthHeaders } from './auth'

async function request(path, options = {}) {
  const response = await fetch(path, {
    ...options,
    headers: {
      ...getAuthHeaders(),
      ...(options.body ? { 'Content-Type': 'application/json' } : {}),
      ...(options.headers || {}),
    },
  })
  const text = await response.text()
  let data = null
  try {
    data = text ? JSON.parse(text) : null
  } catch {
    data = { detail: text }
  }
  if (!response.ok) {
    const error = new Error(data?.detail || data?.message || `HTTP ${response.status}`)
    error.status = response.status
    error.data = data
    throw error
  }
  return data
}

export function getModelCatalog() {
  return fetch('/api/llm/catalog')
    .then(async (response) => {
      const data = await response.json().catch(() => null)
      if (!response.ok) {
        throw new Error(data?.detail || data?.message || `HTTP ${response.status}`)
      }
      return data
    })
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

export function getProviders() {
  return request('/api/llm/providers')
}

export function getProviderPresets() {
  return request('/api/llm/provider-presets')
}

export function searchModelCatalog({ q = '', provider = '', base_url = '', limit = 100 } = {}) {
  const params = new URLSearchParams()
  if (q) params.set('q', q)
  if (provider) params.set('provider', provider)
  if (base_url) params.set('base_url', base_url)
  if (limit) params.set('limit', String(limit))
  const query = params.toString()
  return request(`/api/llm/model-catalog/search${query ? `?${query}` : ''}`)
}

export function batchUpdateModels(payload) {
  return request('/api/llm/models/batch', {
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

export function createProvider(payload) {
  return request('/api/llm/providers', {
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

export function updateProvider(id, payload) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    body: JSON.stringify(payload),
  })
}

export function deleteProvider(id) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}`, { method: 'DELETE' })
}

export function testProvider(id) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}/test`, { method: 'POST' })
}

export function discoverModels(id) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}/discover`, { method: 'POST' })
}

export function importModels(id, models) {
  return request(`/api/llm/providers/${encodeURIComponent(id)}/models/import`, {
    method: 'POST',
    body: JSON.stringify({ models }),
  })
}

export function createModel(providerId, payload) {
  return request(`/api/llm/providers/${encodeURIComponent(providerId)}/models`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
}

export function updateModel(id, payload) {
  return request(`/api/llm/models/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    body: JSON.stringify(payload),
  })
}

export function deleteModel(id) {
  return request(`/api/llm/models/${encodeURIComponent(id)}`, { method: 'DELETE' })
}

export function testModel(id) {
  return request(`/api/llm/models/${encodeURIComponent(id)}/test`, { method: 'POST' })
}

export function setDefaultModel(id) {
  return request(`/api/llm/models/${encodeURIComponent(id)}/default`, { method: 'POST' })
}
