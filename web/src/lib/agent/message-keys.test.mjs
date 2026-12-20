import assert from 'node:assert/strict'
import test from 'node:test'
import { carryMessageKeys, messageRenderKeys } from './message-keys.js'

const user = (text, timestamp = 1) => ({ role: 'user', content: text, timestamp })
const assistant = (text, timestamp = 2) => ({
  role: 'assistant',
  content: [{ type: 'text', text }],
  timestamp,
})

test('messageRenderKeys uses entry ids for loaded messages and live place keys for extras', () => {
  const aliases = new Map([['e2', 'live:old:0']])
  assert.deepEqual(
    messageRenderKeys(['e1', 'e2'], 2, aliases),
    ['e1', 'live:old:0'],
  )
  assert.deepEqual(
    messageRenderKeys(['e1', 'e2'], 4, aliases),
    ['e1', 'live:old:0', 'live:e2:0', 'live:e2:1'],
  )
  assert.deepEqual(
    messageRenderKeys([], 2, new Map()),
    ['live::0', 'live::1'],
  )
})

test('carryMessageKeys hands live keys to matching appended entries', () => {
  const previous = {
    messages: [user('hello'), assistant('hi')],
    entryIds: ['e1', 'e2'],
    aliases: new Map(),
  }
  // Before the reload: loaded entries + live optimistic user prompt.
  const liveMessages = [...previous.messages, user('next prompt', 3)]
  assert.deepEqual(
    messageRenderKeys(previous.entryIds, liveMessages.length, previous.aliases),
    ['e1', 'e2', 'live:e2:0'],
  )

  const previousLive = {
    messages: liveMessages,
    entryIds: ['e1', 'e2'],
    aliases: new Map(),
  }
  const next = {
    messages: [...liveMessages],
    entryIds: ['e1', 'e2', 'e3'],
  }
  const aliases = carryMessageKeys(previousLive, next)
  assert.deepEqual([...aliases], [['e3', 'live:e2:0']])
  assert.deepEqual(
    messageRenderKeys(next.entryIds, next.messages.length, aliases),
    ['e1', 'e2', 'live:e2:0'],
  )
  // The previous object was not mutated.
  assert.equal(previous.aliases.size, 0)
})

test('carryMessageKeys keeps surviving aliases and stops at the first mismatch', () => {
  const previous = {
    messages: [user('a'), assistant('b'), user('c', 3), assistant('d', 4)],
    entryIds: ['e1', 'e2'],
    aliases: new Map([
      ['e1', 'alias:e1'],
      ['old', 'alias:old'],
    ]),
  }
  // Loaded entries match; live messages at positions 2/3 do not match, so
  // only the still-loaded alias survives.
  const next = {
    messages: [user('a'), assistant('b'), user('other', 3), assistant('changed', 4)],
    entryIds: ['e1', 'e2', 'e3', 'e4'],
  }
  const aliases = carryMessageKeys(previous, next)
  assert.deepEqual([...aliases], [['e1', 'alias:e1']])

  // Matching timestamp on the first live message carries just that one.
  const nextPartial = {
    messages: [user('x'), assistant('y'), user('c', 3), assistant('replaced', 99)],
    entryIds: ['e1', 'e2', 'e3', 'e4'],
  }
  const partialAliases = carryMessageKeys(previous, nextPartial)
  assert.deepEqual([...partialAliases], [
    ['e1', 'alias:e1'],
    ['e3', 'live:e2:0'],
  ])
})

test('carryMessageKeys matches user messages by userMessageKey and custom by type', () => {
  const previous = {
    messages: [
      user('same text'),
      { role: 'custom', customType: 'actforce:process', content: 'step', display: true },
    ],
    entryIds: [],
    aliases: new Map(),
  }
  const next = {
    messages: [
      {
        role: 'user',
        content: [{ type: 'text', text: 'same text' }],
        timestamp: 99,
      },
      { role: 'custom', customType: 'actforce:process', content: 'updated', display: true },
    ],
    entryIds: ['e1', 'e2'],
  }
  const aliases = carryMessageKeys(previous, next)
  assert.deepEqual([...aliases], [
    ['e1', 'live::0'],
    ['e2', 'live::1'],
  ])
})

test('carryMessageKeys survives a replacement where the anchor is gone', () => {
  const previous = {
    messages: [user('old')],
    entryIds: ['e1'],
    aliases: new Map([['e1', 'alias:e1']]),
  }
  const next = { messages: [user('different')], entryIds: ['e9'] }
  const aliases = carryMessageKeys(previous, next)
  assert.equal(aliases.size, 0)
})
