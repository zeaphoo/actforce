import assert from 'node:assert/strict'
import test from 'node:test'
import {
  buildSlashCommands,
  filterSlashCommands,
  findSlashCommand,
  lastAssistantText,
  parseSlashCompletion,
  parseSlashInput,
} from './slash-commands.js'

test('parses leading slash commands and args', () => {
  assert.deepEqual(parseSlashInput('/compact'), {
    name: 'compact', rawName: 'compact', args: '', raw: '/compact',
  })
  assert.deepEqual(parseSlashInput('/compact keep API notes'), {
    name: 'compact', rawName: 'compact', args: 'keep API notes', raw: '/compact keep API notes',
  })
  assert.equal(parseSlashInput(' /compact'), null)
  assert.equal(parseSlashInput('/ compact'), null)
  assert.equal(parseSlashInput('hello /compact'), null)
  assert.equal(parseSlashInput('/'), null)
})

test('slash completion only applies to the leading command word', () => {
  assert.deepEqual(parseSlashCompletion('/co', 3), {
    start: 0, end: 3, query: 'co', raw: '/co',
  })
  assert.equal(parseSlashCompletion('/compact', 8).query, 'compact')
  assert.equal(parseSlashCompletion('/compact keep', 13), null)
  assert.equal(parseSlashCompletion('/compact ', 9), null)
  assert.equal(parseSlashCompletion('hi /co', 6), null)
  assert.equal(parseSlashCompletion('/co', 0), null)
})

test('builds built-ins plus enabled skills/prompts and filters by query', () => {
  const items = buildSlashCommands({
    skills: [
      { id: 's1', name: 'Review Code', is_enabled: true, content: 'Review the diff' },
      { id: 's2', name: 'Disabled', is_enabled: false, content: 'nope' },
    ],
    prompts: [
      { id: 'p1', title: 'Summarize', is_enabled: true, prompt: 'Summarize this', description: 'Short summary' },
      { id: 'p2', title: 'Off', is_enabled: false, prompt: 'hidden' },
    ],
  })
  assert.ok(items.some((item) => item.name === 'compact' && item.action === 'compact'))
  assert.ok(items.some((item) => item.name === 'auto-compact' && item.requiresArgs))
  assert.ok(items.some((item) => item.name === 'session' && item.allowWhileRunning))
  assert.ok(items.some((item) => item.name === 'copy' && item.allowWhileRunning))
  assert.ok(items.some((item) => item.name === 'clone'))
  const skill = items.find((item) => item.group === 'skills' && item.name === 'review-code')
  assert.equal(skill.insertText, 'Review the diff')
  const prompt = items.find((item) => item.group === 'prompts' && item.name === 'summarize')
  assert.equal(prompt.insertText, 'Summarize this')
  assert.ok(!items.some((item) => item.name === 'disabled' || item.name === 'off'))

  const filtered = filterSlashCommands(items, 'comp')
  assert.equal(filtered[0].name, 'compact')
  assert.ok(filtered.some((item) => item.name === 'auto-compact'))
  assert.deepEqual(filterSlashCommands(items, 'review').map((item) => item.name), ['review-code'])
  assert.equal(findSlashCommand(items, 'COPY').action, 'copy')
  assert.equal(findSlashCommand(items, 'copy'), findSlashCommand(items, 'COPY'))
})

test('extracts the last assistant answer text for /copy', () => {
  const messages = [
    { role: 'assistant', content: [{ type: 'text', text: 'first' }] },
    { role: 'user', content: 'question' },
    {
      role: 'assistant',
      content: [
        { type: 'thinking', thinking: 'hmm' },
        { type: 'toolCall', toolCallId: 't1' },
        { type: 'text', text: 'final answer' },
      ],
    },
  ]
  assert.equal(lastAssistantText(messages), 'final answer')
  assert.equal(lastAssistantText(messages, { role: 'assistant', content: [{ type: 'text', text: 'streaming' }] }), 'streaming')
  assert.equal(lastAssistantText([{ role: 'user', content: 'hi' }]), '')
})
