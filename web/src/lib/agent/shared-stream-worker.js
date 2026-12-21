/**
 * SharedWorker hosting the single agent `/stream` WebSocket for every tab.
 *
 * The worker runs the same channel-level relay as the Web Locks leader and
 * direct fallbacks. One browser profile therefore has one WebSocket and one
 * server subscription per channel, shared across all tabs.
 */

import { createStreamRelay } from './shared-stream-relay.js'

const PROTOCOL = 1
const ports = new Map() // tabId -> MessagePort
let relay = null
let relayUrl = ''

function postTo(tabId, message) {
  const port = ports.get(tabId)
  if (!port) return
  try {
    port.postMessage({ __agentShared: PROTOCOL, ...message })
  } catch {
    ports.delete(tabId)
  }
}

function broadcast(message, exceptTabId = null) {
  for (const [tabId, port] of [...ports.entries()]) {
    if (tabId === exceptTabId) continue
    try {
      port.postMessage({ __agentShared: PROTOCOL, ...message })
    } catch {
      ports.delete(tabId)
    }
  }
}

function disposeRelay() {
  if (!relay) return
  const previous = relay
  relay = null
  relayUrl = ''
  try {
    previous.dispose()
  } catch {
    // ignore
  }
}

function ensureRelay(url) {
  const target = String(url || '')
  if (relay && relayUrl === target) return relay
  disposeRelay()
  relayUrl = target
  relay = createStreamRelay({
    url: target,
    WebSocket: globalThis.WebSocket,
    toTab(tabId, raw) {
      postTo(tabId, { type: 'message', frame: raw })
    },
    onOpen() {
      broadcast({ type: 'open' })
    },
    onClose() {
      broadcast({ type: 'close', reason: 'closed' })
    },
    onError(error) {
      broadcast({ type: 'error', error: String(error?.message || error || 'stream error') })
    },
  })
  return relay
}

function attachPort(tabId, port, url) {
  ports.set(tabId, port)
  const current = ensureRelay(url)
  current.registerTab(tabId)
  current.connect()
  const snap = current.snapshot()
  if (snap.socketOpen) {
    postTo(tabId, { type: 'open' })
    if (snap.ready && snap.readyRaw) {
      postTo(tabId, { type: 'message', frame: snap.readyRaw })
    }
  }
}

self.onconnect = (event) => {
  const port = event.ports && event.ports[0]
  if (!port) return
  let tabId = null

  port.onmessage = (message) => {
    const data = message.data
    if (!data || typeof data !== 'object') return
    if (typeof data.tabId === 'string' && data.tabId) tabId = data.tabId
    if (!tabId) tabId = `tab-${Math.random().toString(36).slice(2, 8)}`

    if (data.type === 'connect') {
      attachPort(tabId, port, data.url)
      return
    }
    if (data.type === 'frame') {
      if (!ports.has(tabId)) attachPort(tabId, port, data.url || relayUrl)
      const raw = typeof data.frame === 'string' ? data.frame : JSON.stringify(data.frame)
      if (raw !== null && raw !== undefined) relay?.fromTab(tabId, raw)
      return
    }
    if (data.type === 'bye') {
      relay?.unregisterTab(tabId)
      ports.delete(tabId)
      return
    }
  }
  port.start?.()
  port.postMessage({ __agentShared: PROTOCOL, type: 'ready', protocol: PROTOCOL })
}
