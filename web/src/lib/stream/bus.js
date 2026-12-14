/**
 * Page-side stream bus: the only place in the UI allowed to own a live channel
 * connection. Components subscribe to channel/thread filters and never see a
 * socket.
 *
 * One connection per browser profile, in this order of preference:
 *   1. SharedWorker (`worker.js`) — shared by every tab
 *   2. leader tab elected by Web Locks, relaying over BroadcastChannel
 *   3. a socket owned by this page
 *
 * A Service Worker cannot do this job: it is event-driven (idle-terminated) and
 * does not expose `WebSocket`. It is only used for notifications.
 */

import { createRelay, webSocketTransport } from './relay'

const BUS_CHANNEL = 'actforce-channel-bus'
const LEADER_LOCK = 'actforce-channel-bus-leader'

const listeners = new Set()
/** @type {Set<{channelIds: string[]|null, threadIds: string[]|null}>} */
const subscriptions = new Set()

let link = null
let identityId = ''
let since = null
let status = 'idle'
let seq = 0
let ready = false

function dispatch(message) {
  if (!message || typeof message !== 'object') return
  if (message.type === 'status') {
    status = message.state || 'idle'
    if (Number.isFinite(message.seq)) seq = Math.max(seq, message.seq)
  }
  if (message.type === 'ready') {
    ready = true
    status = 'open'
    if (Number.isFinite(message.seq)) seq = Math.max(seq, message.seq)
    sendSubscription()
  }
  if (message.type === 'event') {
    const eventSeq = Number(message.event?.seq || 0)
    if (eventSeq && eventSeq <= seq) return
    if (eventSeq) seq = eventSeq
  }
  for (const listener of listeners) {
    try {
      listener(message)
    } catch (error) {
      console.error('channel bus listener failed', error)
    }
  }
}

function send(message) {
  link?.send(message)
}

function union(key) {
  let all = false
  const set = new Set()
  for (const subscription of subscriptions) {
    const value = subscription[key]
    if (value === null) {
      all = true
      break
    }
    if (!value) continue
    for (const id of value) set.add(id)
  }
  return all ? null : set
}

/**
 * Relay's `subscribe` narrows delivery only; it never authorizes. Sending empty
 * arrays means "everything", so a single subscriber with a filter can only
 * narrow, never widen, what the identity may see (checked server-side).
 */
function sendSubscription() {
  const channels = union('channelIds')
  const threads = union('threadIds')
  if (channels === null && threads === null) {
    send({ type: 'subscribe' })
    return
  }
  send({
    type: 'subscribe',
    channel_ids: channels ? [...channels] : [],
    thread_ids: threads ? [...threads] : [],
  })
}

function workerLink() {
  if (typeof SharedWorker === 'undefined') return null
  try {
    const worker = new SharedWorker(new URL('./worker.js', import.meta.url), { type: 'module' })
    worker.port.onmessage = (event) => dispatch(event.data)
    worker.port.start()
    return {
      send: (message) => worker.port.postMessage(message),
      dispose: () => worker.port.close(),
    }
  } catch {
    return null
  }
}

/**
 * Web Locks elect one tab to own the socket. Every tab talks to it over
 * BroadcastChannel; when the leader closes, its lock is released and the next
 * tab takes over.
 */
function leaderLink() {
  if (typeof BroadcastChannel === 'undefined' || !navigator.locks?.request) return null
  const tab = `t${Math.random().toString(36).slice(2, 10)}`
  const channel = new BroadcastChannel(BUS_CHANNEL)
  let relay = null

  const post = (message) => channel.postMessage({ __bus: 1, tab, ...message })

  function ensureRelay() {
    if (relay) return relay
    relay = createRelay(webSocketTransport(), {
      toTab(target, message) {
        if (target === tab) dispatch(message)
        else channel.postMessage({ __bus: 1, kind: 'toTab', tab: target, message })
      },
    })
    return relay
  }

  channel.onmessage = (event) => {
    const data = event.data
    if (!data || data.__bus !== 1) return
    if (data.kind === 'leader' && data.tab !== tab) {
      relay = null
      // The new leader's relay starts empty: announce who we are and what we want.
      reannounce()
      return
    }
    if (data.kind === 'fromTab' && relay) {
      ensureRelay().fromTab(String(data.tab), data.message)
      return
    }
    if (data.kind === 'toTab' && data.tab === tab) {
      dispatch(data.message)
    }
  }

  void navigator.locks
    .request(LEADER_LOCK, { mode: 'exclusive' }, async () => {
      ensureRelay()
      post({ kind: 'leader' })
      reannounce()
      await new Promise(() => {
        // Held until the tab goes away; the browser releases the lock then.
      })
    })
    .catch(() => {
      // Insecure contexts and closed workers can reject; the direct link still
      // gives this page a socket of its own.
      relay = null
    })

  function reannounce() {
    if (!identityId) return
    send({ type: 'hello', identity_id: identityId, ...(since ? { since } : {}) })
    sendSubscription()
  }

  return {
    send(message) {
      if (relay) ensureRelay().fromTab(tab, message)
      else post({ kind: 'fromTab', message })
    },
    dispose() {
      channel.close()
      relay?.dispose()
    },
  }
}

function directLink() {
  const tab = 'local'
  const relay = createRelay(webSocketTransport(), {
    toTab: (_target, message) => dispatch(message),
  })
  return {
    send: (message) => relay.fromTab(tab, message),
    dispose: () => relay.dispose(),
  }
}

function ensureLink() {
  if (link) return link
  link = workerLink() || leaderLink() || directLink()
  return link
}

/**
 * Open (or join) the shared connection. Safe to call repeatedly; only the first
 * call carries `since`, because the relay owns reconnection and its own cursor.
 *
 * @param {{identityId: string, since?: number|null}} options
 */
export function connectChannels({ identityId: nextIdentity, since: nextSince = null }) {
  identityId = nextIdentity
  since = Number.isFinite(nextSince) && nextSince > 0 ? nextSince : null
  ensureLink()
  send({ type: 'hello', identity_id: identityId, ...(since ? { since } : {}) })
}

/**
 * Register a listener for bus messages. Returns an unsubscribe function.
 * @param {(message: object) => void} listener
 */
export function onBusMessage(listener) {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

/**
 * Narrow what this page receives. Filters are a union across subscribers and
 * never widen the server-side visibility check.
 *
 * @param {{channelIds?: string[]|null, threadIds?: string[]|null}} filters
 */
export function subscribeChannels(filters = {}) {
  const entry = {
    channelIds: filters.channelIds === undefined ? null : filters.channelIds,
    threadIds: filters.threadIds === undefined ? null : filters.threadIds,
  }
  subscriptions.add(entry)
  sendSubscription()
  return () => {
    subscriptions.delete(entry)
    sendSubscription()
  }
}

export function busStatus() {
  return { status, seq, ready }
}
