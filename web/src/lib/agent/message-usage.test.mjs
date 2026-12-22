import assert from 'node:assert/strict'
import test from 'node:test'
import { formatUsageParts } from './message-usage.js'

test('usage parts format input, output, cache read and cache write like pi-star', () => {
  const parts = formatUsageParts({
    input: 1200,
    output: 567,
    cacheRead: 8900,
    cacheWrite: 12,
    cost: { total: 0 },
  })
  assert.deepEqual(parts, [
    { key: 'input', icon: 'up', text: '1.2k', titleKey: 'chat.usage.input' },
    { key: 'output', icon: 'down', text: '567', titleKey: 'chat.usage.output' },
    { key: 'cacheRead', icon: null, text: 'R8.9k', titleKey: 'chat.usage.cacheRead' },
    { key: 'cacheWrite', icon: null, text: 'W12', titleKey: 'chat.usage.cacheWrite' },
  ])
})

test('usage parts skip zero/missing fields and accept snake_case cache keys', () => {
  assert.deepEqual(formatUsageParts(null), [])
  assert.deepEqual(formatUsageParts({ input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }), [])
  assert.deepEqual(
    formatUsageParts({ cache_read: 1500, cache_write: 2000 }),
    [
      { key: 'cacheRead', icon: null, text: 'R1.5k', titleKey: 'chat.usage.cacheRead' },
      { key: 'cacheWrite', icon: null, text: 'W2k', titleKey: 'chat.usage.cacheWrite' },
    ],
  )
})
