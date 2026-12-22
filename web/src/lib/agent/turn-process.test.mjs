import assert from 'node:assert/strict'
import test from 'node:test'
import { buildProcessItems, findFinalAssistantIndex } from './turn-process.js'

function assistant(entryId, content, extra = {}) {
  return {
    role: 'assistant',
    entryId,
    content,
    timestamp: extra.timestamp ?? 2000,
    ...extra,
  }
}

test('findFinalAssistantIndex picks the last assistant message', () => {
  const messages = [
    { role: 'user', content: 'hi' },
    assistant('a1', [{ type: 'text', text: 'first' }]),
    { role: 'toolResult', toolCallId: 't1' },
    assistant('a2', [{ type: 'text', text: 'last' }]),
    { role: 'custom', customType: 'actforce:process', content: 'x', display: true },
  ]
  assert.equal(findFinalAssistantIndex(messages, -1, messages.length), 3)
  assert.equal(findFinalAssistantIndex([{ role: 'user' }], -1, 1), -1)
})

test('splits the final assistant while keeping all earlier assistant blocks in process', () => {
  const messages = [
    { role: 'user', content: 'do it', entryId: 'u1', timestamp: 1000 },
    assistant('a1', [
      { type: 'thinking', thinking: 'plan' },
      { type: 'text', text: 'I will inspect first.' },
      { type: 'toolCall', toolCallId: 'c1', toolName: 'read', input: { path: 'a' } },
    ], { timestamp: 1200 }),
    { role: 'toolResult', toolCallId: 'c1', toolName: 'read', content: [{ type: 'text', text: 'ok' }], timestamp: 1400 },
    assistant('a2', [
      { type: 'thinking', thinking: 'almost done' },
      { type: 'text', text: 'Intermediate note.' },
      { type: 'toolCall', toolCallId: 'c2', toolName: 'write', input: { path: 'b' } },
      { type: 'text', text: 'Final answer.' },
    ], { timestamp: 2000 }),
  ]
  const result = buildProcessItems(messages, {
    toolResultsMap: new Map(messages.filter((m) => m.role === 'toolResult').map((m) => [m.toolCallId, m])),
  })
  assert.equal(result.messageCount, 2)
  assert.equal(result.toolCallCount, 2)
  assert.equal(result.stepCount, 6)
  assert.deepEqual(result.items.map((item) => item.kind), [
    'thinking', 'text', 'tool', 'thinking', 'text', 'tool',
  ])
  // The final assistant's trailing answer block is not in the process.
  assert.equal(result.items.some((item) => item.text === 'Final answer.'), false)
  assert.equal(result.items[1].text, 'I will inspect first.')
  assert.equal(result.items[1].entryId, 'a1')
  assert.equal(result.items[1].blockIndex, 1)
  assert.equal(result.items[2].step.status, 'success')
  assert.equal(result.items[2].entryId, 'a1')
  assert.equal(result.items[2].blockIndex, 2)
  assert.equal(result.items[2].step.durationMs, 200)
  // Final assistant process item keeps its entry id / original block index.
  assert.equal(result.items[5].entryId, 'a2')
  assert.equal(result.items[5].blockIndex, 2)
  assert.deepEqual(result.processEntryIds, ['a1', 'a2'])
})

test('a final assistant with only an answer contributes no process item', () => {
  const messages = [
    { role: 'user', content: 'hi' },
    assistant('a1', [{ type: 'text', text: 'Hello!' }]),
  ]
  const result = buildProcessItems(messages)
  assert.equal(result.items.length, 0)
  assert.equal(result.messageCount, 0)
  assert.equal(result.stepCount, 0)
})

test('process text is not truncated and custom/bash rows keep entry ids', () => {
  const longText = 'line '.repeat(200)
  const messages = [
    { role: 'user', content: 'go' },
    assistant('a1', [
      { type: 'text', text: longText },
      { type: 'image', source: { url: '/pic.png' } },
    ]),
    assistant('a2', [{ type: 'text', text: 'Final.' }]),
    { role: 'custom', customType: 'actforce:process', content: 'step run', display: true, entryId: 'p1', details: { id: 'p1', status: 'running', progress: 40 } },
    { role: 'custom', customType: 'compaction', content: 'summary of earlier', display: true, entryId: 'cmp1' },
    { role: 'bashExecution', command: 'echo hi', output: 'hi', exitCode: 0, entryId: 'b1' },
    { role: 'custom', customType: 'actforce:subagent-notification', content: 'done', display: true, entryId: 'n1' },
  ]
  const result = buildProcessItems(messages, { finalAssistantIndex: 2 })
  assert.equal(result.items[0].kind, 'text')
  assert.equal(result.items[0].text, longText)
  assert.equal(result.items[0].blockIndex, 0)
  assert.equal(result.items[1].kind, 'image')
  assert.equal(result.items[1].blockIndex, 1)
  assert.equal(result.items[2].kind, 'process')
  assert.equal(result.items[2].entryId, 'p1')
  assert.equal(result.items[3].kind, 'compaction')
  assert.equal(result.items[3].entryId, 'cmp1')
  assert.equal(result.items[4].kind, 'bash')
  assert.equal(result.items[4].entryId, 'b1')
  // Subagent notifications are rendered as report cards, not process rows.
  assert.equal(result.items.length, 5)
})

test('tool status derives running, interrupted and live running states', () => {
  const base = assistant('a1', [
    { type: 'toolCall', toolCallId: 'live', toolName: 'bash', input: { command: 'sleep 1' } },
    { type: 'toolCall', toolCallId: 'missing', toolName: 'read', input: { path: 'x' } },
  ])
  const live = buildProcessItems([{ role: 'user', content: 'run' }, base], {
    finalAssistantIndex: 1,
    runningIds: new Set(['live']),
    activePhase: { kind: 'running_tools', tools: [{ id: 'live', name: 'bash' }] },
    isThreadRunning: true,
  })
  assert.equal(live.items[0].step.status, 'running')
  assert.equal(live.items[1].step.status, 'running')

  const settled = buildProcessItems([{ role: 'user', content: 'run' }, base], {
    finalAssistantIndex: 1,
    isThreadRunning: false,
  })
  assert.equal(settled.items[0].step.status, 'interrupted')
  assert.equal(settled.items[1].step.status, 'interrupted')
})
