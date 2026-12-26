/**
 * Single page-wide WebSocket connection to `/stream` (contracts §3.14).
 *
 * Channels are subscribed with per-channel cursor/seq tracking. A `gap` frame
 * or socket reconnect triggers listeners' `onGap`/`onResync` callbacks so the
 * thread store can re-fetch its REST snapshot before resubscribing. The
 * channel-specific stream modules under `lib/stream/` are untouched.
 */

import { getStoredIdentity } from '../auth.js'
import { createSharedStream } from './shared-stream.js'
import {
  MAX_RECENT_EVENTS,
  MAX_RECENT_GAPS,
  appendRecentEvent,
  appendRecentGap,
  normalizeConnectionSnapshot,
  summarizeStreamEvent,
} from './connection-diagnostics.js'

const PROTOCOL_VERSION = 1

let stream = null
let socket = null
let socketStatus = 'idle'
let protocolReady = false
let transportOpen = false
let reconnectAttempt = 0
let reconnectCount = 0
let reconnectTimer = null
let nextSubId = 1
let nextCommandId = 1
let closing = false

export class BusUnavailable extends Error {
  constructor(message = 'The stream bus is not available') {
    super(message)
    this.name = 'BusUnavailable'
  }
}

/** requestId -> { resolve, reject, timer } for WebSocket agent commands. */
const pendingCommands = new Map()

/** channel -> { channel, id, cursor, lastSeq, connectedOnce, subscribed, waiters, listeners:Set } */
const channels = new Map()
/** Bounded, redacted diagnostics for the debug panel (read-only). */
let recentEvents = []
let recentGaps = []

function snapshotStatus() {
  if (closing) return 'closed'
  if (socketStatus === 'idle') return 'closed'
  if (reconnectTimer && socketStatus !== 'open') return 'reconnecting'
  if (socketStatus === 'connecting' || socketStatus === 'open' || socketStatus === 'reconnecting') {
    return socketStatus
  }
  return 'closed'
}

function currentSharedMode() {
  const role = stream?.status?.().role
  if (role === 'leader' || role === 'follower' || role === 'direct' || role === 'pending' || role === 'worker') {
    return role
  }
  return 'none'
}

function recordEvent(frame) {
  recentEvents = appendRecentEvent(
    recentEvents,
    summarizeStreamEvent(frame),
    MAX_RECENT_EVENTS,
  )
}

function recordGap(entry) {
  recentGaps = appendRecentGap(
    recentGaps,
    { time: Date.now(), ...entry },
    MAX_RECENT_GAPS,
  )
}

function streamUrl() {
  if (typeof window === 'undefined' || !window.location) return ''
  const scheme = window.location.protocol === 'https:' ? 'wss' : 'ws'
  const base = `${scheme}://${window.location.host}/stream`
  let identityId = ''
  try {
    identityId = getStoredIdentity() || ''
  } catch {
    identityId = ''
  }
  if (!identityId) return base
  return `${base}?identity_id=${encodeURIComponent(identityId)}`
}

function ensureStream() {
  if (stream) return stream
  stream = createSharedStream({
    url: streamUrl,
    onOpen: handleTransportOpen,
    onMessage: handleTransportMessage,
    onClose: handleTransportClose,
    onError: handleTransportError,
  })
  return stream
}

function handleTransportOpen() {
  if (closing) return
  transportOpen = true
  if (!socket) socket = ensureStream()
  send({ op: 'hello', protocol: PROTOCOL_VERSION })
}

function handleTransportMessage(data) {
  if (closing) return
  try {
    handleFrame(JSON.parse(data))
  } catch {
    // Ignore malformed frames.
  }
}

function handleTransportClose() {
  if (closing) return
  transportOpen = false
  socket = null
  protocolReady = false
  setStatus('closed')
  for (const entry of channels.values()) {
    entry.id = 0
    entry.cursor = null
    entry.subscribed = false
    settleWaiters(entry, false)
    notify(entry, 'onDisconnected', { reason: 'closed' })
  }
  rejectPendingCommands('The stream bus connection closed')
  if (channels.size > 0) scheduleReconnect()
}

function handleTransportError() {
  // The shared transport handles closing the underlying socket; the close
  // callback drives reconnect/resync.
}

function send(frame) {
  if (!socket || !transportOpen || !stream) return false
  try {
    return stream.send(JSON.stringify(frame)) !== false
  } catch {
    return false
  }
}

function setStatus(next) {
  socketStatus = next
  for (const entry of channels.values()) {
    for (const listener of entry.listeners) {
      try {
        listener.onStatus?.(next)
      } catch {
        // A listener error must not break the shared socket.
      }
    }
  }
}

function notify(entry, method, ...args) {
  const callbacks = []
  for (const listener of entry.listeners) {
    if (typeof listener[method] === 'function') {
      try {
        callbacks.push(Promise.resolve(listener[method](...args)))
      } catch {
        // ignore listener failures
      }
    }
  }
  return Promise.allSettled(callbacks)
}

function settleWaiters(entry, ok) {
  const waiters = entry.waiters || []
  entry.waiters = []
  for (const waiter of waiters) {
    try {
      waiter(ok)
    } catch {
      // ignore waiter failures
    }
  }
}

function rejectPendingCommands(message) {
  for (const [id, pending] of [...pendingCommands.entries()]) {
    pendingCommands.delete(id)
    if (pending.timer) clearTimeout(pending.timer)
    const error = new Error(message)
    error.code = 'bus_error'
    error.status = 0
    pending.reject(error)
  }
}

function sendSub(entry, cursor) {
  entry.id = nextSubId++
  entry.subscribed = false
  send({
    op: 'sub',
    id: entry.id,
    channel: entry.channel,
    ...(cursor !== null && cursor !== undefined ? { cursor } : { cursor: null }),
  })
}

async function resubscribeAll() {
  const entries = [...channels.values()]
  await Promise.all(
    entries.map(async (entry) => {
      if (entry.connectedOnce) {
        // Reconnect/server restart: sequence numbers are not durable. Ask the
        // page to refresh its snapshot from REST before subscribing live.
        entry.lastSeq = 0
        entry.cursor = null
        recordGap({ kind: 'resync', channel: entry.channel, reason: 'reconnect' })
        await notify(entry, 'onResync', { reason: 'reconnect' })
      } else {
        entry.connectedOnce = true
      }
      if (channels.get(entry.channel) !== entry) return
      sendSub(entry, entry.connectedOnce && entry.cursor === null ? null : entry.cursor)
    }),
  )
}

async function handleGap(entry, frame) {
  entry.cursor = null
  entry.lastSeq = 0
  // The server does not register a subscription on gap; refresh snapshot and
  // then resubscribe from live.
  await notify(entry, 'onGap', frame)
  if (channels.get(entry.channel) !== entry) return
  if (!protocolReady) return
  sendSub(entry, null)
}

function handleFrame(frame) {
  if (!frame || typeof frame !== 'object') return
  switch (frame.op) {
    case 'ready':
      protocolReady = true
      reconnectAttempt = 0
      setStatus('open')
      void resubscribeAll()
      break
    case 'sub_ok': {
      for (const entry of channels.values()) {
        if (entry.id === frame.id) {
          entry.subscribed = true
          settleWaiters(entry, true)
          notify(entry, 'onSubOk', frame)
          break
        }
      }
      break
    }
    case 'sub_err': {
      for (const entry of channels.values()) {
        if (entry.id === frame.id) {
          entry.subscribed = false
          settleWaiters(entry, false)
          notify(entry, 'onSubError', frame)
          break
        }
      }
      break
    }
    case 'ev': {
      const entry = channels.get(frame.channel)
      if (!entry) break
      const seq = Number(frame.seq || 0)
      if (seq) {
        if (entry.lastSeq && seq <= entry.lastSeq) return
        entry.lastSeq = seq
        entry.cursor = seq
      }
      recordEvent(frame)
      for (const listener of entry.listeners) {
        try {
          listener.onEvent?.(frame.data, seq)
        } catch (error) {
          console.error('agent stream listener failed', error)
        }
      }
      break
    }
    case 'gap': {
      recordGap({
        kind: 'gap',
        channel: frame.channel,
        reason: frame.reason,
        from: frame.from,
        to: frame.to,
      })
      const entry = channels.get(frame.channel)
      if (entry) void handleGap(entry, frame)
      break
    }
    case 'ping':
      send({ op: 'pong' })
      break
    case 'pong':
      break
    case 'cmd_result': {
      const pending = pendingCommands.get(frame.id)
      if (!pending) break
      pendingCommands.delete(frame.id)
      if (pending.timer) clearTimeout(pending.timer)
      pending.resolve({
        status: Number(frame.status ?? 500),
        body: frame.body,
      })
      break
    }
    default:
      break
  }
}

function scheduleReconnect() {
  if (closing || reconnectTimer) return
  const delay = Math.min(10_000, 500 * 2 ** reconnectAttempt) + Math.random() * 250
  reconnectAttempt += 1
  reconnectCount += 1
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null
    connect()
  }, delay)
}

function connect() {
  if (typeof WebSocket === 'undefined') return
  if (socket && (socketStatus === 'connecting' || socketStatus === 'open' || transportOpen)) return
  if (!streamUrl()) return
  closing = false
  protocolReady = false
  transportOpen = false
  setStatus('connecting')
  const shared = ensureStream()
  socket = shared
  try {
    shared.connect(streamUrl())
  } catch {
    socket = null
    transportOpen = false
    setStatus('closed')
    scheduleReconnect()
  }
}

function ensureChannel(channel, handler) {
  let entry = channels.get(channel)
  if (!entry) {
    entry = {
      channel,
      id: 0,
      cursor: handler?.cursor ?? null,
      lastSeq: 0,
      connectedOnce: false,
      subscribed: false,
      waiters: [],
      listeners: new Set(),
    }
    channels.set(channel, entry)
  }
  entry.listeners.add(handler)
  if (!socket) connect()
  else if (protocolReady && !entry.id) {
    entry.connectedOnce = true
    sendSub(entry, entry.cursor)
  }
  return entry
}

/**
 * Subscribe to one stream channel.
 * @param {string} channel `agent:<sessionId>` or `sessions:status`
 * @param {{cursor?: number|null, onEvent?: Function, onGap?: Function,
 *          onResync?: Function, onDisconnected?: Function, onStatus?: Function,
 *          onSubOk?: Function, onSubError?: Function}} handler
 */
export function subscribeChannel(channel, handler = {}) {
  if (!channel) return () => {}
  const entry = ensureChannel(channel, handler)
  return () => {
    entry.listeners.delete(handler)
    if (entry.listeners.size > 0) return
    if (channels.get(channel) === entry) channels.delete(channel)
    entry.subscribed = false
    settleWaiters(entry, false)
    if (entry.id && protocolReady) send({ op: 'unsub', id: entry.id })
  }
}

export function subscribeAgentChannel(sessionId, handler) {
  if (!sessionId) return () => {}
  return subscribeChannel(`agent:${sessionId}`, handler)
}

export function subscribeSessionStatus(handler) {
  return subscribeChannel('sessions:status', handler)
}

/**
 * Resolve once the server has acknowledged the channel subscription (the agent
 * event bridge is attached before `sub_ok`). Call before sending a prompt so
 * early stream events cannot be lost.
 */
export function waitForSubscription(channel, timeoutMs = 3000) {
  if (!channel) return Promise.resolve(false)
  const entry = channels.get(channel)
  if (!entry) return Promise.resolve(false)
  if (entry.subscribed) return Promise.resolve(true)
  return new Promise((resolve) => {
    let settled = false
    const finish = (ok) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      resolve(ok)
    }
    const waiter = (ok) => finish(Boolean(ok))
    entry.waiters = entry.waiters || []
    entry.waiters.push(waiter)
    const timer = setTimeout(() => {
      entry.waiters = (entry.waiters || []).filter((item) => item !== waiter)
      finish(false)
    }, timeoutMs)
  })
}

/** Whether the WebSocket is open and the server `ready` handshake completed. */
export function isAgentStreamReady() {
  return !closing && Boolean(socket && transportOpen && protocolReady)
}

/**
 * Send an agent command over the shared WebSocket and wait for `cmd_result`.
 * Callers should catch `BusUnavailable` to fall back to HTTP only when the
 * command was never sent (a timeout/close after sending must not be replayed
 * over HTTP or it could execute twice, e.g. a duplicate prompt).
 */
export function requestAgentCommand(sessionId, command, timeoutMs = 15_000) {
  if (!sessionId) return Promise.reject(new BusUnavailable('sessionId is required'))
  if (!isAgentStreamReady()) return Promise.reject(new BusUnavailable())
  const requestId = nextCommandId++
  return new Promise((resolve, reject) => {
    const timer = timeoutMs > 0
      ? setTimeout(() => {
          pendingCommands.delete(requestId)
          const error = new Error('The stream bus did not answer in time')
          error.code = 'bus_error'
          error.status = 0
          reject(error)
        }, timeoutMs)
      : null
    pendingCommands.set(requestId, { resolve, reject, timer })
    const sent = send({
      op: 'cmd',
      channel: `agent:${sessionId}`,
      payload: { ...(command || {}), requestId },
    })
    if (!sent) {
      pendingCommands.delete(requestId)
      if (timer) clearTimeout(timer)
      reject(new BusUnavailable())
    }
  })
}

export function streamStatus() {
  return {
    status: snapshotStatus(),
    ready: protocolReady,
    channels: channels.size,
    sharedMode: currentSharedMode(),
    reconnectCount,
  }
}

/**
 * Read-only diagnostics snapshot for the debug panel. Additive API: existing
 * subscription helpers and `streamStatus()` keep their previous contracts.
 */
export function connectionSnapshot() {
  const shared = stream?.status?.() || {}
  const channelMap = {}
  for (const [name, entry] of [...channels.entries()].sort(([left], [right]) =>
    left.localeCompare(right),
  )) {
    channelMap[name] = {
      channel: name,
      cursor: entry.cursor,
      lastSeq: entry.lastSeq,
      subscribed: entry.subscribed,
      connectedOnce: entry.connectedOnce,
    }
  }
  const now = Date.now()
  return normalizeConnectionSnapshot(
    {
      at: now,
      status: snapshotStatus(),
      ready: protocolReady,
      sharedMode: currentSharedMode(),
      reconnectCount,
      channels: channelMap,
      events: recentEvents,
      gaps: recentGaps,
      shared: {
        leaderId: shared.leaderId ?? null,
        tabId: shared.tabId ?? null,
      },
    },
    { now },
  )
}

export function closeStream() {
  closing = true
  if (reconnectTimer) {
    clearTimeout(reconnectTimer)
    reconnectTimer = null
  }
  for (const entry of channels.values()) {
    entry.id = 0
    entry.cursor = null
    entry.lastSeq = 0
    entry.connectedOnce = false
  }
  transportOpen = false
  socket = null
  rejectPendingCommands('The stream bus connection closed')
  if (stream) {
    const shared = stream
    stream = null
    try {
      shared.close()
    } catch {
      // ignore
    }
  }
  protocolReady = false
  socketStatus = 'idle'
  reconnectAttempt = 0
}
