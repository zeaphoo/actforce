import { getAuthHeaders } from './auth'

const BASE = '/api'

async function request(path, options = {}) {
  const response = await fetch(`${BASE}${path}`, {
    ...options,
    headers: {
      ...getAuthHeaders(),
      ...(options.body ? { 'Content-Type': 'application/json' } : {}),
      ...(options.headers || {}),
    },
  })

  const text = await response.text()
  let body = null
  if (text) {
    try {
      body = JSON.parse(text)
    } catch {
      body = null
    }
  }

  if (!response.ok) {
    const error = new Error(body?.message || `HTTP ${response.status}`)
    error.code = body?.code
    error.status = response.status
    error.body = body
    throw error
  }
  return body
}

function query(params = {}) {
  const search = new URLSearchParams()
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined || value === null || value === '') continue
    search.set(key, String(value))
  }
  const suffix = search.toString()
  return suffix ? `?${suffix}` : ''
}

// ── tickets ───────────────────────────────────────────────────────────────

export const listCases = (channelId, { status, before, limit = 100 } = {}) =>
  request(`/channels/${channelId}/support/cases${query({ status, before, limit })}`)
export const createCase = (channelId, payload) =>
  request(`/channels/${channelId}/support/cases`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
export const getChannelStats = (channelId) => request(`/channels/${channelId}/support/stats`)
export const getCase = (caseId) => request(`/support/cases/${caseId}`)
export const updateCase = (caseId, payload) =>
  request(`/support/cases/${caseId}`, { method: 'PATCH', body: JSON.stringify(payload) })

export const listCaseMessages = (caseId, { before, after, limit = 50 } = {}) =>
  request(`/support/cases/${caseId}/messages${query({ before, after, limit })}`)
export const sendCaseMessage = (caseId, payload) =>
  request(`/support/cases/${caseId}/messages`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
export const createCaseNote = (caseId, payload) =>
  request(`/support/cases/${caseId}/notes`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })

// ── connectors (global credentials) ───────────────────────────────────────

export const listConnectors = () => request('/connectors')
export const createConnector = (payload) =>
  request('/connectors', { method: 'POST', body: JSON.stringify(payload) })
export const updateConnector = (connectorId, payload) =>
  request(`/connectors/${connectorId}`, {
    method: 'PATCH',
    body: JSON.stringify(payload),
  })
export const deleteConnector = (connectorId) =>
  request(`/connectors/${connectorId}`, { method: 'DELETE' })
export const testConnector = (connectorId) =>
  request(`/connectors/${connectorId}/test`, { method: 'POST' })
export const rotateConnectorSecret = (connectorId) =>
  request(`/connectors/${connectorId}/rotate-secret`, { method: 'POST' })

// ── connector bindings (per channel) ──────────────────────────────────────

export const listChannelConnectors = (channelId) => request(`/channels/${channelId}/connectors`)
export const bindConnector = (channelId, connectorId, { replace = false } = {}) =>
  request(`/channels/${channelId}/connectors`, {
    method: 'POST',
    body: JSON.stringify({ connector_id: connectorId, replace }),
  })
export const unbindConnector = (channelId, connectorId) =>
  request(`/channels/${channelId}/connectors/${connectorId}`, { method: 'DELETE' })
