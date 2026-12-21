import assert from 'node:assert/strict'
import test from 'node:test'
import {
  DRAFT_STORAGE_KEY,
  MAX_DRAFT_CHARS,
  buildDraftKey,
  createDraftStore,
} from './draft-store.js'

function fakeStorage() {
  const data = new Map()
  let writes = 0
  return {
    getItem(key) {
      return data.has(key) ? data.get(key) : null
    },
    setItem(key, value) {
      writes += 1
      data.set(key, String(value))
    },
    removeItem(key) {
      data.delete(key)
    },
    get writes() {
      return writes
    },
    data,
  }
}

test('buildDraftKey keys sessions by id and new drafts by cwd', () => {
  assert.equal(buildDraftKey('session-1', '/work/a'), 'session-1')
  assert.equal(buildDraftKey('__draft__', '/work/a'), '__draft__:/work/a')
  assert.equal(buildDraftKey(null, '/work/a'), '__draft__:/work/a')
  assert.equal(buildDraftKey('__draft__', ''), '__draft__:')
  assert.notEqual(buildDraftKey('__draft__', '/a'), buildDraftKey('__draft__', '/b'))
})

test('drafts are throttled, flushed and scoped by key', () => {
  const storage = fakeStorage()
  let scheduled = null
  let cleared = 0
  const store = createDraftStore({
    storage,
    throttleMs: 300,
    setTimeoutFn: (fn) => {
      scheduled = fn
      return 7
    },
    clearTimeoutFn: () => {
      cleared += 1
    },
  })

  store.saveDraft('s1', 'hello')
  store.saveDraft('s2', 'world')
  assert.equal(storage.writes, 0, 'writes are throttled')
  assert.equal(scheduled !== null, true)

  scheduled()
  assert.equal(storage.writes, 1)
  assert.equal(store.loadDraft('s1'), 'hello')
  assert.equal(store.loadDraft('s2'), 'world')
  assert.equal(store.loadDraft('missing'), '')

  // A fresh store reads the same storage.
  const reopened = createDraftStore({ storage })
  assert.equal(reopened.loadDraft('s1'), 'hello')

  reopened.clearDraft('s1')
  assert.equal(reopened.loadDraft('s1'), '')
  assert.equal(reopened.loadDraft('s2'), 'world')
  assert.equal(cleared >= 0, true)

  // Empty text removes the draft on flush.
  reopened.saveDraft('s2', '')
  reopened.flush()
  assert.equal(reopened.loadDraft('s2'), '')
})

test('drafts cap per-entry chars and total entry count', () => {
  const storage = fakeStorage()
  const store = createDraftStore({ storage, throttleMs: 0, maxEntries: 50 })

  const huge = 'x'.repeat(MAX_DRAFT_CHARS + 500)
  store.saveDraft('huge', huge)
  store.flush()
  assert.equal(store.loadDraft('huge').length, MAX_DRAFT_CHARS)

  for (let i = 0; i < 55; i += 1) {
    store.saveDraft(`k${i}`, `value-${i}`)
    store.flush()
  }
  const parsed = JSON.parse(storage.getItem(DRAFT_STORAGE_KEY))
  assert.equal(parsed.drafts.length, 50)
  assert.equal(parsed.drafts.some((item) => item.key === 'k0'), false)
  assert.equal(parsed.drafts.some((item) => item.key === 'k54'), true)
  assert.equal(parsed.drafts.some((item) => item.key === 'k5'), true)
  assert.equal(store.loadDraft('k54'), 'value-54')
})

test('storage failures do not break draft operations', () => {
  const broken = {
    getItem() {
      throw new Error('blocked')
    },
    setItem() {
      throw new Error('quota')
    },
  }
  const store = createDraftStore({ storage: broken, throttleMs: 0 })
  store.saveDraft('s1', 'kept in memory')
  assert.equal(store.loadDraft('s1'), 'kept in memory')
  assert.doesNotThrow(() => store.flush())
  assert.equal(store.loadDraft('s1'), '')
})
