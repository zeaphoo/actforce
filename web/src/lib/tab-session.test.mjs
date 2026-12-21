import assert from 'node:assert/strict'
import test from 'node:test'
import {
  MAX_TAB_FIELD_CHARS,
  TAB_SESSION_STORAGE_KEY,
  createTabSession,
  normalizeTabSession,
} from './tab-session.js'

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

test('tab session saves state per storage and survives a reopened store', () => {
  const storage = fakeStorage()
  const store = createTabSession({
    storage,
    now: () => 100,
    createId: () => 'tab-1',
  })

  assert.equal(store.tabId, 'tab-1')
  assert.deepEqual(store.load(), {
    tabId: 'tab-1',
    sessionId: '',
    channelId: '',
    workspace: '',
    modelId: '',
    updatedAt: 0,
  })

  store.save({
    sessionId: 'session-1',
    workspace: '/work/a',
    modelId: 'model-a',
  })
  assert.equal(storage.writes, 1)

  const reopened = createTabSession({ storage, createId: () => 'tab-2' })
  const state = reopened.load()
  assert.equal(state.tabId, 'tab-1', 'the tab id persists with the tab storage')
  assert.equal(state.sessionId, 'session-1')
  assert.equal(state.workspace, '/work/a')
  assert.equal(state.modelId, 'model-a')
  assert.equal(reopened.tabId, 'tab-1')
})

test('different tabs keep isolated session storage', () => {
  const tabA = fakeStorage()
  const tabB = fakeStorage()
  const a = createTabSession({ storage: tabA, createId: () => 'a' })
  const b = createTabSession({ storage: tabB, createId: () => 'b' })

  a.save({ sessionId: 'alpha', workspace: '/work/a' })
  b.save({ sessionId: 'beta', workspace: '/work/b' })

  assert.equal(a.load().sessionId, 'alpha')
  assert.equal(b.load().sessionId, 'beta')
  assert.notEqual(a.tabId, b.tabId)
})

test('save merges partial patches, accepts aliases and can clear the session id', () => {
  const storage = fakeStorage()
  const store = createTabSession({ storage, now: () => 42, createId: () => 'tab-x' })

  store.save({ threadId: 's1', cwd: '/work/a', llmModelId: 'm1' })
  assert.equal(store.load().sessionId, 's1')
  assert.equal(store.load().workspace, '/work/a')
  assert.equal(store.load().modelId, 'm1')

  store.save({ workspace: '/work/b' })
  assert.equal(store.load().sessionId, 's1', 'unrelated fields are preserved')
  assert.equal(store.load().workspace, '/work/b')
  assert.equal(store.load().modelId, 'm1')

  store.save({ sessionId: '' })
  assert.equal(store.load().sessionId, '')
  assert.equal(store.load().workspace, '/work/b')
})

test('clear resets active state but keeps the tab id', () => {
  const storage = fakeStorage()
  const store = createTabSession({ storage, now: () => 10, createId: () => 'tab-keep' })
  store.save({ sessionId: 's1', workspace: '/w', modelId: 'm' })
  const cleared = store.clear()
  assert.equal(cleared.tabId, 'tab-keep')
  assert.equal(cleared.sessionId, '')
  assert.equal(cleared.workspace, '')
  assert.equal(cleared.modelId, '')
  assert.equal(storage.getItem(TAB_SESSION_STORAGE_KEY), null)
})

test('corrupt payloads normalize safely and long fields are clipped', () => {
  const storage = fakeStorage()
  storage.setItem(TAB_SESSION_STORAGE_KEY, '{not json')
  const store = createTabSession({ storage, createId: () => 'tab-new' })
  assert.equal(store.load().sessionId, '')
  assert.equal(store.tabId, 'tab-new')

  const normalized = normalizeTabSession({
    sessionId: `s-${'x'.repeat(MAX_TAB_FIELD_CHARS + 10)}`,
    channelId: 7,
    cwd: '/tmp/ws',
    updatedAt: -5,
  }, 'fallback')
  assert.equal(normalized.tabId, 'fallback')
  assert.equal(normalized.sessionId.length, MAX_TAB_FIELD_CHARS)
  assert.equal(normalized.channelId, '7')
  assert.equal(normalized.workspace, '/tmp/ws')
  assert.equal(normalized.updatedAt, 0)
  assert.deepEqual(normalizeTabSession(null, 'fb'), {
    tabId: 'fb',
    sessionId: '',
    channelId: '',
    workspace: '',
    modelId: '',
    updatedAt: 0,
  })
})

test('storage failures never throw and keep state in memory', () => {
  const broken = {
    getItem() {
      throw new Error('blocked')
    },
    setItem() {
      throw new Error('quota')
    },
    removeItem() {
      throw new Error('blocked')
    },
  }
  const store = createTabSession({ storage: broken, now: () => 5, createId: () => 'tab-mem' })
  assert.deepEqual(store.load(), {
    tabId: 'tab-mem',
    sessionId: '',
    channelId: '',
    workspace: '',
    modelId: '',
    updatedAt: 0,
  })
  assert.doesNotThrow(() => store.save({ sessionId: 's1', workspace: '/w' }))
  assert.equal(store.load().sessionId, 's1')
  assert.equal(store.load().workspace, '/w')
  assert.doesNotThrow(() => store.clear())
  assert.equal(store.load().sessionId, '')

  const none = createTabSession({ storage: null, createId: () => 'tab-none' })
  none.save({ sessionId: 's2' })
  assert.equal(none.load().sessionId, 's2')
})
