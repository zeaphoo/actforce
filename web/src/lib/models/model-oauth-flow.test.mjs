import assert from 'node:assert/strict'
import test from 'node:test'
import {
  OAUTH_FLOW_TTL_MS,
  createOAuthFlowClient,
  createOAuthFlowState,
  isOAuthFlowTerminal,
  markOAuthDisconnected,
  markOAuthSubscriptionError,
  markOAuthTimeout,
  oauthChannelForFlow,
  reduceOAuthFlowState,
  startOAuthFlowClient,
} from './model-oauth-flow.js'

test('reducer merges auth, progress, prompt, select and success events', () => {
  let state = createOAuthFlowState('flow-1', { now: 1_000 })
  assert.equal(state.channel, 'auth:flow-1')
  assert.equal(oauthChannelForFlow('flow-1'), 'auth:flow-1')
  assert.equal(state.status, 'idle')

  state = reduceOAuthFlowState(state, {
    type: 'auth', url: 'https://auth.example/authorize', instructions: 'Open link', token: 'reply-1',
  }, { now: 1_100 })
  assert.equal(state.status, 'auth')
  assert.equal(state.authUrl, 'https://auth.example/authorize')
  assert.equal(state.instructions, 'Open link')
  assert.equal(state.replyToken, 'reply-1')
  assert.equal(state.terminal, false)

  state = reduceOAuthFlowState(state, { type: 'progress', message: 'Waiting for browser...' }, { now: 1_200 })
  assert.equal(state.status, 'progress')
  assert.equal(state.progress, 'Waiting for browser...')

  state = reduceOAuthFlowState(state, {
    type: 'prompt_request', token: 'p1', message: 'Paste the code', placeholder: 'code',
  }, { now: 1_300 })
  assert.equal(state.status, 'prompt')
  assert.deepEqual(state.prompt, { token: 'p1', message: 'Paste the code', placeholder: 'code' })

  state = reduceOAuthFlowState(state, {
    type: 'select_request',
    token: 's1',
    message: 'Pick account',
    options: [{ value: 'a', label: 'A' }, { value: 'b' }, { value: '' }],
  }, { now: 1_400 })
  assert.equal(state.status, 'select')
  assert.deepEqual(state.select, {
    token: 's1',
    message: 'Pick account',
    options: [{ value: 'a', label: 'A' }, { value: 'b', label: 'b' }],
  })
  assert.equal(state.prompt, null)

  state = reduceOAuthFlowState(state, {
    type: 'success', providerId: 'anthropic', authMethod: 'oauth', accountLabel: 'me@example.com',
  }, { now: 1_500 })
  assert.equal(state.status, 'success')
  assert.equal(state.terminal, true)
  assert.equal(state.providerId, 'anthropic')
  assert.equal(state.authMethod, 'oauth')
  assert.equal(state.accountLabel, 'me@example.com')
  assert.equal(isOAuthFlowTerminal(state), true)

  const after = reduceOAuthFlowState(state, { type: 'progress', message: 'late' }, { now: 1_600 })
  assert.equal(after, state)
})

test('device code, error sanitization, cancelled and unknown/replay dedup', () => {
  let state = createOAuthFlowState({ flowId: 'flow-2', now: 2_000, timeoutMs: 60_000 })
  state = reduceOAuthFlowState(state, { op: 'ev', seq: 1, data: {
    type: 'device_code',
    userCode: 'ABCD-1234',
    verificationUri: 'https://github.com/login/device',
    intervalSeconds: 5,
    expiresInSeconds: 900,
  } }, { now: 2_100 })
  assert.equal(state.status, 'device')
  assert.deepEqual(state.deviceCode, {
    userCode: 'ABCD-1234',
    verificationUri: 'https://github.com/login/device',
    intervalSeconds: 5,
    expiresInSeconds: 900,
    expiresAt: 902_100,
  })
  assert.equal(state.lastSeq, 1)

  // replay with same/older seq and duplicate object are ignored
  const replayed = reduceOAuthFlowState(state, { op: 'ev', seq: 1, data: { type: 'device_code', userCode: 'ABCD-1234' } })
  assert.equal(replayed, state)
  const unknown = reduceOAuthFlowState(state, { type: 'something_new', foo: 1 })
  assert.equal(unknown, state)

  state = reduceOAuthFlowState(state, { op: 'ev', seq: 2, data: { type: 'progress', message: 'polling' } })
  assert.equal(state.lastSeq, 2)
  const duplicateProgress = reduceOAuthFlowState(state, { type: 'progress', message: 'polling' })
  assert.equal(duplicateProgress, state)

  state = reduceOAuthFlowState(state, {
    type: 'error',
    message: 'token endpoint rejected Bearer abcdef123456 and token=xyz',
  })
  assert.equal(state.status, 'error')
  assert.equal(state.terminal, true)
  assert.equal(state.error.includes('abcdef123456'), false)
  assert.equal(state.error.includes('xyz'), false)

  let cancelled = reduceOAuthFlowState(createOAuthFlowState('flow-3'), { type: 'auth', url: 'x' })
  cancelled = reduceOAuthFlowState(cancelled, { type: 'cancelled' })
  assert.equal(cancelled.status, 'cancelled')
  assert.equal(cancelled.terminal, true)
  assert.equal(cancelled.prompt, null)
})

test('timeout, disconnect and subscription error transitions are terminal', () => {
  let state = reduceOAuthFlowState(createOAuthFlowState('flow-4'), { type: 'prompt_request', token: 'p', message: 'm' })
  const timedOut = markOAuthTimeout(state, 5_000)
  assert.equal(timedOut.status, 'timeout')
  assert.equal(timedOut.terminal, true)
  assert.equal(markOAuthTimeout(timedOut, 6_000), timedOut)

  state = createOAuthFlowState('flow-5')
  const disconnected = markOAuthDisconnected(state, 'closed', 7_000)
  assert.equal(disconnected.status, 'disconnected')
  assert.equal(disconnected.terminal, true)
  assert.equal(disconnected.updatedAt, 7_000)

  state = reduceOAuthFlowState(createOAuthFlowState('flow-6'), { type: 'auth', url: 'x' })
  const subError = markOAuthSubscriptionError(state, { code: 'forbidden', message: 'forbidden flow' }, 8_000)
  assert.equal(subError.status, 'error')
  assert.equal(subError.error, 'forbidden flow')
  assert.equal(subError.terminal, true)
  assert.equal(markOAuthSubscriptionError(subError, { message: 'late' }), subError)
})

test('client subscribes to auth channel, dispatches replies/cancel and cleans up on terminal', async () => {
  let capturedChannel = null
  let capturedHandlers = null
  let unsubscribeCalls = 0
  const replyCalls = []
  const cancelCalls = []
  const states = []
  const client = createOAuthFlowClient({
    flowId: 'flow-live',
    providerId: 'anthropic',
    timeoutMs: 60_000,
    subscribe: (channel, handlers) => {
      capturedChannel = channel
      capturedHandlers = handlers
      return () => { unsubscribeCalls += 1 }
    },
    api: {
      replyOAuth: async (flowId, payload) => {
        replyCalls.push({ flowId, payload })
        return { ok: true, flowId }
      },
      cancelOAuth: async (flowId) => {
        cancelCalls.push(flowId)
        return { status: 'cancelled', flowId }
      },
    },
    onState: (state) => states.push(state.status),
  })
  assert.equal(capturedChannel, 'auth:flow-live')
  assert.equal(typeof capturedHandlers.onEvent, 'function')

  capturedHandlers.onEvent({ type: 'auth', url: 'https://auth', instructions: 'open', token: 't1' }, 1)
  assert.equal(client.getState().status, 'auth')
  capturedHandlers.onEvent({ type: 'prompt_request', token: 'p1', message: 'Paste code' }, 2)
  assert.equal(client.getState().status, 'prompt')

  await client.reply({ token: 'p1', value: 'abc' })
  assert.deepEqual(replyCalls, [{ flowId: 'flow-live', payload: { token: 'p1', value: 'abc' } }])

  await client.cancel()
  assert.deepEqual(cancelCalls, ['flow-live'])
  assert.equal(client.getState().status, 'cancelled')
  assert.equal(unsubscribeCalls, 1)
  assert.ok(states.includes('prompt'))
  assert.ok(states.includes('cancelled'))
})

test('client handles success replay, terminal cleanup, disconnect and timeout', async () => {
  let handlers = null
  let unsubscribed = 0
  const states = []
  const terminal = []
  const client = createOAuthFlowClient({
    flowId: 'flow-replay',
    subscribe: (channel, h) => {
      handlers = h
      return () => { unsubscribed += 1 }
    },
    onState: (state) => states.push(state),
    onTerminal: (state) => terminal.push(state),
  })
  handlers.onEvent({ type: 'auth', url: 'https://auth', token: 'r' }, 1)
  handlers.onEvent({ type: 'success', providerId: 'openai', authMethod: 'oauth', accountLabel: 'acct' }, 2)
  handlers.onEvent({ type: 'auth', url: 'https://auth', token: 'r' }, 1)
  assert.equal(client.getState().status, 'success')
  assert.equal(client.getState().providerId, 'openai')
  assert.equal(client.getState().accountLabel, 'acct')
  assert.equal(terminal.length, 1)
  assert.equal(unsubscribed, 1)
  assert.ok(states.length >= 2)
  handlerDisconnectTest()

  function handlerDisconnectTest() {
    let disconnectHandlers = null
    const disconnectedClient = createOAuthFlowClient({
      flowId: 'flow-disc',
      subscribe: (channel, h) => { disconnectHandlers = h; return () => {} },
    })
    disconnectHandlers.onEvent({ type: 'device_code', userCode: 'U', verificationUri: 'https://v' }, 1)
    disconnectHandlers.onDisconnected({ reason: 'closed' })
    assert.equal(disconnectedClient.getState().status, 'disconnected')
    let errorHandlers = null
    const errorClient = createOAuthFlowClient({
      flowId: 'flow-err',
      subscribe: (channel, h) => { errorHandlers = h; return () => {} },
    })
    errorHandlers.onSubError({ code: 'forbidden', message: 'not allowed' })
    assert.equal(errorClient.getState().status, 'error')
    assert.equal(errorClient.getState().error, 'not allowed')
  }

  const timed = await new Promise((resolve) => {
    const timeoutClient = createOAuthFlowClient({
      flowId: 'flow-timeout',
      timeoutMs: 15,
      subscribe: () => () => {},
      onTerminal: (state) => resolve({ state, client: timeoutClient }),
    })
    timeoutClient.start()
  })
  assert.equal(timed.state.status, 'timeout')
  assert.equal(timed.state.terminal, true)
})

test('starting an OAuth flow calls start API then subscribes using returned channel', async () => {
  const startCalls = []
  let channelSeen
  const client = await startOAuthFlowClient({
    providerId: 'github-copilot',
    autoStart: true,
    startOAuth: async (providerId) => {
      startCalls.push(providerId)
      return { flowId: 'abc', channel: 'auth:abc' }
    },
    subscribe: (channel) => {
      channelSeen = channel
      return () => {}
    },
  })
  assert.deepEqual(startCalls, ['github-copilot'])
  assert.equal(channelSeen, 'auth:abc')
  assert.equal(client.flowId, 'abc')
  assert.equal(client.channel, 'auth:abc')
  client.stop()
})

test('OAuth flow never writes to storage', () => {
  const storageWrites = []
  const previous = globalThis.localStorage
  globalThis.localStorage = {
    setItem: (...args) => { storageWrites.push(args) },
    getItem: () => null,
    removeItem: () => {},
  }
  try {
    let state = createOAuthFlowState('flow-storage')
    state = reduceOAuthFlowState(state, { type: 'auth', url: 'https://auth', token: 'secret-reply-token' })
    state = reduceOAuthFlowState(state, { type: 'success', providerId: 'openai', authMethod: 'oauth' })
    assert.equal(state.status, 'success')
    const client = createOAuthFlowClient({
      flowId: 'flow-storage-2',
      timeoutMs: 60_000,
      subscribe: () => () => {},
    })
    client.stop()
    assert.equal(storageWrites.length, 0)
    assert.equal(OAUTH_FLOW_TTL_MS, 600_000)
  } finally {
    if (previous === undefined) delete globalThis.localStorage
    else globalThis.localStorage = previous
  }
})
