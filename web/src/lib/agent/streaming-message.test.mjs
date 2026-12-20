import assert from 'node:assert/strict'
import test from 'node:test'
import {
  INITIAL_STREAMING_STATE,
  applyDelta,
  createStreamingStore,
  normalizeStreamingToolCalls,
  normalizeToolCalls,
  streamReducer,
} from './streaming-message.js'

function assistant(content = []) {
  return {
    role: 'assistant',
    content,
    model: 'model',
    provider: 'provider',
    timestamp: 123,
  }
}

const snapshot = (state, message) => streamReducer(state, { type: 'snapshot', message })
const delta = (state, event) => streamReducer(state, { type: 'delta', event })

test('builds thinking and text blocks from assistant deltas', () => {
  let state = streamReducer(INITIAL_STREAMING_STATE, { type: 'start' })
  state = snapshot(state, assistant())
  state = delta(state, { type: 'thinking_start', contentIndex: 0 })
  state = delta(state, { type: 'thinking_delta', contentIndex: 0, delta: 'Plan' })
  state = delta(state, { type: 'thinking_end', contentIndex: 0, content: 'Plan.' })
  state = delta(state, { type: 'text_start', contentIndex: 1 })
  state = delta(state, { type: 'text_delta', contentIndex: 1, delta: 'Hel' })
  state = delta(state, { type: 'text_delta', contentIndex: 1, delta: 'lo' })
  state = delta(state, { type: 'text_end', contentIndex: 1, content: 'Hello' })

  assert.equal(state.isStreaming, true)
  assert.equal(state.streamingMessage.model, 'model')
  assert.equal(state.streamingMessage.timestamp, 123)
  assert.deepEqual(state.streamingMessage.content, [
    { type: 'thinking', thinking: 'Plan.' },
    { type: 'text', text: 'Hello' },
  ])
})

test('a snapshot replaces the old partial and clears leaked first chunks on start', () => {
  let state = snapshot(INITIAL_STREAMING_STATE, assistant([
    { type: 'thinking', thinking: 'The', thinkingSignature: 'stale' },
  ]))
  state = delta(state, { type: 'thinking_start', contentIndex: 0 })
  state = delta(state, { type: 'thinking_delta', contentIndex: 0, delta: 'The' })
  state = delta(state, { type: 'thinking_delta', contentIndex: 0, delta: ' user' })
  assert.deepEqual(state.streamingMessage.content, [
    { type: 'thinking', thinking: 'The user' },
  ])

  state = snapshot(state, assistant([{ type: 'text', text: 'stale' }]))
  state = snapshot(state, assistant([{ type: 'text', text: 'Hello wor' }]))
  state = delta(state, { type: 'text_delta', contentIndex: 0, delta: 'ld' })
  assert.deepEqual(state.streamingMessage.content, [{ type: 'text', text: 'Hello world' }])

  state = snapshot(state, assistant([{ type: 'text', text: 'The' }]))
  state = delta(state, { type: 'text_start', contentIndex: 0 })
  state = delta(state, { type: 'text_delta', contentIndex: 0, delta: 'The' })
  state = delta(state, { type: 'text_delta', contentIndex: 0, delta: ' command' })
  assert.equal(state.streamingMessage.content[0].text, 'The command')
})

test('streams tool call argument increments and accepts authoritative toolcall_end', () => {
  let state = snapshot(INITIAL_STREAMING_STATE, assistant([
    { type: 'thinking', thinking: 'I will write the file.' },
  ]))
  state = delta(state, {
    type: 'toolcall_start',
    contentIndex: 1,
    id: 'call-1',
    toolName: 'write',
  })
  assert.deepEqual(state.streamingMessage.content[1], {
    type: 'toolCall',
    toolCallId: 'call-1',
    toolName: 'write',
    input: {},
    rawInput: '',
  })

  const before = state
  state = delta(state, {
    type: 'toolcall_delta',
    contentIndex: 1,
    delta: '{"path":',
    id: 'call-1',
    toolName: 'write',
  })
  state = delta(state, { type: 'toolcall_delta', contentIndex: 1, delta: '"/tmp/file"' })
  assert.notStrictEqual(state, before)
  assert.equal(state.streamingMessage.content[1].rawInput, '{"path":"/tmp/file"')

  state = delta(state, {
    type: 'toolcall_end',
    contentIndex: 1,
    toolCall: {
      type: 'toolCall',
      id: 'call-1',
      name: 'write',
      arguments: { path: '/tmp/file' },
    },
  })
  assert.deepEqual(state.streamingMessage.content[1], {
    type: 'toolCall',
    toolCallId: 'call-1',
    toolName: 'write',
    input: { path: '/tmp/file' },
  })
  assert.equal(Object.hasOwn(state.streamingMessage.content[1], 'rawInput'), false)

  state = delta(state, {
    type: 'toolcall_start',
    contentIndex: 1,
    id: 'call-1',
    toolName: 'write',
  })
  state = delta(state, { type: 'toolcall_delta', contentIndex: 1, delta: '{"x":1}' })
  state = delta(state, {
    type: 'toolcall_end',
    contentIndex: 1,
    toolCall: {
      type: 'toolCall',
      id: 'call-1',
      name: 'write',
      arguments: { x: 1 },
      partialJson: 'ignored',
    },
  })
  assert.deepEqual(state.streamingMessage.content[1].input, { x: 1 })
})

test('restores raw tool input from a reconnect snapshot and normalizes helpers', () => {
  const state = snapshot(INITIAL_STREAMING_STATE, assistant([{
    type: 'toolCall',
    id: 'call-2',
    name: 'write',
    arguments: { path: '/tmp/reconnected' },
    partialJson: '{"path":"/tmp/reconnected","content":"hel',
  }]))
  assert.deepEqual(state.streamingMessage.content, [{
    type: 'toolCall',
    toolCallId: 'call-2',
    toolName: 'write',
    input: { path: '/tmp/reconnected' },
    rawInput: '{"path":"/tmp/reconnected","content":"hel',
  }])
  assert.deepEqual(normalizeToolCalls(assistant([{
    type: 'toolCall', id: 'a', name: 'read', arguments: { path: 'x' },
  }])).content, [{
    type: 'toolCall', toolCallId: 'a', toolName: 'read', input: { path: 'x' },
  }])
  assert.deepEqual(normalizeStreamingToolCalls(assistant([])), assistant([]))
})

test('done and error replace the streaming partial; reset and end clear state', () => {
  let state = snapshot(INITIAL_STREAMING_STATE, assistant([{ type: 'text', text: 'par' }]))
  state = delta(state, {
    type: 'done',
    reason: 'stop',
    message: assistant([{ type: 'text', text: 'final' }]),
  })
  assert.equal(state.isStreaming, true)
  assert.equal(state.streamingMessage.content[0].text, 'final')

  const errorMessage = {
    ...assistant([]),
    stopReason: 'error',
    errorMessage: 'provider failed',
  }
  state = delta(state, { type: 'error', reason: 'error', error: errorMessage })
  assert.equal(state.streamingMessage.stopReason, 'error')
  assert.equal(state.streamingMessage.errorMessage, 'provider failed')

  state = streamReducer(state, { type: 'done', message: assistant([{ type: 'text', text: 'via action' }]) })
  assert.equal(state.streamingMessage.content[0].text, 'via action')
  state = streamReducer(state, { type: 'error', error: errorMessage })
  assert.equal(state.streamingMessage.errorMessage, 'provider failed')
  assert.strictEqual(streamReducer(state, { type: 'reset' }), INITIAL_STREAMING_STATE)
  assert.strictEqual(streamReducer(state, { type: 'end' }), INITIAL_STREAMING_STATE)
})

test('ignores deltas without baseline, future deltas and malformed events', () => {
  const started = streamReducer(INITIAL_STREAMING_STATE, { type: 'start' })
  assert.strictEqual(delta(started, { type: 'text_delta', contentIndex: 0, delta: 'lost' }), started)
  const withMessage = snapshot(started, assistant())
  assert.strictEqual(delta(withMessage, { type: 'future_delta', contentIndex: 0, delta: 'ignored' }), withMessage)
  assert.strictEqual(delta(withMessage, { type: 'text_delta', contentIndex: 0 }), withMessage)
  assert.strictEqual(delta(withMessage, { type: 'text_delta', contentIndex: 99, delta: 'sparse' }), withMessage)
  assert.strictEqual(streamReducer(withMessage, { type: 'snapshot', message: { role: 'user', content: 'x' } }), withMessage)
  assert.deepEqual(applyDelta(withMessage, { type: 'text_start', contentIndex: 0 }).streamingMessage.content, [
    { type: 'text', text: '' },
  ])
})

test('a resume keeps an already received partial and store notifies only on change', () => {
  let state = snapshot(INITIAL_STREAMING_STATE, assistant([{ type: 'text', text: 'Hello' }]))
  state = streamReducer(state, { type: 'resume' })
  assert.equal(state.isStreaming, true)
  assert.deepEqual(state.streamingMessage.content, [{ type: 'text', text: 'Hello' }])

  const store = createStreamingStore()
  const seen = []
  const unsubscribe = store.subscribe(() => seen.push(store.getState()))
  store.dispatch({ type: 'end' })
  assert.deepEqual(seen, [])
  store.dispatch({ type: 'start' })
  store.dispatch({ type: 'snapshot', message: assistant([{ type: 'text', text: 'Hel' }]) })
  store.dispatch({ type: 'delta', event: { type: 'text_delta', contentIndex: 0, delta: 'lo' } })
  assert.equal(seen.length, 3)
  assert.equal(store.getState().streamingMessage.content[0].text, 'Hello')
  unsubscribe()
  store.dispatch({ type: 'end' })
  assert.equal(seen.length, 3)
  assert.strictEqual(store.getState(), INITIAL_STREAMING_STATE)
})
