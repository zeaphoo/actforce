/**
 * SharedWorker behind the channel stream bus: one `/api/channels/ws` socket for
 * the whole browser profile, shared by every tab through MessagePorts.
 *
 * It is a thin wrapper around `relay.js`; the page side lives in `bus.js`.
 */

import { createRelay, webSocketTransport } from './relay'

const ports = new Map()
let nextTab = 1
let relay = null

function ensureRelay() {
  if (relay) return relay
  relay = createRelay(webSocketTransport(), {
    toTab(tabId, message) {
      ports.get(tabId)?.postMessage(message)
    },
  })
  return relay
}

self.onconnect = (event) => {
  const port = event.ports && event.ports[0]
  if (!port) return
  const tabId = `w${nextTab++}`
  ports.set(tabId, port)

  port.onmessage = (message) => {
    const data = message.data
    if (!data || typeof data !== 'object') return
    if (data.type === 'bye') {
      ports.delete(tabId)
      relay?.tabGone(tabId)
      port.close()
      return
    }
    ensureRelay().fromTab(tabId, data)
  }

  port.start()
  port.postMessage({ type: 'status', state: relay?.snapshot().status ?? 'idle', seq: relay?.snapshot().seq ?? 0 })
}
