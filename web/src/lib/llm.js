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

export function getProviders() {
  return request('/api/llm/providers')
}

export function getProviderPresets() {
  return request('/api/llm/provider-presets')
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
