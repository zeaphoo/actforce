import { authorizedFetch } from '../auth'

const BASE = '/api'

async function request(path, options = {}) {
  const isForm = typeof FormData !== 'undefined' && options.body instanceof FormData
  const response = await authorizedFetch(`${BASE}${path}`, {
    ...options,
    headers: {
      ...(options.body && !isForm ? { 'Content-Type': 'application/json' } : {}),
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
    const error = new Error(body?.message || body?.detail || `HTTP ${response.status}`)
    error.code = body?.code
    error.status = response.status
    error.body = body
    throw error
  }
  return body
}

export const listChannels = () => request('/channels')
export const listKinds = () => request('/channel-kinds')
export const listIdentities = () => request('/channels/identities')
export const createChannel = (payload) =>
  request('/channels', { method: 'POST', body: JSON.stringify(payload) })
export const updateChannel = (channelId, payload) =>
  request(`/channels/${channelId}`, { method: 'PATCH', body: JSON.stringify(payload) })
export const patchChannelSettings = (channelId, patch) =>
  request(`/channels/${channelId}/settings`, { method: 'PATCH', body: JSON.stringify(patch) })
export const patchChannelAgent = (channelId, patch) =>
  request(`/channels/${channelId}/agent`, { method: 'PATCH', body: JSON.stringify(patch) })
export const patchChannelAppearance = (channelId, patch) =>
  request(`/channels/${channelId}/appearance`, { method: 'PATCH', body: JSON.stringify(patch) })

export const listThreads = (channelId, { includeArchived = false } = {}) =>
  request(
    `/channels/${channelId}/threads?include_archived=${includeArchived ? 1 : 0}&limit=100`,
  )
export const createThread = (channelId, payload) =>
  request(`/channels/${channelId}/threads`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
export const createThreadFromMessage = (channelId, messageId, payload = {}) =>
  request(`/channels/${channelId}/messages/${messageId}/thread`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
export const updateThread = (threadId, payload) =>
  request(`/threads/${threadId}`, { method: 'PATCH', body: JSON.stringify(payload) })
export const deleteThread = (threadId) =>
  request(`/threads/${threadId}`, { method: 'DELETE' })

function messageQuery({ before, after, limit = 50 } = {}) {
  const params = new URLSearchParams({ limit: String(limit) })
  if (before) params.set('before', before)
  if (after) params.set('after', after)
  return params.toString()
}

export const listChannelMessages = (channelId, query) =>
  request(`/channels/${channelId}/messages?${messageQuery(query)}`)
export const listThreadMessages = (threadId, query) =>
  request(`/threads/${threadId}/messages?${messageQuery(query)}`)

export const sendChannelMessage = (channelId, payload) =>
  request(`/channels/${channelId}/messages`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })
export const sendThreadMessage = (threadId, payload) =>
  request(`/threads/${threadId}/messages`, {
    method: 'POST',
    body: JSON.stringify(payload),
  })

export const listUnread = () => request('/channels/unread')

export const markChannelRead = (channelId, lastMessageId) =>
  request(`/channels/${channelId}/read`, {
    method: 'POST',
    body: JSON.stringify(lastMessageId ? { last_message_id: lastMessageId } : {}),
  })

export const markThreadRead = (threadId, lastMessageId) =>
  request(`/threads/${threadId}/read`, {
    method: 'POST',
    body: JSON.stringify(lastMessageId ? { last_message_id: lastMessageId } : {}),
  })

export const syncEvents = (since, limit = 500) =>
  request(`/channels/sync?since=${since}&limit=${limit}`)

// ── work channels ────────────────────────────────────────────────────────

export const getWork = (channelId) => request(`/channels/${channelId}/work`)
export const patchWork = (channelId, payload) =>
  request(`/channels/${channelId}/work`, {
    method: 'PATCH',
    body: JSON.stringify(payload),
  })
export const startWork = (channelId) =>
  request(`/channels/${channelId}/work/start`, { method: 'POST' })
export const pauseWork = (channelId) =>
  request(`/channels/${channelId}/work/pause`, { method: 'POST' })
export const resumeWork = (channelId) =>
  request(`/channels/${channelId}/work/resume`, { method: 'POST' })
export const stopWork = (channelId) =>
  request(`/channels/${channelId}/work/stop`, { method: 'POST' })

export const uploadChannelAttachment = (channelId, file) => {
  const form = new FormData()
  form.append('file', file, file?.name || 'file')
  return request(`/channels/${channelId}/attachments`, {
    method: 'POST',
    body: form,
  })
}

export const listParticipants = (channelId) =>
  request(`/channels/${channelId}/participants`)
export const addParticipant = (channelId, identityId) =>
  request(`/channels/${channelId}/participants`, {
    method: 'POST',
    body: JSON.stringify({ identity_id: identityId }),
  })
export const removeParticipant = (channelId, identityId) =>
  request(
    `/channels/${channelId}/participants/${encodeURIComponent(identityId)}`,
    { method: 'DELETE' },
  )

export const getWorkThreadSession = (channelId, threadId) =>
  request(`/channels/${channelId}/work/threads/${threadId}/session`)
