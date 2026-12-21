import assert from 'node:assert/strict'
import test from 'node:test'
import {
  createSessionViewCache,
  estimateSessionSnapshotBytes,
} from './session-view-cache.js'

const snapshot = (id, revision = '1:1:a') => ({
  info: { id, name: `Session ${id}` },
  snapshotRevision: revision,
  context: {
    messages: [{ role: 'user', content: `hello ${id}` }],
    entryIds: ['e1'],
  },
})

test('LRU caches at most 8 sessions and evicts the least recently used', () => {
  const cache = createSessionViewCache({ now: () => 1000 })
  for (let i = 0; i < 8; i += 1) {
    assert.equal(cache.set(`s${i}`, snapshot(`s${i}`)), true)
  }
  // Touch s0 so s1 becomes the oldest.
  assert.ok(cache.get('s0'))
  cache.set('s8', snapshot('s8'))
  assert.equal(cache.stats().size, 8)
  assert.equal(cache.has('s1'), false)
  assert.equal(cache.has('s0'), true)
  assert.equal(cache.has('s8'), true)
})

test('respects byte budget and rejects a single oversized snapshot', () => {
  const small = snapshot('small')
  const size = estimateSessionSnapshotBytes(small)
  const cache = createSessionViewCache({ maxBytes: size * 2 + 32 })
  assert.equal(cache.set('a', small), true)
  assert.equal(cache.set('b', small), true)
  assert.equal(cache.set('c', small), true)
  assert.ok(cache.stats().size <= 2)
  assert.ok(cache.stats().totalBytes <= size * 2 + 32)

  const tiny = createSessionViewCache({ maxBytes: 10 })
  assert.equal(tiny.set('huge', small), false)
  assert.equal(tiny.has('huge'), false)
})

test('TTL uses the injected clock and refreshes on set', () => {
  let now = 0
  const cache = createSessionViewCache({ now: () => now, ttlMs: 10 * 60 * 1000 })
  cache.set('s1', snapshot('s1'))
  now = 9 * 60 * 1000
  assert.ok(cache.get('s1'))
  now = 10 * 60 * 1000
  assert.equal(cache.get('s1'), null)
  assert.equal(cache.has('s1'), false)

  cache.set('s2', snapshot('s2'))
  now = 19 * 60 * 1000
  cache.set('s2', snapshot('s2', '2:2:b'))
  now = 20 * 60 * 1000
  assert.ok(cache.get('s2'))
})

test('invalidate and revision metadata behave predictably', () => {
  const cache = createSessionViewCache()
  cache.set('s1', snapshot('s1', '7:2:z'))
  const entry = cache.getEntry('s1')
  assert.equal(entry.revision, '7:2:z')
  assert.equal(cache.delete('s1'), true)
  assert.equal(cache.invalidate('s1'), false)
  assert.equal(cache.get('s1'), null)
})
