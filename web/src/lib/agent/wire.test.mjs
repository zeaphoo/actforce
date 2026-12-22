import assert from 'node:assert/strict'
import test from 'node:test'
import {
  CODEMODE_SNAPSHOT_CALL_LIMIT,
  MAX_EVENT_BYTES,
  MAX_EVENT_TEXT_CHARS,
  clipLargePayload,
  isEventIncludedInSnapshot,
  isNestedToolExecutionEvent,
  isSystemMessageEvent,
  toClientAgentEvent,
  toClientAgentEvents,
  truncateCodemodeSnapshot,
  withoutContentSignatures,
  withoutMessageSignatures,
} from '../agent/wire.js'

function assistant(text, extra = {}) {
  return {
    role: 'assistant',
    content: [{ type: 'text', text }],
    provider: 'p',
    model: 'm',
    timestamp: 1,
    stopReason: 'pending',
    ...extra,
  }
}

test('drops omitted, system and unknown events and slims agent_end', () => {
  assert.equal(toClientAgentEvent({ type: 'turn_start' }), null)
  assert.equal(toClientAgentEvent({ type: 'turn_end' }), null)
  assert.equal(toClientAgentEvent({ type: 'entry_appended', entry: { data: 'x' } }), null)
  assert.equal(toClientAgentEvent({ type: 'totally_unknown', value: 1 }), null)
  assert.deepEqual(
    toClientAgentEvent({ type: 'agent_end', messages: [assistant('done')] }),
    { type: 'agent_end' },
  )
  const system = { role: 'system', content: 'prompt', sections: { base: 'x' } }
  assert.equal(isSystemMessageEvent({ type: 'message_start', message: system }), true)
  assert.equal(toClientAgentEvent({ type: 'message_start', message: system }), null)
  assert.equal(toClientAgentEvent({ type: 'message_end', message: system }), null)
})

test('client projection still drops raw turn boundary events after the P0 split', () => {
  assert.equal(toClientAgentEvent({ type: 'turn_start', turn: 3 }), null)
  assert.equal(
    toClientAgentEvent({ type: 'turn_end', turn: 3, message: assistant('done') }),
    null,
  )
  const projected = toClientAgentEvents([
    { type: 'turn_start', turn: 3 },
    { type: 'agent_start' },
    { type: 'message_end', message: assistant('kept') },
    { type: 'turn_end', turn: 3, message: assistant('done') },
    { type: 'agent_end', messages: [assistant('done')] },
  ])
  assert.deepEqual(projected.map((event) => event.type), [
    'agent_start',
    'message_end',
    'agent_end',
  ])
})

test('preserves assistant start identity and strips signatures from message events', () => {
  const start = { type: 'message_start', message: assistant('') }
  assert.strictEqual(toClientAgentEvent(start), start)

  const message = assistant('answer', {
    content: [
      { type: 'thinking', thinking: '', thinkingSignature: 'sealed', redacted: true },
      { type: 'text', text: 'answer', textSignature: 'msg-id' },
    ],
  })
  const projected = toClientAgentEvent({ type: 'message_end', message })
  assert.deepEqual(projected, {
    type: 'message_end',
    message: {
      ...message,
      content: [
        { type: 'thinking', thinking: '', redacted: true },
        { type: 'text', text: 'answer' },
      ],
    },
  })
  // Input is untouched.
  assert.equal(message.content[0].thinkingSignature, 'sealed')
  assert.equal(
    toClientAgentEvent({ type: 'message_start', message: { role: 'user', content: 'hi', timestamp: 1 } }).message.role,
    'user',
  )
  assert.deepEqual(
    toClientAgentEvent({ type: 'message_start', message: { role: 'user', content: 'hi' } }),
    { type: 'message_start', message: { role: 'user' } },
  )
})

test('projects message_update deltas and enriches tool call identity from partial', () => {
  const partial = assistant('', {
    content: [{
      type: 'toolCall',
      id: 'call-1',
      name: 'write',
      arguments: {},
      partialJson: '{"path":"a.txt"',
    }],
  })
  const projected = toClientAgentEvent({
    type: 'message_update',
    message: partial,
    assistantMessageEvent: {
      type: 'toolcall_delta',
      contentIndex: 0,
      delta: '}',
      partial,
    },
  })
  assert.deepEqual(projected, {
    type: 'message_update',
    assistantMessageEvent: {
      type: 'toolcall_delta',
      contentIndex: 0,
      delta: '}',
      id: 'call-1',
      toolName: 'write',
    },
  })
  assert.equal(Object.hasOwn(projected, 'message'), false)
  assert.equal(Object.hasOwn(projected.assistantMessageEvent, 'partial'), false)

  const future = toClientAgentEvent({
    type: 'message_update',
    assistantMessageEvent: { type: 'future_delta', contentIndex: 2, value: 'kept', partial },
  })
  assert.deepEqual(future, {
    type: 'message_update',
    assistantMessageEvent: { type: 'future_delta', contentIndex: 2, value: 'kept' },
  })
  assert.equal(toClientAgentEvent({ type: 'message_update', assistantMessageEvent: null }), null)
})

test('strips provider signatures from toolcall_end and keeps tool arguments', () => {
  const toolCall = {
    type: 'toolCall',
    id: 'call-1',
    name: 'write',
    arguments: { path: 'a.txt' },
    thoughtSignature: 'provider-state',
  }
  const projected = toClientAgentEvent({
    type: 'message_update',
    assistantMessageEvent: { type: 'toolcall_end', contentIndex: 0, toolCall, partial: assistant('x') },
  })
  assert.deepEqual(projected, {
    type: 'message_update',
    assistantMessageEvent: {
      type: 'toolcall_end',
      contentIndex: 0,
      toolCall: { type: 'toolCall', id: 'call-1', name: 'write', arguments: { path: 'a.txt' } },
    },
  })
  assert.equal(toolCall.thoughtSignature, 'provider-state')
})

test('slims nested tool execution events and drops nested updates', () => {
  assert.equal(isNestedToolExecutionEvent({
    type: 'tool_execution_end',
    toolCallId: 'call-1/1',
    toolName: 'read',
  }), false)
  assert.equal(isNestedToolExecutionEvent({
    type: 'tool_execution_start',
    toolCallId: 'call-1/1',
    toolName: 'read',
    parentToolCallId: 'call-1',
  }), true)

  const nestedStart = {
    type: 'tool_execution_start',
    toolCallId: 'call-1/1',
    toolName: 'read',
    args: { path: '/large' },
    parentToolCallId: 'call-1',
  }
  assert.deepEqual(toClientAgentEvent(nestedStart), {
    type: 'tool_execution_start',
    toolCallId: 'call-1/1',
    toolName: 'read',
    parentToolCallId: 'call-1',
  })
  assert.equal(toClientAgentEvent({
    type: 'tool_execution_update',
    toolCallId: 'call-1/1',
    toolName: 'read',
    partialResult: { content: [] },
    parentToolCallId: 'call-1',
  }), null)
})

test('keeps tool updates without args and never sends tool_execution_end result', () => {
  const update = toClientAgentEvent({
    type: 'tool_execution_update',
    toolCallId: 'call-2',
    toolName: 'workflow',
    args: { huge: 'input' },
    partialResult: { content: [{ type: 'text', text: 'phase 2' }] },
  })
  assert.deepEqual(update, {
    type: 'tool_execution_update',
    toolCallId: 'call-2',
    toolName: 'workflow',
    partialResult: { content: [{ type: 'text', text: 'phase 2' }] },
  })
  const end = toClientAgentEvent({
    type: 'tool_execution_end',
    toolCallId: 'call-2',
    toolName: 'bash',
    result: { content: [{ type: 'text', text: 'x'.repeat(4096) }] },
    isError: false,
  })
  assert.deepEqual(end, {
    type: 'tool_execution_end',
    toolCallId: 'call-2',
    toolName: 'bash',
    isError: false,
  })
  assert.equal(Object.hasOwn(end, 'result'), false)
  assert.deepEqual(toClientAgentEvent({
    type: 'tool_execution_end',
    toolCallId: 'call-2/1',
    toolName: 'read',
    result: {},
    isError: true,
    parentToolCallId: 'call-2',
  }), {
    type: 'tool_execution_end',
    toolCallId: 'call-2/1',
    toolName: 'read',
    isError: true,
    parentToolCallId: 'call-2',
  })
})

test('truncates codemode snapshot calls to the newest 200 with omittedCalls', () => {
  const calls = Array.from({ length: CODEMODE_SNAPSHOT_CALL_LIMIT + 50 }, (_, index) => ({
    id: `call-1/${index + 1}`,
    name: 'read',
    args: '{}',
    status: 'ok',
  }))
  const projected = toClientAgentEvent({
    type: 'tool_execution_update',
    toolCallId: 'call-1',
    toolName: 'codemode',
    args: { code: 'big' },
    partialResult: { content: [], details: { calls } },
  })
  assert.equal(projected.partialResult.details.calls.length, CODEMODE_SNAPSHOT_CALL_LIMIT)
  assert.equal(projected.partialResult.details.omittedCalls, 50)
  assert.equal(projected.partialResult.details.calls[0].id, 'call-1/51')
  assert.equal(calls.length, CODEMODE_SNAPSHOT_CALL_LIMIT + 50)

  const small = { content: [], details: { calls: calls.slice(0, 2) } }
  assert.strictEqual(truncateCodemodeSnapshot(small), small)
})

test('passes through process, checkpoint, compaction, retry, queue and error events', () => {
  const events = [
    { type: 'process_update', process: { id: 'p1', status: 'running', content: 'working', progress: 30 } },
    { type: 'process_end', process: { id: 'p1', status: 'completed', content: 'done' } },
    {
      type: 'turn_checkpoint',
      sessionId: 's1',
      afterEntryId: 'e2',
      oid: 't1',
      parent: 'b0',
      turn: 1,
      files: [{ filePath: '/a.txt', status: 'modified' }],
    },
    { type: 'compaction_start', reason: 'manual' },
    { type: 'compaction_end', reason: 'manual', result: { tokensBefore: 100, estimatedTokensAfter: 20 } },
    { type: 'retry_scheduled', attempt: 1, maxRetries: 3, delayMs: 2000 },
    { type: 'queue_update', queuedMessages: { steering: [], followUp: [{ text: 'next' }] } },
    { type: 'error', code: 'provider_error', message: 'failed', retryable: false, source: 'quickpi' },
    { type: 'agent_start' },
    { type: 'connected', sessionId: 's1', isStreaming: false, running: false },
  ]
  for (const event of events) {
    assert.deepEqual(toClientAgentEvent(event), event)
  }
  assert.deepEqual(toClientAgentEvents([...events, { type: 'turn_start' }, { type: 'nope' }]), events)
})

test('clips oversized fields and enforces the event byte budget without losing ids', () => {
  assert.equal(MAX_EVENT_TEXT_CHARS, 64 * 1024)
  const result = toClientAgentEvent({
    type: 'tool_execution_update',
    toolCallId: 'call-big',
    toolName: 'bash',
    partialResult: { content: [{ type: 'text', text: 'x'.repeat(MAX_EVENT_TEXT_CHARS + 1000) }] },
  })
  assert.equal(result.toolCallId, 'call-big')
  assert.equal(result.toolName, 'bash')
  assert.equal(result.truncated, true)
  assert.equal(result.partialResult.truncated, true)
  assert.ok(result.partialResult.content[0].text.length <= MAX_EVENT_TEXT_CHARS + 20)
  assert.match(result.partialResult.content[0].text, /truncated/)

  const manyBlocks = Array.from({ length: 20 }, () => ({
    type: 'text',
    text: 'y'.repeat(MAX_EVENT_TEXT_CHARS),
  }))
  const huge = clipLargePayload({
    type: 'message_end',
    message: { role: 'assistant', content: manyBlocks, stopReason: 'stop' },
  })
  assert.equal(huge.type, 'message_end')
  assert.equal(huge.truncated, true)
  assert.ok(Buffer.byteLength(JSON.stringify(huge)) <= MAX_EVENT_BYTES)

  const image = toClientAgentEvent({
    type: 'message_end',
    message: {
      role: 'assistant',
      content: [{
        type: 'image',
        source: { type: 'base64', media_type: 'image/png', data: 'A'.repeat(MAX_EVENT_TEXT_CHARS + 5000) },
      }],
    },
  })
  assert.equal(image.message.content[0].type, 'image')
  assert.equal(image.message.content[0].source.type, 'base64')
  assert.ok(image.message.content[0].source.data.length <= MAX_EVENT_TEXT_CHARS + 20)
  assert.equal(image.truncated, true)
})

test('signature helpers do not mutate and snapshot helper matches identity', () => {
  const block = { type: 'text', text: 'a', textSignature: 's' }
  assert.deepEqual(withoutContentSignatures(block), { type: 'text', text: 'a' })
  assert.equal(block.textSignature, 's')
  const message = assistant('x')
  assert.strictEqual(withoutMessageSignatures(message), message)

  const snapshot = assistant('partial')
  const update = {
    type: 'message_update',
    message: snapshot,
    assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: 'x' },
  }
  assert.equal(isEventIncludedInSnapshot(update, snapshot), true)
  assert.equal(isEventIncludedInSnapshot({ ...update, message: { ...snapshot } }, snapshot), false)
  assert.equal(isEventIncludedInSnapshot({ type: 'message_end', message: snapshot }, snapshot), false)
})

test('keeps prompt settlement events for the client lifecycle', () => {
  const settled = toClientAgentEvent({ type: 'agent_settled', aborted: true })
  assert.deepEqual(settled, { type: 'agent_settled', aborted: true })
  const done = toClientAgentEvent({ type: 'prompt_done', aborted: false })
  assert.deepEqual(done, { type: 'prompt_done', aborted: false })
  const error = toClientAgentEvent({ type: 'prompt_error', errorMessage: 'aborted' })
  assert.deepEqual(error, { type: 'prompt_error', errorMessage: 'aborted' })
})
