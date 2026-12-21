import assert from 'node:assert/strict'
import test from 'node:test'
import {
  countUserTurns,
  extractAssistantOutline,
  extractMinimapOutline,
} from './minimap-outline.js'

test('extracts user turns and assistant markdown/HTML headings', () => {
  const messages = [
    { role: 'user', entryId: 'u1', content: 'First question\nwith a second line' },
    {
      role: 'assistant',
      entryId: 'a1',
      content: [{
        type: 'text',
        text: '# Plan\n\nSome intro paragraph.\n\n## Steps\n```\n# not a heading\n```\n<h3>Done</h3>',
      }],
    },
    { role: 'user', entryId: 'u2', content: 'Follow up' },
    { role: 'assistant', entryId: 'a2', content: [{ type: 'text', text: 'Just a paragraph answer.' }] },
  ]
  const outline = extractMinimapOutline(messages)
  assert.equal(outline.turnCount, 2)
  assert.deepEqual(outline.items.map((item) => [item.kind, item.label, item.entryId]), [
    ['user', 'First question with a second line', 'u1'],
    ['heading', 'Plan', 'a1'],
    ['heading', 'Steps', 'a1'],
    ['heading', 'Done', 'a1'],
    ['user', 'Follow up', 'u2'],
    ['paragraph', 'Just a paragraph answer.', 'a2'],
  ])
})

test('assistant without headings falls back to first paragraph only', () => {
  const items = extractAssistantOutline('First line wraps\nonto next line.\n\nSecond paragraph.', {
    entryId: 'a1',
    messageIndex: 2,
  })
  assert.deepEqual(items, [{
    id: 'paragraph:a1:0',
    kind: 'paragraph',
    label: 'First line wraps onto next line.',
    entryId: 'a1',
    messageIndex: 2,
  }])
})

test('handles empty input, truncation and turn counting', () => {
  assert.deepEqual(extractAssistantOutline('   '), [])
  assert.equal(countUserTurns([{ role: 'user' }, { role: 'assistant' }, { role: 'user' }]), 2)
  const messages = [
    { role: 'user', entryId: 'u1', content: 'one' },
    { role: 'user', entryId: 'u2', content: 'two' },
    { role: 'user', entryId: 'u3', content: 'three' },
  ]
  const outline = extractMinimapOutline(messages, { maxItems: 2 })
  assert.equal(outline.truncated, true)
  assert.deepEqual(outline.items.map((item) => item.label), ['two', 'three'])
})
