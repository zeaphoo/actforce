import assert from 'node:assert/strict'
import test from 'node:test'
import {
  MAX_RECENT_EVENTS,
  appendRecentEvent,
  appendRecentGap,
  normalizeChannelMap,
  normalizeConnectionSnapshot,
  redactValue,
  summarizeStreamEvent,
} from './connection-diagnostics.js'

test('recent event ring keeps the newest 50 entries without mutating input', () => {
  let log = []
  for (let index = 0; index < 70; index += 1) {
    log = appendRecentEvent(log, { seq: index })
  }
  assert.equal(log.length, MAX_RECENT_EVENTS)
  assert.equal(log[0].seq, 20)
  assert.equal(log[log.length - 1].seq, 69)

  const capped = appendRecentEvent([{ seq: 1 }, { seq: 2 }], { seq: 3 }, 2)
  assert.deepEqual(capped, [{ seq: 2 }, { seq: 3 }])
  // Small explicit limits and bad input stay safe.
  assert.equal(appendRecentGap(null, { kind: 'gap' }, 1).length, 1)
})

test('event summaries redact secrets and clip large payloads', () => {
  const secretValue = 's'.repeat(400)
  const event = summarizeStreamEvent(
    {
      channel: 'agent:s1',
      seq: 12,
      time: 1000,
      data: {
        type: 'message_update',
        assistantMessageEvent: { type: 'text_delta', delta: 'hi' },
        apiKey: 'should-not-leak',
        authorization: 'Bearer abc',
        nested: { token: 'secret', text: secretValue },
        items: Array.from({ length: 20 }, (_, index) => index),
      },
    },
    { maxStringLength: 40 },
  )
  assert.equal(event.type, 'message_update')
  assert.equal(event.subtype, 'text_delta')
  assert.equal(event.seq, 12)
  assert.equal(event.channel, 'agent:s1')
  assert.equal(event.time, 1000)
  assert.equal(event.detail.apiKey, '[redacted]')
  assert.equal(event.detail.authorization, '[redacted]')
  assert.equal(event.detail.nested.token, '[redacted]')
  assert.ok(event.detail.nested.text.length < secretValue.length)
  assert.match(event.detail.nested.text, /chars\)$/)
  assert.ok(event.detail.items.length <= 7)
  assert.ok(event.bytes > 0)
  // The redactor itself also clips long strings and sensitive keys.
  const redacted = redactValue({ password: 'x', long: 'y'.repeat(100) }, { maxStringLength: 10 })
  assert.equal(redacted.password, '[redacted]')
  assert.ok(redacted.long.length < 100)
})

test('snapshot normalization bounds logs and normalizes channels and status', () => {
  const raw = {
    status: 'idle',
    sharedMode: 'follower',
    reconnectCount: '3',
    shared: { leaderId: 'tab-leader', tabId: 'tab-me' },
    channels: new Map([
      ['agent:s2', { cursor: 9, lastSeq: 12, subscribed: true, connectedOnce: true }],
      ['sessions:status', { cursor: null, lastSeq: 4, subscribed: false }],
    ]),
    events: Array.from({ length: 60 }, (_, index) => ({
      type: 'message_update',
      seq: index + 1,
      channel: 'agent:s2',
      time: 100 + index,
      bytes: 10,
      detail: { delta: 'x' },
    })),
    gaps: [
      { kind: 'gap', channel: 'agent:s2', from: 1, to: 5, reason: 'cursor_too_old', time: 50 },
      { kind: 'resync', channel: 'agent:s2', reason: 'reconnect', time: 60 },
    ],
  }
  const snapshot = normalizeConnectionSnapshot(raw, { now: 500 })
  assert.equal(snapshot.status, 'closed')
  assert.equal(snapshot.sharedMode, 'follower')
  assert.equal(snapshot.reconnectCount, 3)
  assert.deepEqual(Object.keys(snapshot.channels), ['agent:s2', 'sessions:status'])
  assert.equal(snapshot.channels['agent:s2'].cursor, 9)
  assert.equal(snapshot.channels['agent:s2'].lastSeq, 12)
  assert.equal(snapshot.channels['agent:s2'].subscribed, true)
  assert.equal(snapshot.channels['sessions:status'].cursor, null)
  assert.equal(snapshot.events.length, MAX_RECENT_EVENTS)
  assert.equal(snapshot.events[0].seq, 11)
  assert.equal(snapshot.events[snapshot.events.length - 1].seq, 60)
  assert.equal(snapshot.gaps.length, 2)
  assert.equal(snapshot.gaps[0].kind, 'gap')
  assert.equal(snapshot.gaps[1].kind, 'resync')
  assert.equal(snapshot.shared.leaderId, 'tab-leader')
  assert.equal(snapshot.shared.tabId, 'tab-me')

  // Invalid/empty input still produces a usable snapshot.
  const empty = normalizeConnectionSnapshot(null, { now: 42 })
  assert.equal(empty.status, 'closed')
  assert.equal(empty.sharedMode, 'none')
  assert.deepEqual(empty.channels, {})
  assert.deepEqual(empty.events, [])
  assert.deepEqual(empty.gaps, [])
  assert.equal(empty.at, 42)

  const fromArray = normalizeChannelMap([
    { channel: 'agent:b', lastSeq: -5, subscribed: 1 },
    ['agent:a', { cursor: 2 }],
  ])
  assert.deepEqual(Object.keys(fromArray), ['agent:a', 'agent:b'])
  assert.equal(fromArray['agent:b'].lastSeq, 0)
  assert.equal(fromArray['agent:b'].subscribed, true)
})
