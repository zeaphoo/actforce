import assert from 'node:assert/strict'
import test from 'node:test'
import { formatTurnDuration, getTurnDurationMs } from './turn-duration.js'

const user = (timestamp) => ({ role: 'user', content: 'hi', timestamp })
const reply = (timestamp, durationMs, stopReason = 'toolUse') => ({
  role: 'assistant',
  content: [],
  model: 'm',
  provider: 'p',
  timestamp,
  durationMs,
  stopReason,
})
const result = (timestamp) => ({ role: 'toolResult', toolCallId: 'c', content: [], timestamp })

test('a turn runs from the user message until its last response ended', () => {
  const messages = [user(1000), reply(1200, 3000), result(4500), reply(4600, 2400, 'stop')]
  assert.equal(getTurnDurationMs(messages, 0, messages.length), 6000)
})

test('only the messages before the next anchor belong to the turn', () => {
  const messages = [user(1000), reply(1100, 900, 'stop'), user(10000), reply(10100, 5000, 'stop')]
  assert.equal(getTurnDurationMs(messages, 0, 2), 1000)
  assert.equal(getTurnDurationMs(messages, 2, 4), 5100)
})

test('a tool result after the last response, as in an aborted turn, ends the turn', () => {
  const messages = [user(1000), reply(1100, 900), result(8000)]
  assert.equal(getTurnDurationMs(messages, 0, messages.length), 7000)
})

test('falls back to timestamp differences when durationMs is missing', () => {
  const messages = [user(1000), reply(1100, 900, 'stop'), result(2100), reply(2200, undefined, 'stop')]
  assert.equal(getTurnDurationMs(messages, 0, messages.length), 1200)
  assert.equal(getTurnDurationMs([user(undefined), reply(1100, 900, 'stop')], 0, 2), undefined)
  assert.equal(getTurnDurationMs([user(1000)], 0, 1), undefined)
  assert.equal(getTurnDurationMs([], 0, 0), undefined)
})

test('a run an extension message started later is timed from that message, not the answer', () => {
  const trigger = (timestamp) => ({ role: 'custom', customType: 'file-trigger', content: 'x', display: true, timestamp })
  const messages = [user(1000), reply(1100, 900, 'stop'), trigger(3600000), reply(3600050, 2000, 'stop')]
  assert.equal(getTurnDurationMs(messages, 0, messages.length), 3050)
  const late = [user(1000), reply(1100, 900, 'stop'), trigger(1500)]
  assert.equal(getTurnDurationMs(late, 0, late.length), 1000)
})

test('durations read in whole seconds, then minutes and hours', () => {
  assert.equal(formatTurnDuration(0), '0s')
  assert.equal(formatTurnDuration(14900), '14s')
  assert.equal(formatTurnDuration(185000), '3m 5s')
  assert.equal(formatTurnDuration(3725000), '1h 2m 5s')
  assert.equal(formatTurnDuration(-50), '0s')
  assert.equal(formatTurnDuration(Number.NaN), '0s')
})
