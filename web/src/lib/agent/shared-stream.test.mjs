import assert from 'node:assert/strict'
import test from 'node:test'
import {
  SHARED_STREAM_CHANNEL,
  SHARED_STREAM_LOCK,
  createSharedStream,
} from './shared-stream.js'

const flush = async () => {
  await new Promise((resolve) => setTimeout(resolve, 0))
  await new Promise((resolve) => setTimeout(resolve, 0))
}

function createMockEnvironment() {
  const buses = new Map()
  const channelInstances = []

  class MockBroadcastChannel {
    constructor(name) {
      this.name = name
      this.onmessage = null
      this.closed = false
      this.peers = new Set()
      channelInstances.push(this)
      let peers = buses.get(name)
      if (!peers) {
        peers = new Set()
        buses.set(name, peers)
      }
      this._peers = peers
      for (const peer of peers) {
        peer.peers.add(this)
        this.peers.add(peer)
      }
      peers.add(this)
    }

    postMessage(data) {
      if (this.closed) throw new Error('channel closed')
      const payload = JSON.parse(JSON.stringify(data))
      for (const peer of this.peers) {
        queueMicrotask(() => {
          if (peer.closed || typeof peer.onmessage !== 'function') return
          peer.onmessage({ data: JSON.parse(JSON.stringify(payload)) })
        })
      }
    }

    close() {
      if (this.closed) return
      this.closed = true
      for (const peer of this.peers) peer.peers.delete(this)
      this._peers.delete(this)
      this.peers.clear()
    }
  }

  class MockLockManager {
    constructor() {
      this.entries = new Map()
      this.requests = []
    }

    _state(name) {
      let state = this.entries.get(name)
      if (!state) {
        state = { held: null, queue: [] }
        this.entries.set(name, state)
      }
      return state
    }

    request(name, options, callback) {
      this.requests.push({ name, options })
      return new Promise((resolve, reject) => {
        const state = this._state(name)
        const entry = {
          callback,
          resolve,
          reject,
          options,
          aborted: false,
          onAbort: null,
        }
        if (options?.signal) {
          entry.onAbort = () => {
            if (state.held === entry) return
            entry.aborted = true
            const index = state.queue.indexOf(entry)
            if (index >= 0) state.queue.splice(index, 1)
            const error = new Error('aborted')
            error.name = 'AbortError'
            reject(error)
          }
          options.signal.addEventListener('abort', entry.onAbort, { once: true })
        }
        state.queue.push(entry)
        this._pump(name)
      })
    }

    _pump(name) {
      const state = this._state(name)
      if (state.held) return
      const entry = state.queue.shift()
      if (!entry) return
      if (entry.aborted) {
        this._pump(name)
        return
      }
      state.held = entry
      queueMicrotask(() => {
        if (entry.aborted) {
          state.held = null
          this._pump(name)
          return
        }
        let result
        try {
          result = entry.callback({ name })
        } catch (error) {
          state.held = null
          entry.reject(error)
          this._pump(name)
          return
        }
        Promise.resolve(result).then(entry.resolve, entry.reject)
        Promise.resolve(result).finally(() => {
          if (state.held !== entry) return
          state.held = null
          this._pump(name)
        })
      })
    }
  }

  const locks = new MockLockManager()

  class MockWebSocket {
    static CONNECTING = 0
    static OPEN = 1
    static CLOSING = 2
    static CLOSED = 3

    constructor(url) {
      this.url = url
      this.readyState = 0
      this.sent = []
      this.listeners = new Map()
      this.closed = false
      MockWebSocket.instances.push(this)
    }

    addEventListener(type, listener) {
      if (!this.listeners.has(type)) this.listeners.set(type, new Set())
      this.listeners.get(type).add(listener)
    }

    removeEventListener(type, listener) {
      this.listeners.get(type)?.delete(listener)
    }

    _emit(type, event = {}) {
      for (const listener of [...(this.listeners.get(type) || [])]) {
        listener(event)
      }
    }

    send(data) {
      if (this.readyState !== MockWebSocket.OPEN) throw new Error('socket not open')
      this.sent.push(data)
    }

    close() {
      if (this.closed) return
      this.closed = true
      this.readyState = MockWebSocket.CLOSED
      this._emit('close', { code: 1000 })
    }

    open() {
      this.readyState = MockWebSocket.OPEN
      this._emit('open', {})
    }

    serverSend(frame) {
      const data = typeof frame === 'string' ? frame : JSON.stringify(frame)
      this._emit('message', { data })
    }
  }
  MockWebSocket.instances = []

  return {
    BroadcastChannel: MockBroadcastChannel,
    locks,
    WebSocket: MockWebSocket,
    instances: MockWebSocket.instances,
    channelInstances,
  }
}

function makeTab(env, tabId) {
  const open = []
  const messages = []
  const closes = []
  const stream = createSharedStream({
    tabId,
    BroadcastChannel: env.BroadcastChannel,
    locks: env.locks,
    WebSocket: env.WebSocket,
    channelName: SHARED_STREAM_CHANNEL,
    lockName: SHARED_STREAM_LOCK,
    onOpen: () => open.push(Date.now()),
    onMessage: (data) => messages.push(JSON.parse(data)),
    onClose: (info) => closes.push(info),
  })
  return { stream, open, messages, closes }
}

function sentFrames(ws) {
  return ws.sent.map((raw) => JSON.parse(raw))
}

test('elects a leader, fans out frames, and routes subscription ids per tab', async () => {
  const env = createMockEnvironment()
  const a = makeTab(env, 'tab-a')
  const b = makeTab(env, 'tab-b')

  a.stream.connect('ws://example/stream')
  await flush()
  b.stream.connect('ws://example/stream')
  await flush()

  assert.equal(a.stream.status().role, 'leader')
  assert.equal(b.stream.status().role, 'follower')
  assert.equal(env.instances.length, 1)
  assert.equal(env.locks.requests[0].name, SHARED_STREAM_LOCK)

  const ws = env.instances[0]
  assert.equal(ws.url, 'ws://example/stream')
  ws.open()
  await flush()

  assert.equal(a.stream.status().open, true)
  assert.equal(b.stream.status().open, true)
  assert.equal(a.open.length, 1)
  assert.equal(b.open.length, 1)

  // The leader owns the handshake; a follower hello is suppressed.
  a.stream.send({ op: 'hello', protocol: 1 })
  b.stream.send({ op: 'hello', protocol: 1 })
  assert.deepEqual(sentFrames(ws), [{ op: 'hello', protocol: 1 }])

  // Both tabs independently start subscription ids at 7; the leader must
  // allocate unique ids for the server.
  a.stream.send({ op: 'sub', id: 7, channel: 'sessions:status', cursor: null })
  b.stream.send({ op: 'sub', id: 7, channel: 'agent:s1', cursor: 12 })
  await flush()

  const subFrames = sentFrames(ws).filter((frame) => frame.op === 'sub')
  assert.equal(subFrames.length, 2)
  assert.notEqual(subFrames[0].id, subFrames[1].id)
  assert.equal(subFrames[0].channel, 'sessions:status')
  assert.equal(subFrames[1].channel, 'agent:s1')
  assert.equal(subFrames[1].cursor, 12)

  const [leaderSubId, followerSubId] = [subFrames[0].id, subFrames[1].id]

  // sub_ok goes only to the owning tab with its original id restored.
  ws.serverSend({ op: 'sub_ok', id: followerSubId, channel: 'agent:s1' })
  await flush()
  assert.deepEqual(b.messages, [{ op: 'sub_ok', id: 7, channel: 'agent:s1' }])
  assert.deepEqual(a.messages, [])

  ws.serverSend({ op: 'sub_ok', id: leaderSubId, channel: 'sessions:status' })
  await flush()
  assert.deepEqual(a.messages, [{ op: 'sub_ok', id: 7, channel: 'sessions:status' }])

  // Events and gaps go only to tabs subscribed to that channel.
  ws.serverSend({ op: 'ev', channel: 'agent:s1', seq: 13, data: { text: 'hi' } })
  ws.serverSend({ op: 'gap', channel: 'sessions:status', from: 4, to: 9 })
  await flush()
  assert.equal(a.messages.filter((frame) => frame.op === 'ev').length, 0)
  assert.equal(b.messages.filter((frame) => frame.op === 'ev').length, 1)
  assert.equal(a.messages.filter((frame) => frame.op === 'gap').length, 1)
  assert.equal(b.messages.filter((frame) => frame.op === 'gap').length, 0)

  // Unsubscribe is translated back to the leader-allocated server id.
  b.stream.send({ op: 'unsub', id: 7 })
  await flush()
  const unsub = sentFrames(ws).find((frame) => frame.op === 'unsub')
  assert.deepEqual(unsub, { op: 'unsub', id: followerSubId })

  // Closing the leader releases the lock and promotes the follower.
  a.stream.close()
  await flush()
  assert.equal(b.stream.status().role, 'leader')
  assert.equal(env.instances.length, 2)
  assert.equal(env.instances[1].url, 'ws://example/stream')
  assert.ok(a.closes.length === 0)

  b.stream.close()
})

test('retain/release keeps the shared transport alive until the last ref exits', async () => {
  const env = createMockEnvironment()
  const tab = makeTab(env, 'tab-ref')

  const releaseOne = tab.stream.retain()
  const releaseTwo = tab.stream.retain()
  assert.equal(tab.stream.status().refs, 2)

  tab.stream.connect('ws://example/stream')
  await flush()
  assert.equal(env.instances.length, 1)
  assert.equal(tab.stream.status().role, 'leader')

  releaseOne()
  releaseOne() // idempotent
  assert.equal(tab.stream.status().refs, 1)
  assert.equal(env.instances[0].closed, false)
  assert.notEqual(tab.stream.status().role, 'none')

  releaseTwo()
  assert.equal(tab.stream.status().refs, 0)
  assert.equal(env.instances[0].closed, true)
  assert.equal(tab.stream.status().role, 'none')
  assert.equal(tab.stream.status().status, 'idle')

  // The transport can be re-acquired after teardown.
  const releaseThree = tab.stream.retain()
  tab.stream.connect('ws://example/stream')
  await flush()
  assert.equal(env.instances.length, 2)
  assert.equal(tab.stream.status().role, 'leader')
  releaseThree()
  assert.equal(env.instances[1].closed, true)
})

test('falls back to a direct WebSocket when BroadcastChannel is unavailable', async () => {
  const env = createMockEnvironment()
  const open = []
  const messages = []
  const closes = []
  const stream = createSharedStream({
    tabId: 'direct-tab',
    BroadcastChannel: null,
    locks: null,
    WebSocket: env.WebSocket,
    onOpen: () => open.push(true),
    onMessage: (raw) => messages.push(JSON.parse(raw)),
    onClose: (info) => closes.push(info),
  })

  stream.connect('ws://direct/stream')
  await flush()
  assert.equal(stream.status().role, 'direct')
  assert.equal(env.instances.length, 1)

  const ws = env.instances[0]
  ws.open()
  stream.send({ op: 'sub', id: 1, channel: 'agent:s1', cursor: null })
  assert.deepEqual(sentFrames(ws), [{ op: 'sub', id: 1, channel: 'agent:s1', cursor: null }])

  stream.send({ op: 'sub', id: 2, channel: 'agent:s2', cursor: null })
  // Direct mode keeps client ids: sub_ok/sub_err are mapped back unchanged.
  ws.serverSend({ op: 'sub_ok', id: 1, channel: 'agent:s1' })
  ws.serverSend({ op: 'sub_err', id: 2, channel: 'agent:s2', code: 'unknown_channel' })
  ws.serverSend({ op: 'ev', channel: 'agent:s1', seq: 1, data: { ok: true } })
  assert.deepEqual(messages, [
    { op: 'sub_ok', id: 1, channel: 'agent:s1' },
    { op: 'sub_err', id: 2, channel: 'agent:s2', code: 'unknown_channel' },
    { op: 'ev', channel: 'agent:s1', seq: 1, data: { ok: true } },
  ])

  ws.close()
  assert.equal(open.length, 1)
  assert.equal(closes.length, 1)
  stream.close()
})

test('falls back to direct connection when the Web Lock request rejects', async () => {
  const env = createMockEnvironment()
  const rejectingLocks = {
    request() {
      return Promise.reject(new Error('insecure context'))
    },
  }
  const open = []
  const stream = createSharedStream({
    tabId: 'fallback-tab',
    BroadcastChannel: env.BroadcastChannel,
    locks: rejectingLocks,
    WebSocket: env.WebSocket,
    onOpen: () => open.push(true),
  })

  stream.connect('ws://fallback/stream')
  await flush()

  assert.equal(stream.status().role, 'direct')
  assert.equal(env.instances.length, 1)
  assert.equal(env.channelInstances[0].closed, true)

  env.instances[0].open()
  assert.equal(open.length, 1)
  stream.close()
})

test('prefers SharedWorker transport and relays frames through its port', async () => {
  const instances = []
  class MockPort {
    constructor() {
      this.onmessage = null
      this.sent = []
      this.closed = false
    }
    start() {}
    postMessage(data) {
      this.sent.push(JSON.parse(JSON.stringify(data)))
    }
    close() {
      this.closed = true
    }
  }
  class MockSharedWorker {
    constructor(url, options) {
      this.url = url
      this.options = options
      this.port = new MockPort()
      instances.push(this)
    }
  }
  const open = []
  const messages = []
  const closes = []
  const stream = createSharedStream({
    tabId: 'worker-tab',
    SharedWorker: MockSharedWorker,
    BroadcastChannel: null,
    locks: null,
    WebSocket: null,
    workerUrl: 'mock://shared-stream-worker.js',
    onOpen: () => open.push(true),
    onMessage: (raw) => messages.push(JSON.parse(raw)),
    onClose: (info) => closes.push(info),
  })
  stream.connect('ws://shared/stream')
  await flush()
  assert.equal(stream.status().role, 'worker')
  assert.equal(instances.length, 1)
  assert.equal(instances[0].options.name, SHARED_STREAM_CHANNEL)
  const port = instances[0].port
  assert.equal(port.sent[0].type, 'connect')
  assert.equal(port.sent[0].url, 'ws://shared/stream')

  port.onmessage({ data: { __agentShared: 1, type: 'open' } })
  assert.equal(open.length, 1)
  assert.equal(stream.send({ op: 'sub', id: 1, channel: 'agent:s1', cursor: null }), true)
  const frameMessage = port.sent.find((item) => item.type === 'frame')
  assert.ok(frameMessage)
  assert.equal(JSON.parse(frameMessage.frame).op, 'sub')

  port.onmessage({
    data: { __agentShared: 1, type: 'message', frame: JSON.stringify({ op: 'ev', channel: 'agent:s1', seq: 1 }) },
  })
  assert.deepEqual(messages, [{ op: 'ev', channel: 'agent:s1', seq: 1 }])

  port.onmessage({ data: { __agentShared: 1, type: 'close', reason: 'closed' } })
  assert.equal(closes.length, 1)
  stream.close()
  assert.equal(port.sent.some((item) => item.type === 'bye'), true)
  assert.equal(port.closed, true)
})


test('coalesces one server subscription per channel across tabs and unsubscribes only after the last tab leaves', async () => {
  const env = createMockEnvironment()
  const a = makeTab(env, 'tab-a')
  const b = makeTab(env, 'tab-b')

  a.stream.connect('ws://example/stream')
  await flush()
  b.stream.connect('ws://example/stream')
  await flush()
  const ws = env.instances[0]
  ws.open()
  await flush()

  // Both tabs subscribe to the same channel with the same local id.
  a.stream.send({ op: 'sub', id: 1, channel: 'agent:shared', cursor: null })
  b.stream.send({ op: 'sub', id: 1, channel: 'agent:shared', cursor: null })
  await flush()
  const subFrames = sentFrames(ws).filter((frame) => frame.op === 'sub')
  assert.equal(subFrames.length, 1)
  const serverSubId = subFrames[0].id

  // One server ack fans out with each tab's local id.
  ws.serverSend({ op: 'sub_ok', id: serverSubId, channel: 'agent:shared' })
  await flush()
  assert.deepEqual(a.messages, [{ op: 'sub_ok', id: 1, channel: 'agent:shared' }])
  assert.deepEqual(b.messages, [{ op: 'sub_ok', id: 1, channel: 'agent:shared' }])

  ws.serverSend({ op: 'ev', channel: 'agent:shared', seq: 5, data: { text: 'both' } })
  await flush()
  assert.equal(a.messages.filter((frame) => frame.op === 'ev').length, 1)
  assert.equal(b.messages.filter((frame) => frame.op === 'ev').length, 1)

  // Removing the first tab keeps the shared server subscription alive.
  a.stream.send({ op: 'unsub', id: 1 })
  await flush()
  assert.equal(sentFrames(ws).filter((frame) => frame.op === 'unsub').length, 0)
  ws.serverSend({ op: 'ev', channel: 'agent:shared', seq: 6, data: { text: 'still-b' } })
  await flush()
  assert.equal(a.messages.filter((frame) => frame.op === 'ev').length, 1)
  assert.equal(b.messages.filter((frame) => frame.op === 'ev').length, 2)

  // Removing the last tab releases the single server subscription.
  b.stream.send({ op: 'unsub', id: 1 })
  await flush()
  const unsubs = sentFrames(ws).filter((frame) => frame.op === 'unsub')
  assert.deepEqual(unsubs, [{ op: 'unsub', id: serverSubId }])

  a.stream.close()
  b.stream.close()
})


test('maps WebSocket command request ids per tab and routes cmd_result back to the owner', async () => {
  const env = createMockEnvironment()
  const a = makeTab(env, 'tab-a')
  const b = makeTab(env, 'tab-b')
  a.stream.connect('ws://example/stream')
  await flush()
  b.stream.connect('ws://example/stream')
  await flush()
  const ws = env.instances[0]
  ws.open()
  await flush()

  // Both tabs use requestId 1; the relay must allocate distinct server ids.
  a.stream.send({ op: 'cmd', channel: 'agent:a', payload: { type: 'abort', requestId: 1 } })
  b.stream.send({ op: 'cmd', channel: 'agent:b', payload: { type: 'getState', requestId: 1 } })
  await flush()
  const cmds = sentFrames(ws).filter((frame) => frame.op === 'cmd')
  assert.equal(cmds.length, 2)
  assert.notEqual(cmds[0].payload.requestId, cmds[1].payload.requestId)
  assert.equal(cmds[0].payload.type, 'abort')
  assert.equal(cmds[1].payload.type, 'getState')

  ws.serverSend({
    op: 'cmd_result',
    id: cmds[1].payload.requestId,
    status: 200,
    body: { success: true, data: { from: 'b' } },
  })
  await flush()
  assert.deepEqual(b.messages, [{
    op: 'cmd_result',
    id: 1,
    status: 200,
    body: { success: true, data: { from: 'b' } },
  }])
  assert.equal(a.messages.length, 0)

  ws.serverSend({
    op: 'cmd_result',
    id: cmds[0].payload.requestId,
    status: 400,
    body: { code: 'invalid_command', message: 'nope' },
  })
  await flush()
  assert.deepEqual(a.messages, [{
    op: 'cmd_result',
    id: 1,
    status: 400,
    body: { code: 'invalid_command', message: 'nope' },
  }])
  a.stream.close()
  b.stream.close()
})
