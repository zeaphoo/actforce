/**
 * Single-user HTTP API client for sessions, agent commands, artifacts and
 * session files. None of these routes require an identity header or JWT.
 */

import { getAuthHeaders } from './auth'
import {
  BusUnavailable,
  isAgentStreamReady,
  requestAgentCommand,
} from './agent/connection.js'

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

export async function searchSessions(query, options = {}) {
  const q = String(query ?? '').trim()
  if (!q) return { query: '', results: [], truncated: false }
  return apiRequest(`/api/sessions/search?q=${encodeURIComponent(q)}`, {
    signal: options.signal,
  })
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

export async function autoNameSession(sessionId, options = {}) {
  if (!sessionId) throw new Error('sessionId is required')
  const { dry, title } = options || {}
  const query = new URLSearchParams()
  if (dry) query.set('dry', '1')
  const suffix = query.toString()
  const body = {}
  if (dry !== undefined) body.dry = Boolean(dry)
  if (title !== undefined) body.title = title
  return apiRequest(
    `/api/sessions/${encodeURIComponent(sessionId)}/auto-name${suffix ? `?${suffix}` : ''}`,
    {
      method: 'POST',
      ...(Object.keys(body).length ? { body } : {}),
    },
  )
}

export async function deleteSession(sessionId) {
  return apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}`, {
    method: 'DELETE',
  })
}

export async function forkSession(sessionId, payload = {}) {
  if (!sessionId) throw new Error('sessionId is required')
  const { mode, entryId, title, cwd } = payload || {}
  return apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}/fork`, {
    method: 'POST',
    body: {
      ...(mode ? { mode } : {}),
      ...(entryId ? { entryId } : {}),
      ...(title ? { title } : {}),
      ...(cwd ? { cwd } : {}),
    },
  })
}

export async function setSessionLeaf(sessionId, leafId) {
  if (!sessionId) throw new Error('sessionId is required')
  return apiRequest(`/api/sessions/${encodeURIComponent(sessionId)}/leaf`, {
    method: 'POST',
    body: { leafId },
  })
}

export async function deleteSessions(ids) {
  const list = Array.isArray(ids) ? ids : [ids]
  return apiRequest('/api/sessions/delete', {
    method: 'POST',
    body: { ids: list.filter(Boolean).map(String) },
  })
}

export async function getSessionUiState() {
  return apiRequest('/api/sessions/ui-state')
}

export async function updateSessionUiState(payload) {
  return apiRequest('/api/sessions/ui-state', {
    method: 'POST',
    body: payload,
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

function agentCommandError(status, body, fallback) {
  const message = body?.message || body?.detail || body?.error || fallback || `HTTP ${status}`
  const error = new Error(message)
  error.status = status
  error.code = body?.code
  error.details = body?.details
  error.body = body
  return error
}

export async function sendAgentCommand(sessionId, command, options = {}) {
  if (!sessionId) throw new Error('sessionId is required')
  const type = command?.type
  const timeoutMs = options.timeoutMs ?? (
    type === 'prompt' || type === 'compact' ? 0 : 15_000
  )
  if (isAgentStreamReady()) {
    try {
      const reply = await requestAgentCommand(sessionId, command, timeoutMs)
      const body = reply?.body && typeof reply.body === 'object' ? reply.body : {}
      if (reply.status >= 400 || body.error) {
        throw agentCommandError(reply.status, body)
      }
      return body
    } catch (error) {
      if (!(error instanceof BusUnavailable)) throw error
      // No WebSocket available: fall through to HTTP without replaying a sent command.
    }
  }
  return apiRequest(`/api/agent/${encodeURIComponent(sessionId)}/command`, {
    method: 'POST',
    body: command,
  })
}

export async function getAgentBackends() {
  return apiRequest('/api/agent/backends', { cache: 'no-store' })
}

export async function getAgentRunning() {
  return apiRequest('/api/agent/running')
}

export async function getAgentDebug(options = {}) {
  return apiRequest('/api/agent/debug', {
    cache: 'no-store',
    signal: options.signal,
  })
}

export async function getAgentState(sessionId) {
  if (!sessionId) throw new Error('sessionId is required')
  return apiRequest(`/api/agent/${encodeURIComponent(sessionId)}/state`)
}

export async function getAgentSystemPrompt(sessionId) {
  if (!sessionId) throw new Error('sessionId is required')
  return apiRequest(`/api/agent/${encodeURIComponent(sessionId)}/system-prompt`)
}

export async function getAgentTools(sessionId) {
  return sendAgentCommand(sessionId, { type: 'getTools' })
}

// ── Subagent profiles / settings ────────────────────────────────────────────

export async function getSubagentProfiles() {
  return apiRequest('/api/agent/subagents/profiles')
}

export async function saveSubagentProfile(profile) {
  return apiRequest('/api/agent/subagents/profiles', {
    method: 'POST',
    body: profile,
  })
}

export async function validateSubagentProfile(profile) {
  return apiRequest('/api/agent/subagents/profiles/validate', {
    method: 'POST',
    body: profile,
  })
}

export async function deleteSubagentProfile(name) {
  return apiRequest(`/api/agent/subagents/profiles/${encodeURIComponent(name)}`, {
    method: 'DELETE',
  })
}

export async function setSubagentProfileEnabled(name, enabled) {
  return apiRequest(`/api/agent/subagents/profiles/${encodeURIComponent(name)}`, {
    method: 'PATCH',
    body: { enabled: Boolean(enabled) },
  })
}

export async function updateSubagentSettings(settings) {
  return apiRequest('/api/agent/subagents/settings', {
    method: 'POST',
    body: settings,
  })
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
