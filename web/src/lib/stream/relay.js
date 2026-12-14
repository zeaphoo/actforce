/**
 * Multiplexing relay: owns the single `/api/channels/ws` socket and fans events
 * out to tabs.
 *
 * The same module runs in three places (see `bus.js`): inside a SharedWorker,
 * inside a leader tab elected by Web Locks, and inside a lone page. It therefore
 * must not touch the DOM, `localStorage` or React — only `setTimeout`, `WebSocket`
 * (provided by the transport) and the `toTab` callback.
 *
 * A "tab" is an opaque id. The transport decides how to reach it: a MessagePort
 * inside the worker, a BroadcastChannel peer in the leader tab, or a direct
 * callback in a lone page.
 */

const PROTOCOL_VERSION = 1
const MAX_QUEUE = 64

/**
 * @typedef {Object} RelayStatus
 * @property {'idle'|'connecting'|'open'|'closed'} status
 * @property {number} seq
 * @property {number} sockets
 */

export function createRelay(transport, options) {
  const toTab = options.toTab
  const retryDelay =
    options.retryDelayMs || ((attempt) => Math.min(30_000, 1000 * 2 ** attempt) + Math.random() * 500)
  const schedule = options.setTimeout || ((handler, ms) => setTimeout(handler, ms))
  const cancel = options.clearTimeout || ((timer) => clearTimeout(timer))

  /** tabId -> { channels: Set|null, threads: Set|null } ; null means "all" */
  const tabs = new Map()
  /** queued client messages while the socket is not ready */
  let queue = []
  let socket = null
  let status = 'idle'
  let attempt = 0
  let retryTimer = null
  let seq = 0
  let identityId = ''
  let initialSince = null
  let ready = false
  let disposed = false

  function broadcast(message) {
    for (const tabId of tabs.keys()) {
      try {
        toTab(tabId, message)
      } catch {
        // A dead port must not break fan-out to the other tabs.
      }
    }
  }

  function setStatus(next) {
    if (status === next) return
    status = next
    broadcast({ type: 'status', state: status, seq })
  }

  function snapshot() {
    return {
      status,
      seq,
      sockets: socket ? 1 : 0,
      tabs: [...tabs.keys()].map((tabId) => {
        const entry = tabs.get(tabId)
        return {
          tab: tabId,
          channels: entry?.channels ? [...entry.channels] : null,
          threads: entry?.threads ? [...entry.threads] : null,
        }
      }),
    }
  }

  function sendRaw(message) {
    if (!socket) return false
    try {
      socket.send(JSON.stringify(message))
      return true
    } catch {
      return false
    }
  }

  function flushQueue() {
    if (!socket || !ready) return
    const pending = queue
    queue = []
    for (const message of pending) sendRaw(message)
  }

  function enqueue(message) {
    if (!socket || !ready) {
      queue.push(message)
      if (queue.length > MAX_QUEUE) queue.shift()
      return
    }
    sendRaw(message)
  }

  /** Union of every tab's filter. `null` wins: it means "everything". */
  function union(key) {
    let all = false
    const set = new Set()
    for (const entry of tabs.values()) {
      const value = entry?.[key]
      if (value === null) {
        all = true
        break
      }
      for (const id of value) set.add(id)
    }
    return all ? null : set
  }

  function pushSubscribe() {
    const channels = union('channels')
    const threads = union('threads')
    if (channels === null && threads === null) {
      // Bare subscribe is the protocol's "everything".
      enqueue({ type: 'subscribe' })
      return
    }
    enqueue({
      type: 'subscribe',
      channel_ids: channels ? [...channels] : [],
      thread_ids: threads ? [...threads] : [],
    })
  }

  function handleFrame(frame) {
    if (!frame || typeof frame !== 'object') return
    const type = String(frame.type || '')

    if (type === 'ready') {
      ready = true
      attempt = 0
      seq = Number(frame.seq || 0)
      setStatus('open')
      broadcast({ type: 'ready', seq })
      flushQueue()
      return
    }

    if (type === 'sync.required') {
      const next = Number(frame.seq || 0)
      if (next > seq) seq = next
      broadcast({ type: 'resync', reason: String(frame.reason || 'lagging'), seq })
      return
    }

    if (type === 'pong') {
      broadcast({ type: 'pong' })
      return
    }

    if (type === 'error') {
      broadcast({ type: 'error', code: frame.code, message: frame.message })
      return
    }

    // Durable events carry a workspace seq; ephemeral ones (typing) do not.
    const eventSeq = Number(frame.seq || 0)
    if (eventSeq) {
      if (eventSeq <= seq) return // duplicate after a sync or replay
      seq = eventSeq
    }
    broadcast({ type: 'event', event: frame })
  }

  function connect() {
    if (disposed) return
    if (!identityId) return
    setStatus('connecting')
    try {
      socket = transport.connect({
        identityId,
        // Reconnect always asks for the gap; the first connect is decided by
        // the page (omitted `since` = live only, see docs/channels.md).
        since: seq || initialSince || null,
        onOpen() {
          const since = seq || initialSince || null
          sendRaw({
            v: PROTOCOL_VERSION,
            type: 'hello',
            identity_id: identityId,
            device_id: 'web',
            ...(since ? { since } : {}),
          })
        },
        onText(text) {
          try {
            handleFrame(JSON.parse(text))
          } catch {
            // Ignore malformed frames rather than killing the connection.
          }
        },
        onClose() {
          socket = null
          ready = false
          setStatus('closed')
          if (disposed) return
          attempt += 1
          retryTimer = schedule(() => {
            retryTimer = null
            connect()
          }, retryDelay(attempt))
        },
      })
    } catch {
      socket = null
      setStatus('closed')
      attempt += 1
      retryTimer = schedule(connect, retryDelay(attempt))
    }
  }

  function fromTab(tabId, message) {
    if (!message || typeof message !== 'object') return
    const type = String(message.type || '')

    if (type === 'hello') {
      const requestedIdentity = String(message.identity_id || '')
      if (requestedIdentity) identityId = requestedIdentity
      if (!seq && Number.isFinite(message.since) && message.since > 0) {
        initialSince = Number(message.since)
      }
      if (!tabs.has(tabId)) {
        tabs.set(tabId, { channels: null, threads: null })
      }
      if (!socket) connect()
      else if (ready) toTab(tabId, { type: 'ready', seq })
      return
    }

    if (!tabs.has(tabId)) tabs.set(tabId, { channels: null, threads: null })
    const entry = tabs.get(tabId)

    if (type === 'subscribe') {
      if (Array.isArray(message.channel_ids)) {
        entry.channels = message.channel_ids.length ? new Set(message.channel_ids) : null
      }
      if (Array.isArray(message.thread_ids)) {
        entry.threads = message.thread_ids.length ? new Set(message.thread_ids) : null
      }
      if (!Array.isArray(message.channel_ids) && !Array.isArray(message.thread_ids)) {
        entry.channels = null
        entry.threads = null
      }
      pushSubscribe()
      return
    }

    if (type === 'unsubscribe') {
      if (Array.isArray(message.channel_ids) && entry.channels) {
        for (const id of message.channel_ids) entry.channels.delete(id)
        if (!entry.channels.size) entry.channels = new Set()
      }
      if (Array.isArray(message.thread_ids) && entry.threads) {
        for (const id of message.thread_ids) entry.threads.delete(id)
        if (!entry.threads.size) entry.threads = new Set()
      }
      pushSubscribe()
      return
    }

    if (type === 'typing' || type === 'ping') {
      enqueue(message)
    }
  }

  function tabGone(tabId) {
    if (!tabs.delete(tabId)) return
    if (tabs.size) pushSubscribe()
  }

  function dispose() {
    disposed = true
    if (retryTimer) cancel(retryTimer)
    retryTimer = null
    try {
      socket?.close()
    } catch {
      /* ignore */
    }
    socket = null
    tabs.clear()
    setStatus('closed')
  }

  return { connect, fromTab, tabGone, dispose, snapshot }
}

/**
 * Minimal transport over the channels WebSocket. Reconnect is the relay's job:
 * it calls `connect()` again with a fresh `since`.
 */
export function webSocketTransport() {
  return {
    connect({ identityId, onOpen, onText, onClose }) {
      const scheme = location.protocol === 'https:' ? 'wss' : 'ws'
      // `since` travels in the hello frame, not the URL: the server reads the
      // cursor from the handshake body.
      const query = new URLSearchParams({ identity_id: identityId })
      const socket = new WebSocket(`${scheme}://${location.host}/api/channels/ws?${query}`)
      let closed = false

      socket.addEventListener('open', () => onOpen())
      socket.addEventListener('message', (event) => onText(event.data))
      socket.addEventListener('close', () => {
        if (closed) return
        closed = true
        onClose()
      })
      socket.addEventListener('error', () => {
        if (closed) return
        closed = true
        onClose()
      })

      return {
        send(text) {
          if (socket.readyState === WebSocket.OPEN) socket.send(text)
        },
        close() {
          closed = true
          try {
            socket.close()
          } catch {
            /* ignore */
          }
        },
      }
    },
  }
}
