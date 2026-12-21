import assert from 'node:assert/strict'
import test from 'node:test'
import {
  BusUnavailable,
  closeStream,
  connectionSnapshot,
  isAgentStreamReady,
  requestAgentCommand,
  streamStatus,
  subscribeChannel,
  waitForSubscription,
} from './connection.js'

const flush = async () => {
  await new Promise((resolve) => setTimeout(resolve, 0))
  await new Promise((resolve) => setTimeout(resolve, 0))
}

class MockWebSocket {
  static CONNECTING = 0
  static OPEN = 1
  static CLOSING = 2
  static CLOSED = 3

  constructor(url) {
    this.url = url
    this.readyState = MockWebSocket.CONNECTING
    this.sent = []
    this.listeners = new Map()
    this.closed = false
    MockWebSocket.instances.push(this)
  }

  addEventListener(type, listener) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set())
    this.listeners.get(type).add(listener)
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

  open() {
    this.readyState = MockWebSocket.OPEN
    this._emit('open', {})
  }

  serverSend(frame) {
    const data = typeof frame === 'string' ? frame : JSON.stringify(frame)
    this._emit('message', { data })
  }

  close() {
    if (this.closed) return
    this.closed = true
    this.readyState = MockWebSocket.CLOSED
    this._emit('close', { code: 1000 })
  }
}
MockWebSocket.instances = []

function sentFrames(ws) {
  return ws.sent.map((raw) => JSON.parse(raw))
}

function installEnvironment() {
  const saved = {}
  for (const key of ['window', 'WebSocket', 'BroadcastChannel', 'navigator']) {
    saved[key] = Object.getOwnPropertyDescriptor(globalThis, key)
  }
  const define = (key, value) => {
    Object.defineProperty(globalThis, key, {
      value,
      configurable: true,
      writable: true,
    })
  }
  define('window', {
    location: { protocol: 'http:', host: 'example.test' },
  })
  define('BroadcastChannel', null)
  define('navigator', {})
  define('WebSocket', MockWebSocket)
  return () => {
    for (const [key, descriptor] of Object.entries(saved)) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor)
      else delete globalThis[key]
    }
  }
}

test('connection dedupes cursor events, refetches on gap, and resolves subscription waiters', async (t) => {
  MockWebSocket.instances = []
  const restore = installEnvironment()
  t.after(() => {
    closeStream()
    restore()
  })

  const events = []
  const gaps = []
  const subOks = []
  const statuses = []
  const unsubscribe = subscribeChannel('agent:s1', {
    cursor: 4,
    onEvent: (data, seq) => events.push({ seq, data }),
    onGap: (frame) => gaps.push(frame),
    onSubOk: (frame) => subOks.push(frame),
    onStatus: (status) => statuses.push(status),
  })

  assert.equal(MockWebSocket.instances.length, 1)
  const ws = MockWebSocket.instances[0]
  assert.equal(ws.url, 'ws://example.test/stream')
  assert.equal(streamStatus().status, 'connecting')

  ws.open()
  assert.deepEqual(sentFrames(ws)[0], { op: 'hello', protocol: 1 })
  ws.serverSend({ op: 'ready', protocol: 1 })
  await flush()

  assert.equal(streamStatus().status, 'open')
  assert.equal(streamStatus().ready, true)
  assert.ok(statuses.includes('open'))

  const initialSub = sentFrames(ws).find((frame) => frame.op === 'sub')
  assert.deepEqual(initialSub, {
    op: 'sub',
    id: initialSub.id,
    channel: 'agent:s1',
    cursor: 4,
  })

  // Waiters stay pending until the matching sub_ok arrives.
  let settled = null
  const waiting = waitForSubscription('agent:s1', 500).then((ok) => {
    settled = ok
    return ok
  })
  await flush()
  assert.equal(settled, null)
  ws.serverSend({ op: 'sub_ok', id: initialSub.id, channel: 'agent:s1' })
  assert.equal(await waiting, true)
  assert.equal(subOks.length, 1)

  // Events with duplicate or older seq values are dropped; new seq values pass.
  ws.serverSend({ op: 'ev', channel: 'agent:s1', seq: 5, data: { type: 'a' } })
  ws.serverSend({ op: 'ev', channel: 'agent:s1', seq: 5, data: { type: 'duplicate' } })
  ws.serverSend({ op: 'ev', channel: 'agent:s1', seq: 4, data: { type: 'stale' } })
  ws.serverSend({ op: 'ev', channel: 'agent:s1', seq: 6, data: { type: 'b' } })
  assert.deepEqual(events, [
    { seq: 5, data: { type: 'a' } },
    { seq: 6, data: { type: 'b' } },
  ])
  assert.equal(connectionSnapshot().channels['agent:s1'].cursor, 6)
  assert.equal(connectionSnapshot().channels['agent:s1'].lastSeq, 6)
  assert.equal(connectionSnapshot().channels['agent:s1'].subscribed, true)

  // A gap notifies listeners, clears the cursor and resubscribes from live.
  const subsBeforeGap = sentFrames(ws).filter((frame) => frame.op === 'sub').length
  ws.serverSend({
    op: 'gap',
    channel: 'agent:s1',
    from: 10,
    to: 12,
    reason: 'cursor_too_old',
  })
  await flush()

  assert.equal(gaps.length, 1)
  assert.equal(gaps[0].reason, 'cursor_too_old')
  const subsAfterGap = sentFrames(ws).filter((frame) => frame.op === 'sub')
  assert.equal(subsAfterGap.length, subsBeforeGap + 1)
  const liveSub = subsAfterGap[subsAfterGap.length - 1]
  assert.equal(liveSub.channel, 'agent:s1')
  assert.equal(liveSub.cursor, null)
  assert.notEqual(liveSub.id, initialSub.id)

  ws.serverSend({ op: 'sub_ok', id: liveSub.id, channel: 'agent:s1' })
  await flush()
  // Sequence tracking restarts after a gap resync.
  ws.serverSend({ op: 'ev', channel: 'agent:s1', seq: 1, data: { type: 'fresh' } })
  assert.equal(events[events.length - 1].seq, 1)
  assert.equal(connectionSnapshot().channels['agent:s1'].cursor, 1)
  const gapRecord = connectionSnapshot().gaps.at(-1)
  assert.equal(gapRecord.kind, 'gap')
  assert.equal(gapRecord.channel, 'agent:s1')
  assert.equal(gapRecord.from, 10)
  assert.equal(gapRecord.to, 12)

  // Waiter resolves false on subscription errors, unknown channels and timeouts.
  const unsubErr = subscribeChannel('agent:s2', {
    cursor: null,
    onEvent: () => {},
  })
  const errSub = sentFrames(ws).filter((frame) => frame.op === 'sub').at(-1)
  assert.equal(errSub.channel, 'agent:s2')
  const errWaiting = waitForSubscription('agent:s2', 500)
  ws.serverSend({
    op: 'sub_err',
    id: errSub.id,
    channel: 'agent:s2',
    code: 'unknown_channel',
  })
  assert.equal(await errWaiting, false)

  const unsubTimeout = subscribeChannel('agent:s3', {
    cursor: null,
    onEvent: () => {},
  })
  assert.equal(await waitForSubscription('agent:s3', 20), false)
  assert.equal(await waitForSubscription('agent:missing', 20), false)

  unsubTimeout()
  unsubErr()
  unsubscribe()
  closeStream()
  assert.equal(streamStatus().status, 'closed')
  assert.equal(streamStatus().channels, 0)
})


test('requestAgentCommand sends WebSocket cmd and resolves cmd_result', async (t) => {
  MockWebSocket.instances = []
  const restore = installEnvironment()
  t.after(() => {
    closeStream()
    restore()
  })

  const unsubscribe = subscribeChannel('sessions:status', {})
  const ws = MockWebSocket.instances[0]
  ws.open()
  ws.serverSend({ op: 'ready', protocol: 1 })
  await flush()
  assert.equal(isAgentStreamReady(), true)

  const pending = requestAgentCommand('s1', { type: 'setThinkingLevel', thinking_level: 'low' }, 1000)
  const cmd = sentFrames(ws).find((frame) => frame.op === 'cmd')
  assert.ok(cmd)
  assert.equal(cmd.channel, 'agent:s1')
  assert.equal(cmd.payload.type, 'setThinkingLevel')
  assert.equal(cmd.payload.requestId, 1)
  ws.serverSend({
    op: 'cmd_result',
    id: 1,
    status: 200,
    body: { success: true, data: { thinking_level: 'low' } },
  })
  assert.deepEqual(await pending, {
    status: 200,
    body: { success: true, data: { thinking_level: 'low' } },
  })

  const failing = requestAgentCommand('s1', { type: 'abort' }, 1000)
  const failedCmd = sentFrames(ws).filter((frame) => frame.op === 'cmd')[1]
  ws.serverSend({
    op: 'cmd_result',
    id: failedCmd.payload.requestId,
    status: 400,
    body: { code: 'invalid_command', message: 'nope' },
  })
  assert.deepEqual(await failing, {
    status: 400,
    body: { code: 'invalid_command', message: 'nope' },
  })

  // Missing socket/ready must reject as BusUnavailable so API can fall back.
  ws.close()
  await flush()
  await assert.rejects(
    () => requestAgentCommand('s1', { type: 'abort' }, 1000),
    (error) => error instanceof BusUnavailable,
  )
  unsubscribe()
})
