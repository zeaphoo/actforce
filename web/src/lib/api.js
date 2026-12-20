/**
 * Single-user HTTP API client for sessions, agent commands, artifacts and
 * session files. None of these routes require an identity header or JWT.
 */

import { getAuthHeaders } from './auth'

async function parseBody(response) {
  const text = await response.text()
  if (!text) return null
  try {
    return JSON.parse(text)
  } catch {
    return { message: text }
  }
}

function apiError(response, body, fallback) {
  const message = body?.message || body?.detail || body?.error || fallback || `HTTP ${response.status}`
  const error = new Error(message)
  error.status = response.status
  error.code = body?.code
  error.details = body?.details
  error.body = body
  return error
}

export async function apiRequest(path, options = {}) {
  const { headers, body, ...rest } = options
  const isForm = typeof FormData !== 'undefined' && body instanceof FormData
  const response = await fetch(path, {
    ...rest,
    headers: {
      ...(body && !isForm ? { 'Content-Type': 'application/json' } : {}),
      ...(headers || {}),
    },
    ...(body && !isForm && typeof body !== 'string' ? { body: JSON.stringify(body) } : { body }),
  })
  const data = await parseBody(response)
  if (!response.ok) throw apiError(response, data)
  return data
}

// ── Sessions ────────────────────────────────────────────────────────────────

export async function getSessions(params = {}) {
  const query = new URLSearchParams()
  if (params.details === false) query.set('details', '0')
  else query.set('details', '1')
  if (params.summary !== undefined) query.set('summary', String(params.summary))
  const suffix = query.toString()
  return apiRequest(`/api/sessions${suffix ? `?${suffix}` : ''}`)
}

export async function getSession(sessionId, params = {}) {
  if (!sessionId) throw new Error('sessionId is required')
  const query = new URLSearchParams()
  if (params.tail !== undefined) query.set('tail', String(params.tail))
  if (params.before) query.set('before', String(params.before))
  if (params.tree) query.set('tree', params.tree)
  if (params.deferThinking !== undefined) {
    query.set('deferThinking', params.deferThinking ? '1' : '0')
  }
  if (params.deferMedia !== undefined) {
    query.set('deferMedia', params.deferMedia ? '1' : '0')
  }
  const suffix = query.toString()
  return apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}${suffix ? `?${suffix}` : ''}`)
}

export async function getSessionContext(sessionId, params = {}) {
  const query = new URLSearchParams()
  if (params.leafId) query.set('leafId', params.leafId)
  if (params.tail !== undefined) query.set('tail', String(params.tail))
  if (params.before) query.set('before', params.before)
  if (params.deferThinking !== undefined) {
    query.set('deferThinking', params.deferThinking ? '1' : '0')
  }
  if (params.deferMedia !== undefined) {
    query.set('deferMedia', params.deferMedia ? '1' : '0')
  }
  const suffix = query.toString()
  return apiRequest(
    `/api/sessions/${encodeURIComponent(sessionId)}/context${suffix ? `?${suffix}` : ''}`,
  )
}

export async function getSessionEntries(sessionId, params = {}) {
  const query = new URLSearchParams()
  if (params.after) query.set('after', params.after)
  if (params.limit !== undefined) query.set('limit', String(params.limit))
  if (params.previewChars !== undefined) query.set('previewChars', String(params.previewChars))
  const suffix = query.toString()
  return apiRequest(
    `/api/sessions/${encodeURIComponent(sessionId)}/entries${suffix ? `?${suffix}` : ''}`,
  )
}

export async function renameSession(sessionId, name) {
  return apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}`, {
    method: 'PATCH',
    body: { name },
  })
}

export async function deleteSession(sessionId) {
  return apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}`, {
    method: 'DELETE',
  })
}

export async function getSessionCheckpoints(sessionId) {
  return apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}/checkpoints`)
}

export const checkpoints = getSessionCheckpoints

export async function getSessionArtifacts(sessionId, leafId = null) {
  const query = new URLSearchParams()
  if (leafId) query.set('leafId', leafId)
  const suffix = query.toString()
  return apiRequest(
    `/api/sessions/${encodeURIComponent(sessionId)}/artifacts${suffix ? `?${suffix}` : ''}`,
  )
}

/** Return the merged artifact array (same shape as agent/artifacts.js). */
export async function loadSessionArtifacts(sessionId, leafId = null) {
  const data = await getSessionArtifacts(sessionId, leafId)
  return Array.isArray(data?.artifacts) ? data.artifacts : []
}

// ── Agent ───────────────────────────────────────────────────────────────────

export async function createSession(payload = {}) {
  return apiRequest('/api/agent/new', {
    method: 'POST',
    body: payload,
  })
}

export async function sendAgentCommand(sessionId, command) {
  if (!sessionId) throw new Error('sessionId is required')
  return apiRequest(`/api/agent/${encodeURIComponent(sessionId)}/command`, {
    method: 'POST',
    body: command,
  })
}

export async function getAgentRunning() {
  return apiRequest('/api/agent/running')
}

// ── Session files / uploads ────────────────────────────────────────────────

export async function uploadSessionFiles(sessionId, files) {
  if (!sessionId) throw new Error('sessionId is required')
  const list = Array.isArray(files) ? files : [files]
  const uploaded = []
  for (const item of list) {
    const file = item?.file || item
    if (!file) continue
    const formData = new FormData()
    formData.append('file', file, item?.name || file.name)
    formData.append('session_id', sessionId)
    const result = await apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}/files`, {
      method: 'POST',
      body: formData,
    })
    uploaded.push(result)
  }
  return uploaded
}

// ── Legacy wrappers kept for older imports ─────────────────────────────────

export async function updateConversationTitle(threadId, title) {
  return renameSession(threadId, title)
}

export async function updateConversationModel(threadId, llmModelId) {
  const result = await sendAgentCommand(threadId, {
    type: 'setModel',
    llm_model_id: llmModelId,
  })
  return {
    llm_model_id: llmModelId,
    effective_model_name: result?.data?.model?.name || null,
  }
}

export async function updateConversationCwd(threadId, cwd) {
  // cwd is fixed in the session header after creation; retained only for
  // callers that need the selected path echoed back for new drafts.
  return { id: threadId, cwd: cwd || null }
}

// 检查推理引擎健康状态
export async function getInferenceHealth() {
  const response = await fetch('/api/inference/health', {
    headers: getAuthHeaders(),
  })
  if (!response.ok) {
    throw new Error(`Failed to check inference health: ${response.status}`)
  }
  return await response.json()
}
