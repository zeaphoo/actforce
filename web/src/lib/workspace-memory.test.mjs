import assert from 'node:assert/strict'
import test from 'node:test'
import {
  MAX_WORKSPACE_ENTRIES,
  WORKSPACE_MEMORY_STORAGE_KEY,
  createWorkspaceMemory,
  normalizeWorkspacePath,
} from './workspace-memory.js'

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

test('normalizes workspace paths consistently', () => {
  assert.equal(normalizeWorkspacePath('/work/a/'), '/work/a')
  assert.equal(normalizeWorkspacePath('  /work/a//  '), '/work/a')
  assert.equal(normalizeWorkspacePath('C:\\work\\a\\'), 'C:/work/a')
  assert.equal(normalizeWorkspacePath('/'), '/')
  assert.equal(normalizeWorkspacePath(''), '')
  assert.equal(normalizeWorkspacePath(null), '')
  assert.equal(normalizeWorkspacePath('/work/a/'), normalizeWorkspacePath('/work/a'))
})

test('remembers the last session and model per workspace', () => {
  const storage = fakeStorage()
  const memory = createWorkspaceMemory({ storage, now: () => 100 })

  assert.equal(memory.recall('/work/a'), null)
  assert.equal(memory.remember('', { sessionId: 'ignored' }), null)

  memory.remember('/work/a/', { sessionId: 's1', modelId: 'm1' })
  assert.deepEqual(memory.recall('/work/a'), {
    workspace: '/work/a',
    sessionId: 's1',
    modelId: 'm1',
    updatedAt: 100,
  })

  memory.remember('/work/b', { sessionId: 's2' })
  memory.remember('/work/a', { sessionId: 's3' })
  const entry = memory.recall('/work/a')
  assert.equal(entry.sessionId, 's3')
  assert.equal(entry.modelId, 'm1', 'unspecified fields are preserved')
  assert.equal(memory.mostRecent().workspace, '/work/a')

  memory.remember('/work/b', { modelId: 'm2' })
  assert.equal(memory.recall('/work/b').sessionId, 's2')
  assert.equal(memory.recall('/work/b').modelId, 'm2')

  // A fresh instance sees the same persisted memory.
  const reopened = createWorkspaceMemory({ storage })
  assert.equal(reopened.recall('/work/a').sessionId, 's3')
  assert.equal(reopened.list().length, 2)
})

test('forgets workspaces and deleted sessions', () => {
  const storage = fakeStorage()
  const memory = createWorkspaceMemory({ storage, now: () => 50 })
  memory.remember('/work/a', { sessionId: 's1', modelId: 'm1' })
  memory.remember('/work/b', { sessionId: 's2', modelId: 'm2' })

  assert.equal(memory.forget('/work/a/'), true)
  assert.equal(memory.forget('/work/a'), false)
  assert.equal(memory.recall('/work/a'), null)

  assert.equal(memory.forgetSession('s2'), 1)
  assert.equal(memory.forgetSession('missing'), 0)
  const entry = memory.recall('/work/b')
  assert.equal(entry.sessionId, '')
  assert.equal(entry.modelId, 'm2', 'model memory survives session cleanup')
  assert.equal(memory.list().length, 1)
})

test('bounds entries to the most recent maxEntries', () => {
  const storage = fakeStorage()
  const memory = createWorkspaceMemory({
    storage,
    now: () => 1,
    maxEntries: MAX_WORKSPACE_ENTRIES,
  })
  for (let i = 0; i < MAX_WORKSPACE_ENTRIES + 5; i += 1) {
    memory.remember(`/work/${i}`, { sessionId: `s${i}` })
  }
  const parsed = JSON.parse(storage.getItem(WORKSPACE_MEMORY_STORAGE_KEY))
  assert.equal(parsed.entries.length, MAX_WORKSPACE_ENTRIES)
  assert.equal(memory.list().length, MAX_WORKSPACE_ENTRIES)
  assert.equal(memory.recall('/work/0'), null)
  assert.equal(memory.recall(`/work/${MAX_WORKSPACE_ENTRIES + 4}`).sessionId, `s${MAX_WORKSPACE_ENTRIES + 4}`)

  const small = createWorkspaceMemory({ storage: fakeStorage(), maxEntries: 2, now: () => 1 })
  small.remember('/a', { sessionId: 'a' })
  small.remember('/b', { sessionId: 'b' })
  small.remember('/c', { sessionId: 'c' })
  assert.deepEqual(small.list().map((item) => item.workspace), ['/c', '/b'])
})

test('clear removes persisted and fallback entries', () => {
  const storage = fakeStorage()
  const memory = createWorkspaceMemory({ storage, now: () => 1 })
  memory.remember('/work/a', { sessionId: 's1' })
  memory.clear()
  assert.equal(memory.recall('/work/a'), null)
  assert.equal(memory.list().length, 0)
  assert.equal(storage.getItem(WORKSPACE_MEMORY_STORAGE_KEY), null)
})

test('storage failures degrade to in-memory memory without throwing', () => {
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
  const memory = createWorkspaceMemory({ storage: broken, now: () => 10 })
  assert.doesNotThrow(() => memory.remember('/work/a', { sessionId: 's1', modelId: 'm1' }))
  assert.equal(memory.recall('/work/a').sessionId, 's1')
  assert.equal(memory.list().length, 1)
  assert.doesNotThrow(() => memory.forgetSession('s1'))
  assert.equal(memory.recall('/work/a').sessionId, '')
  assert.doesNotThrow(() => memory.clear())
  assert.equal(memory.recall('/work/a'), null)

  const none = createWorkspaceMemory({ storage: null, now: () => 2 })
  none.remember('/w', { sessionId: 's' })
  assert.equal(none.mostRecent().sessionId, 's')

  const corrupt = fakeStorage()
  corrupt.setItem(WORKSPACE_MEMORY_STORAGE_KEY, 'not-json')
  const safe = createWorkspaceMemory({ storage: corrupt })
  assert.equal(safe.recall('/w'), null)
  assert.deepEqual(safe.list(), [])
})

test('quota failures trim and retain newest entries', () => {
  const base = fakeStorage()
  let failNextLargeWrite = true
  const storage = {
    getItem(key) {
      return base.getItem(key)
    },
    setItem(key, value) {
      const parsed = JSON.parse(value)
      if (failNextLargeWrite && parsed.entries.length > 2) {
        failNextLargeWrite = false
        throw new Error('quota')
      }
      base.setItem(key, value)
    },
    removeItem(key) {
      base.removeItem(key)
    },
  }
  const memory = createWorkspaceMemory({ storage, maxEntries: 4, now: () => 1 })
  for (let i = 0; i < 3; i += 1) {
    memory.remember(`/w/${i}`, { sessionId: `s${i}` })
  }
  assert.equal(memory.recall('/w/2').sessionId, 's2')
  assert.equal(memory.recall('/w/1').sessionId, 's1')
  assert.equal(memory.recall('/w/0'), null)
  assert.equal(memory.list().length, 2)
})
