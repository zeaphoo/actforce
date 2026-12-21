import assert from 'node:assert/strict'
import test from 'node:test'
import {
  INITIAL_SESSION_STATE,
  buildEarlyToolResult,
  createInitialSessionState,
  normalizeProcessMessages,
  normalizeToolResults,
  processToCustomMessage,
  sessionStateReducer,
  userMessageKey,
} from './session-state.js'

const reduce = (state, action) => sessionStateReducer(state, action)
const user = (content, timestamp = 1) => ({ role: 'user', content, timestamp })
const assistant = (text, timestamp = 2) => ({
  role: 'assistant',
  content: [{ type: 'text', text }],
  timestamp,
})
const toolResult = (id, text = 'done', extra = {}) => ({
  role: 'toolResult',
  toolCallId: id,
  toolName: 'bash',
  content: [{ type: 'text', text }],
  ...extra,
})
const initial = () => createInitialSessionState()

test('a canonical tool result replaces the early copy and is never duplicated', () => {
  let state = reduce(initial(), { type: 'toolExecution/start', id: 'call-1', name: 'bash' })
  state = reduce(state, {
    type: 'toolExecution/update',
    id: 'call-1',
    name: 'bash',
    result: { content: [{ type: 'text', text: 'partial' }] },
    progress: '1/2',
  })
  assert.equal(state.activeToolResults.get('call-1').content[0].text, 'partial')
  assert.deepEqual(state.agentPhase.tools[0], { id: 'call-1', name: 'bash', progress: '1/2' })

  state = reduce(state, {
    type: 'toolExecution/end',
    id: 'call-1',
    name: 'bash',
    result: { content: [{ type: 'text', text: 'final' }] },
    durationMs: 12,
  })
  assert.equal(state.activeToolResults.get('call-1').content[0].text, 'final')
  assert.equal(state.activeToolResults.get('call-1').durationMs, 12)
  assert.deepEqual(state.agentPhase, { kind: 'waiting_model' })

  state = reduce(state, { type: 'messages/append', message: toolResult('call-1') })
  assert.equal(state.messages.length, 1)
  assert.equal(state.activeToolResults.size, 0)

  state = reduce(state, { type: 'messages/append', message: toolResult('call-1', 'replayed') })
  assert.equal(state.messages.length, 1)
  assert.equal(state.messages[0].content[0].text, 'replayed')
})

test('tool execution end without a wire result keeps the latest streaming snapshot', () => {
  let state = reduce(initial(), { type: 'toolExecution/start', id: 'call-9', name: 'codemode' })
  state = reduce(state, {
    type: 'toolExecution/update',
    id: 'call-9',
    name: 'codemode',
    result: {
      content: [],
      details: { calls: [{ id: 'call-9/1', name: 'read', args: '{}', status: 'ok' }], omittedCalls: 0 },
    },
  })
  state = reduce(state, {
    type: 'toolExecution/end',
    id: 'call-9',
    name: 'codemode',
    isError: false,
    durationMs: 25,
  })
  assert.equal(state.activeToolResults.get('call-9').details.calls[0].name, 'read')
  assert.equal(state.activeToolResults.get('call-9').durationMs, 25)
  assert.equal(state.activeToolResults.get('call-9').isError, false)
  assert.deepEqual(state.agentPhase, { kind: 'waiting_model' })
  state = reduce(state, {
    type: 'messages/append',
    message: toolResult('call-9', 'final', {
      details: { calls: [{ id: 'call-9/1', name: 'read', args: '{}', status: 'ok' }] },
    }),
  })
  assert.equal(state.activeToolResults.size, 0)
  assert.equal(state.messages[0].content[0].text, 'final')
})

test('tool results without an id stay separate and late early updates cannot resurrect', () => {
  const blank = (text) => ({ role: 'toolResult', toolCallId: '', content: [{ type: 'text', text }] })
  let state = reduce(initial(), { type: 'messages/append', message: blank('one') })
  state = reduce(state, { type: 'messages/append', message: blank('two') })
  assert.deepEqual(state.messages.map((message) => message.content[0].text), ['one', 'two'])

  state = reduce(initial(), { type: 'messages/append', message: toolResult('call-1') })
  state = reduce(state, { type: 'tools/updateOne', result: toolResult('call-1', 'stale partial') })
  assert.equal(state.activeToolResults.size, 0)
  state = reduce(state, {
    type: 'tools/update',
    update: (previous) => new Map([...previous, ['call-1', toolResult('call-1', 'late')]]),
  })
  assert.equal(state.activeToolResults.size, 0)
  assert.deepEqual(normalizeToolResults([toolResult('x', 'one'), toolResult('y'), toolResult('x', 'two')]).map((m) => m.content[0].text), ['two', 'done'])
})

test('snapshot replacement and older page prepend update messages and entryIds atomically', () => {
  let state = reduce(initial(), { type: 'messages/replace', messages: [user('hi')], entryIds: ['e1'] })
  state = reduce(state, { type: 'messages/append', message: assistant('hello') })
  state = reduce(state, { type: 'toolExecution/start', id: 'call-2', name: 'bash' })
  state = reduce(state, { type: 'tools/updateOne', result: toolResult('call-2', 'early') })

  state = reduce(state, {
    type: 'messages/replace',
    messages: [toolResult('call-2', 'snapshot')],
    entryIds: ['e2'],
  })
  assert.deepEqual(state.entryIds, ['e2'])
  assert.equal(state.activeToolResults.size, 0)

  state = reduce(state, {
    type: 'messages/context',
    mode: 'prepend',
    messages: [user('older')],
    entryIds: ['e0'],
  })
  assert.deepEqual(state.entryIds, ['e0', 'e2'])
  assert.deepEqual(state.messages.map((message) => message.role), ['user', 'toolResult'])

  state = reduce(state, {
    type: 'messages/context',
    mode: 'replace',
    messages: [user('branch'), toolResult('call-2')],
    entryIds: ['e3', 'e4'],
  })
  assert.deepEqual(state.entryIds, ['e3', 'e4'])
  assert.equal(state.messages.length, 2)
})

test('delivering a user prompt consumes only its adjacent optimistic bubble', () => {
  const optimisticKey = userMessageKey(user('first'))
  assert.equal(optimisticKey, JSON.stringify({ text: 'first', images: [] }))
  let state = reduce(initial(), { type: 'messages/append', message: user('first') })
  state = reduce(state, {
    type: 'messages/deliverUser',
    optimisticKey,
    delivered: user('first'),
  })
  assert.equal(state.messages.length, 1)

  state = reduce(initial(), { type: 'messages/append', message: user('first') })
  state = reduce(state, {
    type: 'messages/deliverUser',
    optimisticKey,
    delivered: user('first expanded'),
  })
  assert.equal(state.messages.length, 1)
  assert.equal(state.messages[0].content, 'first expanded')

  state = reduce(state, {
    type: 'messages/deliverUser',
    optimisticKey: null,
    delivered: user('first expanded'),
  })
  assert.equal(state.messages.length, 2)

  const withImage = {
    role: 'user',
    content: [
      { type: 'text', text: 'look' },
      { type: 'image', source: { type: 'url', url: '/api/sessions/s/files/a.png', media_type: 'image/png' } },
    ],
  }
  assert.notEqual(userMessageKey(withImage), userMessageKey(user('look')))
  const removed = reduce(state, {
    type: 'messages/remove',
    message: state.messages[1],
  })
  assert.equal(removed.messages.length, 1)
})

test('out-of-order queued prompt delivery replaces optimistic bubbles without duplicates', () => {
  const first = user('queued first')
  const second = user('queued second')
  const secondKey = userMessageKey(second)
  let state = reduce(initial(), { type: 'messages/append', message: first })
  state = reduce(state, { type: 'messages/append', message: second })
  state = reduce(state, {
    type: 'messages/deliverUser',
    optimisticKey: secondKey,
    delivered: { ...user('queued first', 3), entryId: 'e1' },
  })
  assert.equal(state.messages.length, 2)
  assert.deepEqual(state.messages.map((message) => message.content), ['queued first', 'queued second'])
  assert.equal(state.messages[0].entryId, 'e1')

  state = reduce(state, {
    type: 'messages/deliverUser',
    optimisticKey: secondKey,
    delivered: { ...user('queued second', 4), entryId: 'e2' },
  })
  assert.equal(state.messages.length, 2)
  assert.deepEqual(state.messages.map((message) => message.entryId), ['e1', 'e2'])
})

test('retry delivery reuses an existing non-adjacent user bubble and dedupes entry ids', () => {
  const key = userMessageKey(user('retry me'))
  let state = reduce(initial(), { type: 'messages/append', message: user('retry me') })
  state = reduce(state, {
    type: 'messages/append',
    message: { role: 'assistant', content: [{ type: 'text', text: 'failed' }], stopReason: 'error' },
  })
  state = reduce(state, {
    type: 'messages/deliverUser',
    optimisticKey: key,
    delivered: { ...user('retry me', 2), entryId: 'e2' },
  })
  assert.equal(state.messages.filter((message) => message.role === 'user').length, 1)
  assert.equal(state.messages.find((message) => message.role === 'user').entryId, 'e2')

  const before = state.messages.length
  state = reduce(state, {
    type: 'messages/deliverUser',
    optimisticKey: null,
    delivered: { ...user('retry me', 3), entryId: 'e2' },
  })
  assert.equal(state.messages.length, before)
})

test('process updates upsert one actforce:process custom message by id', () => {
  let state = reduce(initial(), {
    type: 'process/update',
    process: { id: 'step-1', status: 'running', type: 'progress', content: 'working', progress: 30 },
    timestamp: 10,
  })
  assert.equal(state.messages.length, 1)
  assert.equal(state.messages[0].role, 'custom')
  assert.equal(state.messages[0].customType, 'actforce:process')
  assert.equal(state.messages[0].details.id, 'step-1')
  assert.equal(state.messages[0].details.progress, 30)

  state = reduce(state, {
    type: 'process/end',
    process: { id: 'step-1', status: 'completed', type: 'success', content: 'done', progress: 100 },
    timestamp: 11,
  })
  assert.equal(state.messages.length, 1)
  assert.equal(state.messages[0].details.status, 'completed')
  assert.equal(state.messages[0].content, 'done')

  state = reduce(state, {
    type: 'process/update',
    process: { id: 'step-2', status: 'running', type: 'info', content: 'next' },
  })
  assert.equal(state.messages.length, 2)
  assert.deepEqual(normalizeProcessMessages(state.messages).length, 2)
  const duplicate = normalizeProcessMessages([
    processToCustomMessage({ id: 'a', status: 'running', content: 'one' }),
    processToCustomMessage({ id: 'a', status: 'completed', content: 'two' }),
  ])
  assert.equal(duplicate.length, 1)
  assert.equal(duplicate[0].details.status, 'completed')

  state = reduce(state, { type: 'messages/append', message: processToCustomMessage({ id: 'step-1', status: 'failed', content: 'err' }) })
  assert.equal(state.messages.filter((m) => m.details?.id === 'step-1').length, 1)
})

test('compaction start, finish, error and abort keep one banner state', () => {
  let state = reduce(initial(), { type: 'compaction/start' })
  assert.equal(state.isCompacting, true)
  assert.equal(state.compactError, null)
  assert.equal(state.compactResult, null)

  state = reduce(state, {
    type: 'compaction/finish',
    result: { reason: 'auto', tokensBefore: 100, estimatedTokensAfter: 20 },
  })
  assert.deepEqual(state, {
    ...initial(),
    compactResult: { reason: 'auto', tokensBefore: 100, estimatedTokensAfter: 20 },
  })

  state = reduce(state, { type: 'compaction/start' })
  state = reduce(state, { type: 'compaction/finish', error: 'Nothing to compact' })
  assert.equal(state.isCompacting, false)
  assert.equal(state.compactError, 'Nothing to compact')
  assert.equal(state.compactResult, null)

  state = reduce(state, { type: 'compaction/dismissError' })
  state = reduce(state, { type: 'compaction/start' })
  state = reduce(state, { type: 'compaction/finish', aborted: true })
  assert.equal(state.isCompacting, false)
  assert.equal(state.compactError, null)
})

test('settling a run clears phase and early tool copies and reset creates fresh state', () => {
  let state = reduce(initial(), { type: 'run/started', phase: { kind: 'waiting_model' } })
  state = reduce(state, { type: 'toolExecution/start', id: 'call-3', name: 'bash' })
  state = reduce(state, { type: 'tools/updateOne', result: toolResult('call-3', 'early') })
  state = reduce(state, { type: 'bash/pending', pending: { command: 'ls', excludeFromContext: false } })
  assert.equal(state.agentRunning, true)
  assert.equal(state.pendingBash.command, 'ls')

  state = reduce(state, { type: 'run/settled' })
  assert.equal(state.agentRunning, false)
  assert.equal(state.agentPhase, null)
  assert.equal(state.activeToolResults.size, 0)
  assert.deepEqual(state.pendingBash, { command: 'ls', excludeFromContext: false })

  state = reduce(state, { type: 'bash/pending', pending: null })
  assert.equal(state.pendingBash, null)
  state = reduce(state, { type: 'session/reset' })
  assert.deepEqual(state, INITIAL_SESSION_STATE)
})

test('result helpers and initial constants are not shared mutable state', () => {
  assert.equal(buildEarlyToolResult({ toolCallId: 'x', toolName: 'bash' }), null)
  assert.equal(buildEarlyToolResult({ toolCallId: 'x', toolName: 'bash', result: { details: {} } }), null)
  assert.deepEqual(buildEarlyToolResult({
    toolCallId: 'x',
    toolName: 'bash',
    result: { content: [{ type: 'text', text: 'ok' }], isError: true },
    durationMs: 5,
  }), {
    role: 'toolResult',
    toolCallId: 'x',
    toolName: 'bash',
    content: [{ type: 'text', text: 'ok' }],
    isError: true,
    details: undefined,
    usage: undefined,
    durationMs: 5,
  })
  const state = initial()
  assert.deepEqual(state, INITIAL_SESSION_STATE)
  assert.notEqual(state, INITIAL_SESSION_STATE)
  assert.notEqual(state.activeToolResults, INITIAL_SESSION_STATE.activeToolResults)
})
