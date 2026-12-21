import assert from 'node:assert/strict'
import test from 'node:test'

import {
  buildCompletionNotification,
  computeActiveSessionIds,
  createCompletionDeduper,
  detectSessionCompletions,
  diffSessionActivity,
  filterCompletions,
  normalizeSessionIds,
  sameSessionIdLists,
  shouldNotifyCompletion,
  shouldShowBrowserNotification,
} from './notifications.js'
import {
  countFaviconUnread,
  formatDocumentTitle,
  getFaviconBadge,
} from './favicon-badge.js'

test('normalizes session ids and compares lists without order sensitivity', () => {
  assert.deepEqual(normalizeSessionIds(['a', ' a ', '', null, 3, 3]), ['a', '3'])
  assert.deepEqual(normalizeSessionIds(new Set(['x', 'y'])), ['x', 'y'])
  assert.equal(sameSessionIdLists(['a', 'b'], ['b', 'a']), true)
  assert.equal(sameSessionIdLists(['a'], ['a', 'b']), false)
})

test('active ids union running and subagent-active parents', () => {
  const active = computeActiveSessionIds(['run-1'], ['parent-1', 'run-1'])
  assert.deepEqual([...active].sort(), ['parent-1', 'run-1'])
})

test('activity diff detects started and finished sessions', () => {
  const diff = diffSessionActivity(['a', 'b'], ['b', 'c'])
  assert.deepEqual(diff.started, ['c'])
  assert.deepEqual(diff.finished, ['a'])
  assert.deepEqual(diffSessionActivity(new Set(['a']), new Set(['a'])), { started: [], finished: [] })
})

test('completion detection filters current session, abort, suppressed and subagents', () => {
  const result = detectSessionCompletions(['a', 'b', 'c', 'd', 'e'], [], {
    selectedSessionId: 'a',
    abortedSessionIds: ['b'],
    suppressedSessionIds: ['c'],
    knownSubagentIds: ['d'],
  })
  assert.deepEqual(result.current, ['a'])
  assert.deepEqual(result.background, ['e'])
  assert.deepEqual(result.skipped, ['b', 'c', 'd'])

  const onlyBackground = filterCompletions(['x', 'y'], { selectedSessionId: 'x' })
  assert.deepEqual(onlyBackground.current, ['x'])
  assert.deepEqual(onlyBackground.background, ['y'])
})

test('completion deduper claims once until released', () => {
  const deduper = createCompletionDeduper()
  assert.equal(deduper.claim('s1'), true)
  assert.equal(deduper.claim('s1'), false)
  assert.equal(deduper.claim('s2'), true)
  assert.equal(deduper.size, 2)
  deduper.release('s1')
  assert.equal(deduper.claim('s1'), true)
  assert.equal(deduper.claim(''), false)
  deduper.clear()
  assert.equal(deduper.size, 0)
})

test('browser notification requires hidden/unfocused, non-current and enabled', () => {
  assert.equal(shouldShowBrowserNotification({ visibilityState: 'hidden', hasFocus: false }), true)
  assert.equal(shouldShowBrowserNotification({ visibilityState: 'visible', hasFocus: false }), true)
  assert.equal(shouldShowBrowserNotification({ visibilityState: 'visible', hasFocus: true }), false)

  const hidden = { visibilityState: 'hidden', hasFocus: false }
  const visible = { visibilityState: 'visible', hasFocus: true }
  assert.equal(shouldNotifyCompletion({
    sessionId: 's2',
    selectedSessionId: 's1',
    attentionState: hidden,
  }), true)
  assert.equal(shouldNotifyCompletion({
    sessionId: 's1',
    selectedSessionId: 's1',
    attentionState: hidden,
  }), false)
  assert.equal(shouldNotifyCompletion({
    sessionId: 's2',
    selectedSessionId: 's1',
    attentionState: visible,
  }), false)
  assert.equal(shouldNotifyCompletion({
    sessionId: 's2',
    selectedSessionId: 's1',
    attentionState: hidden,
    notificationsEnabled: false,
  }), false)
  assert.equal(shouldNotifyCompletion({
    sessionId: 's2',
    selectedSessionId: 's1',
    attentionState: hidden,
    aborted: true,
  }), false)
  assert.equal(shouldNotifyCompletion({
    sessionId: 's2',
    selectedSessionId: 's1',
    attentionState: hidden,
    knownSubagent: true,
  }), false)
})

test('completion notification payload uses title fallback and stable tag', () => {
  const withTitle = buildCompletionNotification({
    sessionId: 's1',
    title: 'My chat',
    labels: { sessionComplete: 'Done', taskFinished: 'Finished.' },
  })
  assert.deepEqual(withTitle, {
    title: 'My chat',
    body: 'Finished.',
    tag: 'actforce-session-complete:s1',
  })
  const fallback = buildCompletionNotification({ sessionId: 's2' })
  assert.equal(fallback.title, 'Conversation complete')
  assert.equal(fallback.body, 'The task has finished.')
})

test('favicon unread count merges hidden completions without double counting', () => {
  assert.equal(countFaviconUnread(new Set(['a', 'b']), new Set()), 2)
  assert.equal(countFaviconUnread(new Set(['a']), new Set(['a', 'b'])), 2)
  assert.equal(countFaviconUnread(['a'], ['b', 'c']), 3)
  assert.equal(countFaviconUnread([], new Set(['x'])), 1)
})

test('favicon badge prioritizes awaiting/unread over running and clamps count', () => {
  assert.equal(getFaviconBadge({ awaiting: 0, unread: 0, running: 0 }), null)
  assert.deepEqual(getFaviconBadge({ awaiting: 1, unread: 2, running: 3 }), {
    kind: 'awaiting',
    count: 3,
  })
  assert.deepEqual(getFaviconBadge({ awaiting: 0, unread: 2, running: 4 }), {
    kind: 'unread',
    count: 2,
  })
  assert.deepEqual(getFaviconBadge({ awaiting: 0, unread: 0, running: 2 }), {
    kind: 'running',
    count: 2,
  })
  assert.deepEqual(getFaviconBadge({ awaiting: 0, unread: 150, running: 0 }), {
    kind: 'unread',
    count: 99,
  })
})

test('document title shows count, running marker or plain base title', () => {
  assert.equal(formatDocumentTitle('ActForce', { awaiting: 0, unread: 0, running: 0 }), 'ActForce')
  assert.equal(formatDocumentTitle('ActForce', { awaiting: 1, unread: 2, running: 1 }), '(3) ActForce')
  assert.equal(formatDocumentTitle('ActForce', { awaiting: 0, unread: 0, running: 2 }), '● ActForce')
  assert.equal(formatDocumentTitle('ActForce', { awaiting: 0, unread: 120, running: 0 }), '(99+) ActForce')
})
