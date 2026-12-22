import assert from 'node:assert/strict'
import test from 'node:test'
import {
  createInitialSessionState,
  sessionStateReducer,
  userMessageKey,
} from './session-state.js'
import { INITIAL_STREAMING_STATE } from './streaming-message.js'
import {
  THREAD_EVENT_EFFECTS,
  isThreadRunActive,
  reduceThreadEvent,
} from './thread-events.js'

function baseThread(overrides = {}) {
  return {
    sessionState: createInitialSessionState(),
    streamingState: INITIAL_STREAMING_STATE,
    isRunning: false,
    isSending: false,
    startedAt: null,
    lastFinishedAt: null,
    lastAbortAt: null,
    lastRunAborted: false,
    retry: null,
    queued: { steering: [], followUp: [], parked: [] },
    pendingPromptKey: null,
    error: null,
    isCompacting: false,
    ...overrides,
  }
}

function apply(thread, event, now = 1) {
  return reduceThreadEvent(thread, event, { now, translate: (key) => key })
}

test('streaming run settles once with a single canonical assistant message', () => {
  const optimistic = { role: 'user', content: 'hello', timestamp: 1 }
  let thread = baseThread({
    sessionState: sessionStateReducer(createInitialSessionState(), {
      type: 'messages/append',
      message: optimistic,
    }),
    pendingPromptKey: userMessageKey(optimistic),
    isSending: true,
  })

  let result = apply(thread, { type: 'agent_start' }, 10)
  thread = result.thread
  assert.equal(thread.isRunning, true)
  assert.equal(isThreadRunActive(thread), true)

  thread = apply(thread, {
    type: 'message_start',
    message: { role: 'assistant', content: [{ type: 'text', text: '' }] },
  }, 11).thread
  assert.equal(thread.streamingState.isStreaming, true)

  thread = apply(thread, {
    type: 'message_update',
    assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: 'hi' },
  }, 12).thread
  assert.equal(
    thread.streamingState.streamingMessage.content[0].text,
    'hi',
  )

  thread = apply(thread, {
    type: 'message_end',
    message: {
      role: 'assistant',
      content: [{ type: 'text', text: 'hi' }],
      timestamp: 13,
    },
  }, 13).thread
  assert.equal(thread.streamingState.streamingMessage, null)
  assert.equal(thread.sessionState.messages.length, 2)

  thread = apply(thread, { type: 'agent_end' }, 14).thread
  // agent_end clears streaming/phase but keeps the run active until settled.
  assert.equal(thread.isRunning, true)
  assert.equal(thread.sessionState.agentPhase, null)
  assert.equal(thread.streamingState.streamingMessage, null)
  assert.equal(thread.retry, null)

  result = apply(thread, { type: 'agent_settled', aborted: false }, 15)
  thread = result.thread
  assert.equal(thread.isRunning, false)
  assert.equal(thread.isSending, false)
  assert.equal(thread.startedAt, null)
  assert.equal(thread.lastFinishedAt, 15)
  assert.equal(thread.lastRunAborted, false)
  assert.equal(thread.queued.steering.length, 0)
  assert.ok(result.effects.includes(THREAD_EVENT_EFFECTS.DELETE_STREAMING_CACHE))
  assert.ok(result.effects.includes(THREAD_EVENT_EFFECTS.REFRESH_RUNTIME))
  assert.ok(result.effects.includes(THREAD_EVENT_EFFECTS.SCHEDULE_ARTIFACTS))

  thread = apply(thread, { type: 'prompt_done', aborted: false }, 16).thread
  assert.equal(thread.pendingPromptKey, null)
  assert.equal(thread.isSending, false)
  assert.equal(thread.streamingState, INITIAL_STREAMING_STATE)
  assert.equal(thread.sessionState.agentRunning, false)
  assert.equal(thread.sessionState.agentPhase, null)
  assert.equal(thread.error, null)
  assert.deepEqual(
    thread.sessionState.messages.map((message) => message.role),
    ['user', 'assistant'],
  )
  assert.equal(
    thread.sessionState.messages.filter((message) => message.role === 'assistant').length,
    1,
  )
})

test('late message and tool events after settlement are ignored', () => {
  const assistant = {
    role: 'assistant',
    content: [{ type: 'text', text: 'done' }],
    timestamp: 2,
  }
  let thread = baseThread({
    isRunning: true,
    sessionState: sessionStateReducer(createInitialSessionState(), {
      type: 'messages/append',
      message: assistant,
    }),
  })
  const settled = apply(thread, { type: 'agent_settled', aborted: false }, 3)
  thread = settled.thread
  const messagesBefore = thread.sessionState.messages
  const streamingBefore = thread.streamingState

  const lateStart = apply(thread, {
    type: 'message_start',
    message: { role: 'assistant', content: [] },
  }, 4)
  assert.equal(lateStart.thread, thread)
  assert.deepEqual(lateStart.effects, [])

  const lateUpdate = apply(thread, {
    type: 'message_update',
    assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: 'ghost' },
  }, 5)
  assert.equal(lateUpdate.thread, thread)
  assert.deepEqual(lateUpdate.effects, [])

  const lateMessageEnd = apply(thread, {
    type: 'message_end',
    message: { role: 'assistant', content: [{ type: 'text', text: 'ghost' }], timestamp: 6 },
  }, 6)
  assert.equal(lateMessageEnd.thread, thread)

  const lateToolResult = apply(thread, {
    type: 'message_end',
    message: {
      role: 'toolResult',
      toolCallId: 'call_late',
      content: [{ type: 'text', text: 'late' }],
    },
  }, 7)
  assert.equal(lateToolResult.thread, thread)

  const lateToolStart = apply(thread, {
    type: 'tool_execution_start',
    toolCallId: 'call_late',
    toolName: 'read',
  }, 8)
  assert.equal(lateToolStart.thread, thread)

  assert.strictEqual(thread.sessionState.messages, messagesBefore)
  assert.strictEqual(thread.streamingState, streamingBefore)
  assert.equal(thread.sessionState.messages.length, 1)
  assert.equal(thread.streamingState.streamingMessage, null)
})

test('agent_end is ignored when no run is active', () => {
  const thread = baseThread()
  const result = apply(thread, { type: 'agent_end' }, 5)
  assert.equal(result.thread, thread)
  assert.deepEqual(result.effects, [])
})

test('user message_end settles pendingPromptKey without swallowing later same-text deliveries', () => {
  const optimistic = { role: 'user', content: 'same text', timestamp: 1 }
  const optimisticKey = userMessageKey(optimistic)
  let thread = baseThread({
    isRunning: true,
    isSending: true,
    pendingPromptKey: optimisticKey,
    sessionState: sessionStateReducer(createInitialSessionState(), {
      type: 'messages/append',
      message: optimistic,
    }),
  })

  thread = apply(thread, {
    type: 'message_end',
    message: { role: 'user', content: 'same text', timestamp: 2 },
  }, 2).thread
  assert.equal(thread.sessionState.messages.length, 1)
  assert.equal(thread.sessionState.messages[0].timestamp, 2)
  assert.equal(thread.pendingPromptKey, null)

  // A queued message with the same text is a separate delivery once pending cleared.
  thread = apply(thread, {
    type: 'message_end',
    message: { role: 'user', content: 'same text', timestamp: 3 },
  }, 3).thread
  assert.equal(thread.sessionState.messages.length, 2)
  assert.deepEqual(
    thread.sessionState.messages.map((message) => message.timestamp),
    [2, 3],
  )
})

test('toolResult and bashExecution message_end append live canonical entries', () => {
  let thread = baseThread({ isRunning: true })
  thread = apply(thread, {
    type: 'message_end',
    message: {
      role: 'toolResult',
      toolCallId: 'call_1',
      toolName: 'read',
      content: [{ type: 'text', text: 'file body' }],
    },
  }, 2).thread
  assert.equal(thread.sessionState.messages.length, 1)
  assert.equal(thread.sessionState.messages[0].role, 'toolResult')
  assert.equal(thread.sessionState.messages[0].toolCallId, 'call_1')
  assert.equal(thread.sessionState.messages[0].content[0].text, 'file body')

  // Replayed canonical result updates the same slot (normalizeToolResults).
  thread = apply(thread, {
    type: 'message_end',
    message: {
      role: 'toolResult',
      toolCallId: 'call_1',
      toolName: 'read',
      content: [{ type: 'text', text: 'updated body' }],
    },
  }, 3).thread
  assert.equal(thread.sessionState.messages.length, 1)
  assert.equal(thread.sessionState.messages[0].content[0].text, 'updated body')

  thread = apply(thread, {
    type: 'message_end',
    message: {
      role: 'bashExecution',
      command: 'echo hi',
      output: 'hi',
      timestamp: 4,
    },
  }, 4).thread
  assert.equal(thread.sessionState.messages.length, 2)
  assert.equal(thread.sessionState.messages[1].role, 'bashExecution')
  assert.equal(thread.sessionState.messages[1].output, 'hi')
})

test('snapshot-running and optimistic-sent threads still accept live events', () => {
  let running = baseThread({ isRunning: true })
  let result = apply(running, {
    type: 'message_start',
    message: { role: 'assistant', content: [{ type: 'text', text: '' }] },
  }, 2)
  assert.notEqual(result.thread, running)
  result = apply(result.thread, {
    type: 'message_update',
    assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: 'ok' },
  }, 3)
  assert.equal(result.thread.streamingState.streamingMessage.content[0].text, 'ok')

  const optimistic = { role: 'user', content: 'queued', timestamp: 1 }
  let sending = baseThread({
    isSending: true,
    pendingPromptKey: userMessageKey(optimistic),
    sessionState: sessionStateReducer(createInitialSessionState(), {
      type: 'messages/append',
      message: optimistic,
    }),
  })
  const accepted = apply(sending, {
    type: 'message_end',
    message: { role: 'user', content: 'queued', timestamp: 2 },
  }, 2).thread
  assert.equal(accepted.sessionState.messages.length, 1)
  assert.equal(accepted.pendingPromptKey, null)
})

test('prompt_error writes thread error without clobbering a specific error code', () => {
  let thread = baseThread()
  thread = apply(thread, { type: 'prompt_error', errorMessage: 'request aborted' }, 2).thread
  assert.deepEqual(thread.error, {
    code: 'prompt_error',
    message: 'request aborted',
    retryable: false,
    source: 'prompt',
  })

  let withProviderError = baseThread({
    error: {
      code: 'provider_error',
      message: 'model failed',
      retryable: true,
      source: 'quickpi',
    },
  })
  withProviderError = apply(withProviderError, {
    type: 'prompt_error',
    errorMessage: 'model failed',
  }, 3).thread
  assert.equal(withProviderError.error.code, 'provider_error')
  assert.equal(withProviderError.error.source, 'quickpi')
})
