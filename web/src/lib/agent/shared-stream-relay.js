/**
 * Channel-level multiplexer shared by the SharedWorker, the Web Locks leader
 * tab, and the direct (single-page) fallback.
 *
 * Unlike a naive per-tab relay (which allocates one server subscription per
 * tab and breaks when two tabs unsubscribe the same channel), this keeps one
 * server subscription per channel and fans events out to every subscribed tab.
 * Subscription ids are rewritten to server ids and back to each tab's local id.
 */

const MAX_RING_EVENTS = 256
const MAX_QUEUED_FRAMES = 64

function parseFrame(raw) {
  if (raw && typeof raw === 'object') return raw
  if (typeof raw !== 'string') return null
  try {
    const parsed = JSON.parse(raw)
    return parsed && typeof parsed === 'object' ? parsed : null
  } catch {
    return null
  }
}

function stringifyFrame(frame) {
  if (typeof frame === 'string') return frame
  try {
    return JSON.stringify(frame)
  } catch {
    return null
  }
}

export function createStreamRelay(options = {}) {
  const WS = options.WebSocket
  const toTab = options.toTab
  const urlFn = typeof options.url === 'function' ? options.url : () => options.url
  const setTimer = options.setTimeout || ((fn, ms) => setTimeout(fn, ms))
  const clearTimer = options.clearTimeout || ((timer) => clearTimeout(timer))
  const retryDelay = options.retryDelayMs
    || ((attempt) => Math.min(30_000, 500 * 2 ** Math.max(0, attempt - 1)) + Math.random() * 250)

  /** Registered tabs, including tabs without any channel subscription. */
  const tabs = new Set()
  /** channel -> { channel, serverId, pending, tabs: Map<tabId, clientId>, cursor, ring, lastSeq, lastEventRaw } */
  const channels = new Map()
  /** serverId -> channel entry */
  const channelByServerId = new Map()
  /** tabId -> Map<clientId, channel> */
  const tabClientChannels = new Map()

  let socket = null
  let socketOpen = false
  let serverReady = false
  let lastReadyRaw = null
  let helloForwarded = false
  let attempts = 0
  let retryTimer = null
  let disposed = false
  let nextServerId = 1
  let nextCommandId = 1
  /** server cmd id -> { tabId, clientRequestId } */
  const commandOwners = new Map()
  const queue = []
  let queueDropped = 0

  function emitOpen() {
    try {
      options.onOpen?.()
    } catch (error) {
      console.error('stream relay open handler failed', error)
    }
  }

  function emitClose() {
    try {
      options.onClose?.()
    } catch (error) {
      console.error('stream relay close handler failed', error)
    }
  }

  function emitError(error) {
    try {
      options.onError?.(error)
    } catch {
      // ignore listener failure
    }
  }

  function writeRaw(raw) {
    if (raw === null) return false
    if (!socket || !socketOpen) {
      queue.push(raw)
      if (queue.length > MAX_QUEUED_FRAMES) {
        queue.shift()
        queueDropped += 1
      }
      return false
    }
    try {
      socket.send(raw)
      return true
    } catch {
      queue.push(raw)
      if (queue.length > MAX_QUEUED_FRAMES) {
        queue.shift()
        queueDropped += 1
      }
      return false
    }
  }

  function flushQueue() {
    if (!socket || !socketOpen) return
    let guard = queue.length
    while (queue.length > 0 && guard > 0) {
      guard -= 1
      const next = queue.shift()
      try {
        socket.send(next)
      } catch {
        queue.unshift(next)
        break
      }
    }
  }

  function releaseServerSubscriptions() {
    for (const entry of channels.values()) {
      entry.serverId = null
      entry.pending = false
    }
    channelByServerId.clear()
  }

  function clearTabMapsForChannel(entry) {
    for (const tabId of entry.tabs.keys()) {
      const map = tabClientChannels.get(tabId)
      if (!map) continue
      for (const [clientId, channel] of [...map.entries()]) {
        if (channel === entry.channel) map.delete(clientId)
      }
      if (map.size === 0) tabClientChannels.delete(tabId)
    }
  }

  function removeChannel(channel, sendUnsub = true) {
    const entry = channels.get(channel)
    if (!entry) return
    if (sendUnsub && entry.serverId !== null) {
      writeRaw(JSON.stringify({ op: 'unsub', id: entry.serverId }))
    }
    if (entry.serverId !== null) channelByServerId.delete(entry.serverId)
    clearTabMapsForChannel(entry)
    channels.delete(channel)
  }

  function lastChannelEvent(channel) {
    const entry = channels.get(channel)
    return entry?.lastEventRaw || null
  }

  function replayForTab(tabId, entry, clientId, cursor) {
    const ring = entry.ring || []
    if (cursor !== null && cursor !== undefined) {
      if (ring.length > 0 && cursor < ring[0].seq - 1) {
        // This tab's cursor is older than our bounded replay window. Ask it
        // to refresh its REST snapshot and resubscribe from live.
        toTab(tabId, JSON.stringify({
          op: 'gap',
          channel: entry.channel,
          from: ring[0].seq,
          to: ring[ring.length - 1].seq,
          reason: 'cursor_too_old',
        }))
        return false
      }
      toTab(tabId, JSON.stringify({ op: 'sub_ok', id: clientId, channel: entry.channel }))
      for (const item of ring) {
        if (item.seq > cursor) toTab(tabId, item.raw)
      }
      return true
    }
    toTab(tabId, JSON.stringify({ op: 'sub_ok', id: clientId, channel: entry.channel }))
    if (entry.channel === 'sessions:status' && entry.lastEventRaw) {
      toTab(tabId, entry.lastEventRaw)
    }
    return true
  }

  function subscribeTab(tabId, frame) {
    const channel = typeof frame.channel === 'string' ? frame.channel : ''
    if (!channel) return
    const clientId = frame.id
    const cursor = frame.cursor !== undefined && frame.cursor !== null
      ? Number(frame.cursor)
      : null
    registerTab(tabId)

    let entry = channels.get(channel)
    if (!entry) {
      entry = {
        channel,
        serverId: null,
        pending: false,
        tabs: new Map(),
        cursor: null,
        ring: [],
        lastSeq: 0,
        lastEventRaw: null,
      }
      channels.set(channel, entry)
    }

    let map = tabClientChannels.get(tabId)
    if (!map) {
      map = new Map()
      tabClientChannels.set(tabId, map)
    }
    // A tab resubscribing to the same channel replaces its old local id.
    for (const [oldId, oldChannel] of [...map.entries()]) {
      if (oldChannel === channel && oldId !== clientId && entry.tabs.get(tabId) === oldId) {
        map.delete(oldId)
      }
    }
    map.set(clientId, channel)
    entry.tabs.set(tabId, clientId)

    if (entry.serverId !== null) {
      // The server subscription already exists (or is pending). Share it and
      // synthesize this tab's ack, optionally replaying from its cursor.
      if (entry.pending) return
      if (cursor !== null && cursor !== undefined) {
        replayForTab(tabId, entry, clientId, cursor)
        return
      }
      toTab(tabId, JSON.stringify({ op: 'sub_ok', id: clientId, channel }))
      if (channel === 'sessions:status' && entry.lastEventRaw) {
        toTab(tabId, entry.lastEventRaw)
      }
      return
    }

    const serverId = nextServerId++
    entry.serverId = serverId
    entry.pending = true
    if (cursor !== null && cursor !== undefined) entry.cursor = cursor
    channelByServerId.set(serverId, entry)
    writeRaw(JSON.stringify({ op: 'sub', id: serverId, channel, cursor }))
  }

  function unsubscribeTab(tabId, clientId) {
    const map = tabClientChannels.get(tabId)
    if (!map) return
    const channel = map.get(clientId)
    if (!channel) return
    map.delete(clientId)
    if (map.size === 0) tabClientChannels.delete(tabId)
    const entry = channels.get(channel)
    if (!entry) return
    if (entry.tabs.get(tabId) === clientId) entry.tabs.delete(tabId)
    // If the same tab has another live clientId for this channel, keep it.
    const stillSubscribed = [...(tabClientChannels.get(tabId)?.values() || [])].includes(channel)
    if (stillSubscribed) return
    if (entry.tabs.size === 0) {
      removeChannel(channel, true)
    }
  }

  function registerTab(tabId) {
    if (!tabId) return
    tabs.add(tabId)
  }

  function unregisterTab(tabId) {
    if (!tabId) return
    tabs.delete(tabId)
    const map = tabClientChannels.get(tabId)
    if (map) {
      for (const channel of new Set(map.values())) {
        const entry = channels.get(channel)
        if (!entry) continue
        entry.tabs.delete(tabId)
        if (entry.tabs.size === 0) removeChannel(channel, true)
      }
    }
    tabClientChannels.delete(tabId)
    for (const [serverId, owner] of [...commandOwners.entries()]) {
      if (owner.tabId === tabId) commandOwners.delete(serverId)
    }
  }

  function serverFrame(raw) {
    const frame = parseFrame(raw)
    if (!frame) return
    switch (frame.op) {
      case 'ready':
        serverReady = true
        attempts = 0
        lastReadyRaw = raw
        for (const tabId of tabs) toTab(tabId, raw)
        break
      case 'sub_ok': {
        const entry = channelByServerId.get(Number(frame.id))
        if (!entry) return
        entry.pending = false
        for (const [tabId, clientId] of entry.tabs) {
          toTab(tabId, JSON.stringify({ ...frame, id: clientId, channel: entry.channel }))
        }
        break
      }
      case 'sub_err': {
        const serverId = Number(frame.id)
        const entry = channelByServerId.get(serverId)
        const channel = entry?.channel ?? String(frame.channel ?? '')
        if (entry) {
          for (const [tabId, clientId] of entry.tabs) {
            toTab(tabId, JSON.stringify({ ...frame, id: clientId, channel: entry.channel }))
          }
          channelByServerId.delete(serverId)
          clearTabMapsForChannel(entry)
          channels.delete(entry.channel)
        }
        break
      }
      case 'ev': {
        const channel = String(frame.channel ?? '')
        const entry = channels.get(channel)
        if (!entry) return
        const seq = Number(frame.seq || 0)
        if (seq > 0) {
          entry.lastSeq = Math.max(entry.lastSeq, seq)
          entry.cursor = seq
          entry.ring.push({ seq, raw })
          if (entry.ring.length > MAX_RING_EVENTS) entry.ring.shift()
        }
        entry.lastEventRaw = raw
        for (const tabId of entry.tabs.keys()) toTab(tabId, raw)
        break
      }
      case 'gap': {
        const channel = String(frame.channel ?? '')
        const entry = channels.get(channel)
        if (entry) {
          if (entry.serverId !== null) {
            channelByServerId.delete(entry.serverId)
            entry.serverId = null
          }
          entry.pending = false
          entry.cursor = null
          for (const tabId of entry.tabs.keys()) toTab(tabId, raw)
        }
        break
      }
      case 'ping':
        // The relay owns the socket heartbeat; tabs should not each answer it.
        writeRaw(JSON.stringify({ op: 'pong' }))
        break
      case 'pong':
        break
      case 'cmd_result': {
        const serverId = Number(frame.id)
        const owner = commandOwners.get(serverId)
        if (!owner) return
        commandOwners.delete(serverId)
        toTab(owner.tabId, JSON.stringify({ ...frame, id: owner.clientRequestId }))
        break
      }
      default:
        for (const tabId of tabs) toTab(tabId, raw)
        break
    }
  }

  function handleSocketClose() {
    if (!socket) return
    const previous = socket
    socket = null
    socketOpen = false
    serverReady = false
    lastReadyRaw = null
    helloForwarded = false
    releaseServerSubscriptions()
    commandOwners.clear()
    try {
      previous.close?.()
    } catch {
      // ignore
    }
    emitClose()
    if (!disposed) scheduleReconnect()
  }

  function scheduleReconnect() {
    if (disposed || retryTimer) return
    attempts += 1
    retryTimer = setTimer(() => {
      retryTimer = null
      openSocket()
    }, retryDelay(attempts))
  }

  function openSocket() {
    if (disposed) return
    if (socket) return
    const target = typeof urlFn === 'function' ? urlFn() : null
    if (!target || typeof WS !== 'function') return
    let instance
    try {
      instance = new WS(target)
    } catch (error) {
      emitError(error)
      scheduleReconnect()
      return
    }
    socket = instance
    socketOpen = false
    serverReady = false
    helloForwarded = false
    lastReadyRaw = null

    instance.addEventListener('open', () => {
      if (socket !== instance) return
      socketOpen = true
      attempts = 0
      emitOpen()
      flushQueue()
    })
    instance.addEventListener('message', (event) => {
      if (socket !== instance) return
      const raw = typeof event?.data === 'string' ? event.data : stringifyFrame(event?.data)
      if (raw !== null) serverFrame(raw)
    })
    instance.addEventListener('close', () => {
      if (socket !== instance) return
      handleSocketClose()
    })
    instance.addEventListener('error', (event) => {
      if (socket !== instance) return
      emitError(event)
      try {
        instance.close()
      } catch {
        handleSocketClose()
      }
    })
  }

  function connect() {
    if (disposed) return
    if (retryTimer) {
      clearTimer(retryTimer)
      retryTimer = null
    }
    openSocket()
  }

  function fromTab(tabId, raw) {
    registerTab(tabId)
    const frame = parseFrame(raw)
    if (!frame || typeof frame !== 'object') {
      writeRaw(raw)
      return
    }
    switch (frame.op) {
      case 'hello':
        if (!helloForwarded) {
          helloForwarded = true
          writeRaw(raw)
        }
        return
      case 'sub':
        subscribeTab(tabId, frame)
        return
      case 'unsub':
        unsubscribeTab(tabId, frame.id)
        return
      case 'ping':
        writeRaw(JSON.stringify({ op: 'pong' }))
        return
      case 'pong':
        return
      case 'cmd': {
        const channel = typeof frame.channel === 'string' ? frame.channel : ''
        const payload = frame.payload && typeof frame.payload === 'object' ? frame.payload : null
        if (payload && payload.requestId !== undefined && payload.requestId !== null) {
          const serverRequestId = nextCommandId++
          commandOwners.set(serverRequestId, { tabId, clientRequestId: payload.requestId })
          writeRaw(JSON.stringify({
            ...frame,
            channel,
            payload: { ...payload, requestId: serverRequestId },
          }))
        } else {
          writeRaw(raw)
        }
        return
      }
      default:
        writeRaw(raw)
    }
  }

  function dispose() {
    disposed = true
    if (retryTimer) {
      clearTimer(retryTimer)
      retryTimer = null
    }
    const previous = socket
    socket = null
    socketOpen = false
    serverReady = false
    lastReadyRaw = null
    if (previous) {
      try {
        previous.close?.()
      } catch {
        // ignore
      }
    }
    releaseServerSubscriptions()
    commandOwners.clear()
    channels.clear()
    tabClientChannels.clear()
    tabs.clear()
    queue.length = 0
  }

  function snapshot() {
    return {
      status: socket
        ? (serverReady ? 'open' : 'connecting')
        : 'closed',
      socketOpen,
      ready: serverReady,
      readyRaw: lastReadyRaw,
      tabs: tabs.size,
      channels: [...channels.values()].map((entry) => ({
        channel: entry.channel,
        tabs: entry.tabs.size,
        pending: entry.pending,
        serverId: entry.serverId,
      })),
      queued: queue.length,
      dropped: queueDropped,
    }
  }

  return {
    connect,
    dispose,
    fromTab,
    registerTab,
    unregisterTab,
    lastChannelEvent,
    snapshot,
  }
}
