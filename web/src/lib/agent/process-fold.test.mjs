import assert from 'node:assert/strict'
import test from 'node:test'

import {
  MAX_PROCESS_FOLDS,
  PROCESS_FOLD_STORAGE_KEY,
  migrateProcessFold,
  processFoldKey,
  recallProcessFold,
  recallProcessFoldOpenForm,
  rememberProcessFold,
} from './process-fold.js'

test('a fold the reader chose comes back after the chat is mounted again', () => {
  rememberProcessFold('turn-1', 'collapsed')
  assert.equal(recallProcessFold('turn-1'), 'collapsed', 'closed stays closed')
})

test('peek and expanded are remembered as distinct open forms', () => {
  rememberProcessFold('turn-peek', 'peek')
  rememberProcessFold('turn-open', 'expanded')
  assert.equal(recallProcessFold('turn-peek'), 'peek')
  assert.equal(recallProcessFold('turn-open'), 'expanded')
})

test('collapsing keeps the open form to return to when the header reopens the turn', () => {
  rememberProcessFold('turn-collapse-peek', 'peek')
  rememberProcessFold('turn-collapse-peek', 'collapsed')
  assert.equal(recallProcessFold('turn-collapse-peek'), 'collapsed')
  assert.equal(recallProcessFoldOpenForm('turn-collapse-peek'), 'peek', 'reopening returns to peek, not full expansion')

  rememberProcessFold('turn-collapse-open', 'expanded')
  rememberProcessFold('turn-collapse-open', 'collapsed')
  assert.equal(recallProcessFoldOpenForm('turn-collapse-open'), 'expanded')
  assert.equal(recallProcessFoldOpenForm('never-opened'), 'expanded')
})

test('a remembered choice belongs to the turn, not to an answer phase', () => {
  rememberProcessFold('turn-2', 'expanded')
  assert.equal(recallProcessFold('turn-2'), 'expanded')
  assert.equal(recallProcessFold('turn-2:answered'), undefined)
})

test('an unknown turn has no opinion, so the caller default applies', () => {
  assert.equal(recallProcessFold('never-seen'), undefined)
})

test('only the most recent turns are remembered', () => {
  const count = MAX_PROCESS_FOLDS + 8
  for (let index = 0; index < count; index += 1) {
    rememberProcessFold(`many-${index}`, index % 2 === 0 ? 'peek' : 'collapsed')
  }
  // Touch the newest so the oldest remains the one dropped.
  assert.equal(recallProcessFold('many-0'), undefined, 'the oldest was dropped')
  assert.equal(recallProcessFold(`many-${count - 1}`), 'collapsed')
})

test('folds survive a module reload through localStorage', async () => {
  const stored = new Map()
  globalThis.localStorage = {
    getItem(key) { return stored.get(key) ?? null },
    setItem(key, value) { stored.set(key, value) },
    removeItem(key) { stored.delete(key) },
  }
  try {
    const first = await import('./process-fold.js?reload=1')
    first.rememberProcessFold('persisted-turn', 'peek')
    assert.equal(stored.has(PROCESS_FOLD_STORAGE_KEY), true)

    const second = await import('./process-fold.js?reload=2')
    assert.equal(second.recallProcessFold('persisted-turn'), 'peek')
    assert.equal(second.recallProcessFoldOpenForm('persisted-turn'), 'peek')

    second.rememberProcessFold('persisted-turn', 'collapsed')
    const third = await import('./process-fold.js?reload=3')
    assert.equal(third.recallProcessFold('persisted-turn'), 'collapsed')
    assert.equal(third.recallProcessFoldOpenForm('persisted-turn'), 'peek', 'the last open form is restored too')
  } finally {
    delete globalThis.localStorage
  }
})

test('malformed or blocked storage falls back to memory', async () => {
  globalThis.localStorage = {
    getItem() { return '{not json' },
    setItem() { throw new Error('quota') },
    removeItem() {},
  }
  try {
    const broken = await import('./process-fold.js?reload=4')
    assert.equal(broken.recallProcessFold('broken-turn'), undefined)
    broken.rememberProcessFold('broken-turn', 'expanded')
    assert.equal(broken.recallProcessFold('broken-turn'), 'expanded', 'a write failure still remembers in memory')
  } finally {
    delete globalThis.localStorage
  }
})

test('fold keys are scoped by session', () => {
  assert.equal(processFoldKey('session-a', 'entry-1'), 'session-a:entry-1')
  assert.equal(processFoldKey('session-b', 'live::0'), 'session-b:live::0')
  assert.equal(processFoldKey(null, 'live::0'), 'pending:live::0')
  assert.equal(processFoldKey('', 'live::0'), 'pending:live::0')
})

test('a choice moves from a live key to the canonical entry key', () => {
  rememberProcessFold('session-a:live::0', 'peek')
  migrateProcessFold('session-a:live::0', 'session-a:entry-1')
  assert.equal(recallProcessFold('session-a:live::0'), undefined, 'the temporary key is dropped')
  assert.equal(recallProcessFold('session-a:entry-1'), 'peek')
  assert.equal(recallProcessFoldOpenForm('session-a:entry-1'), 'peek')
})

test('migrating when only the canonical key exists leaves it alone', () => {
  rememberProcessFold('session-b:entry-2', 'collapsed')
  migrateProcessFold('session-b:live::0', 'session-b:entry-2')
  assert.equal(recallProcessFold('session-b:entry-2'), 'collapsed')
})
