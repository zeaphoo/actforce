import assert from 'node:assert/strict'
import test from 'node:test'
import { getFinalAnswerViews, keepWrittenFiles } from './turn-views.js'

function finalAssistant() {
  return {
    role: 'assistant',
    provider: 'test',
    model: 'test-model',
    usage: { input: 1, output: 2 },
    content: [
      { type: 'thinking', thinking: 'Plan' },
      { type: 'toolCall', toolCallId: 't1', toolName: 'write', input: { path: 'a.txt' } },
      { type: 'text', text: 'Done.' },
    ],
  }
}

test('splits a final assistant message into its process part and its answer', () => {
  const message = finalAssistant()
  const views = getFinalAnswerViews(new WeakMap(), message)

  assert.deepEqual(views.answer.content, [message.content[2]])
  assert.deepEqual(views.answer.usage, message.usage)
  assert.deepEqual(views.process.content, message.content.slice(0, 2))
  assert.equal(views.process.usage, undefined)
  assert.notEqual(views.answer, message)
})

test('hands every render the same copies of an unchanged message', () => {
  const cache = new WeakMap()
  const message = finalAssistant()
  const first = getFinalAnswerViews(cache, message)
  const again = getFinalAnswerViews(cache, message)

  assert.equal(again, first)
  assert.equal(again.answer, first.answer)
  assert.equal(again.process, first.process)
  assert.notEqual(getFinalAnswerViews(cache, { ...message }).answer, first.answer)
})

test('returns no answer for a message with only process blocks', () => {
  const message = {
    role: 'assistant',
    content: [
      { type: 'thinking', thinking: 'Plan' },
      { type: 'toolCall', toolCallId: 't1', toolName: 'bash', input: {} },
    ],
  }
  const views = getFinalAnswerViews(new WeakMap(), message)
  assert.equal(views.answer, null)
  assert.deepEqual(views.process.content, message.content)
})

test('keeps a provider error or truncation as an answer-less final view', () => {
  const errorMessage = { role: 'assistant', content: [], stopReason: 'error', errorMessage: 'boom' }
  assert.deepEqual(getFinalAnswerViews(new WeakMap(), errorMessage).answer.content, [])
  const truncated = { role: 'assistant', content: [], stopReason: 'length' }
  assert.equal(getFinalAnswerViews(new WeakMap(), truncated).answer.stopReason, 'length')
})

test('keeps the written-files list while the turn wrote the same files', () => {
  const views = getFinalAnswerViews(new WeakMap(), finalAssistant())
  const first = keepWrittenFiles(views, [{ filePath: '/p/a.txt' }])

  assert.equal(keepWrittenFiles(views, [{ filePath: '/p/a.txt' }]), first)
  const changed = [{ filePath: '/p/a.txt' }, { filePath: '/p/b.txt' }]
  assert.equal(keepWrittenFiles(views, changed), changed)
  assert.equal(keepWrittenFiles(views, []).length, 0)
})
