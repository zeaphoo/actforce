/**
 * Single page-wide WebSocket connection to `/stream` (contracts §3.14).
 *
 * Channels are subscribed with per-channel cursor/seq tracking. A `gap` frame
 * or socket reconnect triggers listeners' `onGap`/`onResync` callbacks so the
 * thread store can re-fetch its REST snapshot before resubscribing. The
 * channel-specific stream modules under `lib/stream/` are untouched.
 */

const PROTOCOL_VERSION = 1

let socket = null
let socketStatus = 'idle'
let protocolReady = false
let reconnectAttempt = 0
let reconnectTimer = null
let nextSubId = 1
let closing = false

/** channel -> { channel, id, cursor, lastSeq, connectedOnce, listeners:Set } */
const channels = new Map()

function streamUrl() {
  if (typeof window === 'undefined' || !window.location) return ''
  const scheme = window.location.protocol === 'https:' ? 'wss' : 'ws'
  return `${scheme}://${window.location.host}/stream`
}

function send(frame) {
  if (!socket || socket.readyState !== 1) return false
  try {
    socket.send(JSON.stringify(frame))
    return true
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

function sendSub(entry, cursor) {
  entry.id = nextSubId++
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
          notify(entry, 'onSubOk', frame)
          break
        }
      }
      break
    }
    case 'sub_err': {
      for (const entry of channels.values()) {
        if (entry.id === frame.id) {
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
      const entry = channels.get(frame.channel)
      if (entry) void handleGap(entry, frame)
      break
    }
    case 'ping':
      send({ op: 'pong' })
      break
    case 'pong':
      break
    default:
      break
  }
}

function scheduleReconnect() {
  if (closing || reconnectTimer) return
  const delay = Math.min(10_000, 500 * 2 ** reconnectAttempt) + Math.random() * 250
  reconnectAttempt += 1
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null
    connect()
  }, delay)
}

function connect() {
  if (typeof WebSocket === 'undefined') return
  if (socket && (socket.readyState === 0 || socket.readyState === 1)) return
  if (!streamUrl()) return
  closing = false
  protocolReady = false
  setStatus('connecting')
  let ws
  try {
    ws = new WebSocket(streamUrl())
  } catch {
    setStatus('closed')
    scheduleReconnect()
    return
  }
  socket = ws

  ws.addEventListener('open', () => {
    if (socket !== ws) return
    send({ op: 'hello', protocol: PROTOCOL_VERSION })
  })
  ws.addEventListener('message', (event) => {
    if (socket !== ws) return
    try {
      handleFrame(JSON.parse(event.data))
    } catch {
      // Ignore malformed frames.
    }
  })
  ws.addEventListener('close', () => {
    if (socket !== ws) return
    socket = null
    protocolReady = false
    setStatus('closed')
    for (const entry of channels.values()) {
      entry.id = 0
      entry.cursor = null
      notify(entry, 'onDisconnected', { reason: 'closed' })
    }
    if (channels.size > 0) scheduleReconnect()
  })
  ws.addEventListener('error', () => {
    if (socket !== ws) return
    try {
      ws.close()
    } catch {
      // close handler runs reconnect
    }
  })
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

export function streamStatus() {
  return { status: socketStatus, ready: protocolReady, channels: channels.size }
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
  if (socket) {
    try {
      socket.close()
    } catch {
      // ignore
    }
    socket = null
  }
  protocolReady = false
  socketStatus = 'idle'
}
