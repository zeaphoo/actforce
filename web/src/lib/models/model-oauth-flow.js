/**
 * OAuth stream event client/reducer for model providers (ActForce §D9).
 *
 * The server publishes flow events on the shared `/stream` channel
 * `auth:<flowId>` (initial auth/device event is replayed on subscribe). This
 * module merges events into local UI state, handles replies/cancel/timeout/
 * disconnect, and never persists tokens or account secrets to storage.
 */

import {
  cancelOAuth as defaultCancelOAuth,
  replyOAuth as defaultReplyOAuth,
  startOAuth as defaultStartOAuth,
} from '../llm.js'
import { subscribeChannel } from '../agent/connection.js'
import { isRecord, sanitizeSecretMessage } from './provider-endpoint.js'

export const OAUTH_FLOW_CHANNEL_PREFIX = 'auth:'
export const OAUTH_FLOW_TTL_MS = 10 * 60 * 1000
export const OAUTH_EVENT_TYPES = Object.freeze([
  'auth',
  'device_code',
  'prompt_request',
  'select_request',
  'progress',
  'success',
  'error',
  'cancelled',
])

const TERMINAL_STATUSES = new Set(['success', 'error', 'cancelled', 'timeout', 'disconnected'])
const MAX_SEEN_EVENTS = 100

export function oauthChannelForFlow(flowId) {
  return `${OAUTH_FLOW_CHANNEL_PREFIX}${flowId}`
}

function cleanString(value) {
  return typeof value === 'string' && value.trim() ? value.trim() : ''
}

function positiveNumber(value) {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null
}

export function createOAuthFlowState(first, second) {
  const options = typeof first === 'string'
    ? { ...(second || {}), flowId: first }
    : (first || {})
  const now = typeof options.now === 'number' ? options.now : Date.now()
  const ttlMs = options.ttlMs ?? options.timeoutMs ?? OAUTH_FLOW_TTL_MS
  const flowId = cleanString(options.flowId)
  return {
    flowId,
    channel: cleanString(options.channel) || (flowId ? oauthChannelForFlow(flowId) : ''),
    providerId: options.providerId ?? null,
    status: 'idle',
    authUrl: null,
    instructions: null,
    replyToken: null,
    deviceCode: null,
    prompt: null,
    select: null,
    progress: null,
    error: null,
    replyError: null,
    accountLabel: null,
    authMethod: null,
    lastSeq: 0,
    seenEvents: [],
    terminal: false,
    startedAt: now,
    updatedAt: now,
    expiresAt: ttlMs > 0 && Number.isFinite(ttlMs) ? now + ttlMs : null,
  }
}

function normalizeEnvelope(input, explicitSeq) {
  if (!input || typeof input !== 'object') return { event: null, seq: null }
  let event = input
  let seq = explicitSeq
  const rawType = cleanString(input.type).toLowerCase()
  const looksEnvelope = isRecord(input.data) && (
    input.op === 'ev'
    || rawType === 'ev'
    || !rawType
  )
  if (looksEnvelope && isRecord(input.data)) {
    event = input.data
    if (seq === null || seq === undefined) seq = input.seq
  } else if (seq === null || seq === undefined) {
    seq = input.seq
  }
  const numericSeq = typeof seq === 'number' && Number.isFinite(seq) && seq > 0 ? seq : null
  const type = cleanString(event.type).toLowerCase()
  if (!type) return { event: null, seq: numericSeq }
  return { event: { ...event, type }, seq: numericSeq }
}

function eventKey(event, seq) {
  if (seq !== null) return `seq:${seq}`
  const type = event.type
  if (type === 'auth') return `${type}:${cleanString(event.url)}:${cleanString(event.token)}`
  if (type === 'device_code') return `${type}:${cleanString(event.userCode ?? event.user_code)}`
  if (type === 'prompt_request' || type === 'select_request') {
    return `${type}:${cleanString(event.token)}:${cleanString(event.message)}`
  }
  if (type === 'progress') return `${type}:${cleanString(event.message)}`
  if (type === 'success') return `${type}:${cleanString(event.providerId ?? event.provider_id)}`
  if (type === 'error') return `${type}:${cleanString(event.message)}`
  return type
}

function sanitizeFlowMessage(message) {
  return sanitizeSecretMessage(message)
}

function normalizeDeviceCode(event, now) {
  const userCode = cleanString(event.userCode ?? event.user_code)
  const verificationUri = cleanString(event.verificationUri ?? event.verification_uri)
  const intervalSeconds = positiveNumber(event.intervalSeconds ?? event.interval_seconds)
  const expiresInSeconds = positiveNumber(event.expiresInSeconds ?? event.expires_in_seconds)
  if (!userCode && !verificationUri) return null
  return {
    userCode,
    verificationUri,
    intervalSeconds,
    expiresInSeconds,
    expiresAt: expiresInSeconds !== null ? now + expiresInSeconds * 1000 : null,
  }
}

function normalizeOptions(event) {
  return (Array.isArray(event.options) ? event.options : [])
    .filter((option) => option && typeof option === 'object')
    .map((option) => ({
      value: cleanString(option.value),
      label: cleanString(option.label) || cleanString(option.value),
    }))
    .filter((option) => option.value)
}

/**
 * Pure OAuth flow reducer. Accepts either a raw event object or a stream
 * envelope `{ op: "ev", seq, data }`; an explicit seq may also be passed.
 */
export function reduceOAuthFlowState(state, input, seqOrMeta, maybeMeta) {
  if (!state) state = createOAuthFlowState()
  let explicitSeq = null
  let meta = {}
  if (typeof seqOrMeta === 'number') {
    explicitSeq = seqOrMeta
  } else if (seqOrMeta && typeof seqOrMeta === 'object') {
    meta = seqOrMeta
  }
  if (maybeMeta && typeof maybeMeta === 'object') meta = { ...meta, ...maybeMeta }

  const { event, seq } = normalizeEnvelope(input, explicitSeq)
  if (!event) return state
  if (!OAUTH_EVENT_TYPES.includes(event.type)) return state
  if (seq !== null && seq <= (state.lastSeq || 0)) return state

  const now = typeof meta.now === 'number' ? meta.now : Date.now()
  const contentKey = eventKey(event, null)
  const keys = seq !== null ? [`seq:${seq}`, contentKey] : [contentKey]
  const seen = Array.isArray(state.seenEvents) ? state.seenEvents : []
  if (keys.some((key) => seen.includes(key))) return state
  if (state.terminal || TERMINAL_STATUSES.has(state.status)) return state

  const nextSeen = [...seen, ...keys].slice(-MAX_SEEN_EVENTS * 2)
  const base = {
    ...state,
    lastSeq: seq !== null ? Math.max(state.lastSeq || 0, seq) : (state.lastSeq || 0),
    seenEvents: nextSeen,
    updatedAt: now,
  }

  switch (event.type) {
    case 'auth':
      return {
        ...base,
        status: 'auth',
        authUrl: cleanString(event.url) || state.authUrl,
        instructions: cleanString(event.instructions) || state.instructions,
        replyToken: cleanString(event.token) || null,
        deviceCode: null,
        prompt: null,
        select: null,
        progress: null,
        error: null,
      }
    case 'device_code': {
      const deviceCode = normalizeDeviceCode(event, now)
      if (!deviceCode) return state
      return {
        ...base,
        status: 'device',
        deviceCode,
        prompt: null,
        select: null,
        replyToken: null,
        progress: null,
        error: null,
      }
    }
    case 'prompt_request':
      return {
        ...base,
        status: 'prompt',
        prompt: {
          token: cleanString(event.token),
          message: cleanString(event.message),
          placeholder: cleanString(event.placeholder) || null,
        },
        select: null,
        progress: null,
        error: null,
      }
    case 'select_request': {
      const options = normalizeOptions(event)
      return {
        ...base,
        status: 'select',
        select: {
          token: cleanString(event.token),
          message: cleanString(event.message),
          options,
        },
        prompt: null,
        progress: null,
        error: null,
      }
    }
    case 'progress':
      return {
        ...base,
        status: 'progress',
        progress: cleanString(event.message) || state.progress,
        prompt: null,
        select: null,
        replyToken: null,
        error: null,
      }
    case 'success':
      return {
        ...base,
        status: 'success',
        terminal: true,
        providerId: cleanString(event.providerId ?? event.provider_id) || state.providerId,
        authMethod: cleanString(event.authMethod ?? event.auth_method) || 'oauth',
        accountLabel: cleanString(event.accountLabel ?? event.account_label) || null,
        prompt: null,
        select: null,
        replyToken: null,
        progress: null,
        error: null,
      }
    case 'error':
      return {
        ...base,
        status: 'error',
        terminal: true,
        error: sanitizeFlowMessage(cleanString(event.message) || 'OAuth login failed'),
        prompt: null,
        select: null,
        replyToken: null,
        progress: null,
      }
    case 'cancelled':
      return {
        ...base,
        status: 'cancelled',
        terminal: true,
        prompt: null,
        select: null,
        replyToken: null,
        deviceCode: null,
        progress: null,
        error: null,
      }
    default:
      return state
  }
}

export const applyOAuthFlowEvent = reduceOAuthFlowState
export const applyOAuthEvent = reduceOAuthFlowState

export function markOAuthTimeout(state, now = Date.now()) {
  if (!state || state.terminal || TERMINAL_STATUSES.has(state.status)) return state
  return {
    ...state,
    status: 'timeout',
    terminal: true,
    error: 'OAuth login timed out',
    prompt: null,
    select: null,
    replyToken: null,
    updatedAt: now,
  }
}

export function markOAuthDisconnected(state, reason = 'disconnected', now = Date.now()) {
  if (!state || state.terminal || TERMINAL_STATUSES.has(state.status)) return state
  const text = reason === 'timeout'
    ? 'OAuth login timed out'
    : 'Connection lost while waiting for OAuth login'
  return {
    ...state,
    status: 'disconnected',
    terminal: true,
    error: text,
    prompt: null,
    select: null,
    replyToken: null,
    updatedAt: now,
  }
}

export function markOAuthSubscriptionError(state, frame, now = Date.now()) {
  if (!state || state.terminal || TERMINAL_STATUSES.has(state.status)) return state
  const message = cleanString(frame?.message)
    || cleanString(frame?.code)
    || 'OAuth subscription failed'
  return {
    ...state,
    status: 'error',
    terminal: true,
    error: sanitizeFlowMessage(message),
    prompt: null,
    select: null,
    replyToken: null,
    updatedAt: now,
  }
}

export function isOAuthFlowTerminal(state) {
  return Boolean(state && (state.terminal || TERMINAL_STATUSES.has(state.status)))
}

function defaultSubscribe(channel, handlers) {
  return subscribeChannel(channel, handlers)
}

/**
 * Create a live OAuth flow client. `subscribe` is injectable for tests; in the
 * browser it defaults to the existing shared `/stream` `subscribeChannel`.
 */
export function createOAuthFlowClient(options = {}) {
  const flowId = cleanString(options.flowId)
  const channel = cleanString(options.channel) || (flowId ? oauthChannelForFlow(flowId) : '')
  const providerId = cleanString(options.providerId) || null
  const now = typeof options.now === 'function' ? options.now : () => Date.now()
  const timeoutMs = options.timeoutMs ?? options.ttlMs ?? OAUTH_FLOW_TTL_MS
  const api = {
    startOAuth: options.startOAuth || options.api?.startOAuth || defaultStartOAuth,
    replyOAuth: options.replyOAuth || options.api?.replyOAuth || defaultReplyOAuth,
    cancelOAuth: options.cancelOAuth || options.api?.cancelOAuth || defaultCancelOAuth,
  }
  const subscribe = typeof options.subscribe === 'function'
    ? options.subscribe
    : defaultSubscribe
  const listeners = new Set()
  if (typeof options.onState === 'function') listeners.add(options.onState)

  let state = createOAuthFlowState({
    flowId,
    channel,
    providerId,
    now: now(),
    ttlMs: timeoutMs,
  })
  let unsubscribe = null
  let timer = null
  let stopped = false

  const emit = () => {
    for (const listener of [...listeners]) {
      try { listener(state) } catch {}
    }
  }

  const cleanup = () => {
    if (unsubscribe) {
      const fn = unsubscribe
      unsubscribe = null
      try { fn() } catch {}
    }
    if (timer) {
      clearTimeout(timer)
      timer = null
    }
  }

  const setState = (next) => {
    if (!next || next === state) return
    state = next
    emit()
    if (isOAuthFlowTerminal(state)) {
      cleanup()
      if (typeof options.onTerminal === 'function') {
        try { options.onTerminal(state) } catch {}
      }
    }
  }

  const handleIncoming = (input, seq) => {
    if (stopped) return state
    const next = reduceOAuthFlowState(state, input, seq, { now: now() })
    setState(next)
    return state
  }

  const client = {
    flowId,
    channel,
    getState: () => state,
    subscribe: (listener) => {
      if (typeof listener !== 'function') return () => {}
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    handleEvent: (event, seq) => handleIncoming(event, seq),
    start: () => {
      if (started) return client
      started = true
      stopped = false
      if (channel && typeof subscribe === 'function') {
        try {
          unsubscribe = subscribe(channel, {
            onEvent: (data, seq) => handleIncoming(data, seq),
            onDisconnected: (info) => setState(markOAuthDisconnected(state, info?.reason || 'closed', now())),
            onResync: () => {},
            onGap: () => {},
            onSubError: (frame) => setState(markOAuthSubscriptionError(state, frame, now())),
            onSubOk: () => {},
            onStatus: (status) => {
              if (status === 'closed' && !isOAuthFlowTerminal(state)) {
                setState(markOAuthDisconnected(state, 'closed', now()))
              }
            },
          }) || null
        } catch (error) {
          setState(markOAuthSubscriptionError(state, { message: error?.message || 'OAuth subscription failed' }, now()))
        }
      }
      if (timeoutMs > 0 && Number.isFinite(timeoutMs)) {
        timer = setTimeout(() => {
          timer = null
          setState(markOAuthTimeout(state, now()))
        }, timeoutMs)
      }
      return client
    },
    stop: () => {
      stopped = true
      cleanup()
    },
    unsubscribe: () => {
      stopped = true
      cleanup()
    },
    reply: async (payload) => {
      const body = typeof payload === 'string' ? { value: payload } : (payload || {})
      try {
        const response = await api.replyOAuth(flowId, body, {
          ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
          ...(options.signal ? { signal: options.signal } : {}),
        })
        if (state.replyError) setState({ ...state, replyError: null })
        return response
      } catch (error) {
        const message = sanitizeFlowMessage(error?.message || String(error))
        setState({ ...state, replyError: message })
        const wrapped = new Error(message)
        if (error && error.status !== undefined) wrapped.status = error.status
        if (error && error.code !== undefined) wrapped.code = error.code
        throw wrapped
      }
    },
    cancel: async () => {
      try {
        const response = await api.cancelOAuth(flowId, {
          ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
          ...(options.signal ? { signal: options.signal } : {}),
        })
        if (!isOAuthFlowTerminal(state)) {
          setState(reduceOAuthFlowState(state, { type: 'cancelled' }, { now: now() }))
        }
        return response
      } catch (error) {
        const message = sanitizeFlowMessage(error?.message || String(error))
        const wrapped = new Error(message)
        if (error && error.status !== undefined) wrapped.status = error.status
        throw wrapped
      }
    },
    timeout: () => {
      setState(markOAuthTimeout(state, now()))
      return state
    },
  }

  let started = false
  if (options.autoStart !== false) client.start()
  return client
}

/**
 * Start an OAuth flow via the API and subscribe to its `auth:<flowId>` channel.
 * Resolves to a live client after the start call returns flowId/channel.
 */
export async function startOAuthFlowClient(options = {}) {
  const providerId = cleanString(options.providerId)
  if (!providerId) throw new Error('providerId is required')
  const start = options.startOAuth || options.api?.startOAuth || defaultStartOAuth
  const started = await start(providerId, {
    ...(options.fetchImpl ? { fetchImpl: options.fetchImpl } : {}),
    ...(options.signal ? { signal: options.signal } : {}),
  })
  const flowId = cleanString(started?.flowId ?? started?.flow_id)
  if (!flowId) throw new Error('OAuth start did not return a flowId')
  const channel = cleanString(started?.channel) || oauthChannelForFlow(flowId)
  return createOAuthFlowClient({
    ...options,
    providerId,
    flowId,
    channel,
  })
}

export const startOAuthStream = startOAuthFlowClient
export const subscribeOAuthFlow = createOAuthFlowClient
