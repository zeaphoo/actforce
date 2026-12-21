import test from 'node:test'
import assert from 'node:assert/strict'

import {
  EMPTY_SESSION_UI_STATE,
  applySessionUiStateUpdates,
  buildSessionRows,
  buildSessionView,
  groupSessionThreads,
  isAllSelected,
  normalizeSessionUiState,
  partitionSessions,
  pruneSelection,
  removeSessionIdsFromUiState,
  sliceSessionRows,
  sortSessionThreads,
  toggleSelectAll,
  toggleSelectedId,
  uiStateSets,
} from './session-management.js'

test('normalizeSessionUiState accepts aliases, dedupes ids and clamps revision', () => {
  const state = normalizeSessionUiState({
    sessionUiStateRevision: 4,
    pinned: ['a', 'a', '', 3, null],
    archivedSessionIds: ['b'],
    unread: ['c', 'b', 'c'],
  })
  assert.deepEqual(state, {
    revision: 4,
    pinnedSessionIds: ['a', '3'],
    archivedSessionIds: ['b'],
    unreadSessionIds: ['c', 'b'],
  })
  assert.deepEqual(normalizeSessionUiState(null), EMPTY_SESSION_UI_STATE)
  assert.deepEqual(normalizeSessionUiState({ revision: -2 }), EMPTY_SESSION_UI_STATE)
  const nested = normalizeSessionUiState({
    revision: 2,
    uiState: { pinnedSessionIds: ['x'], archived: ['y'] },
  })
  assert.deepEqual(nested.pinnedSessionIds, ['x'])
  assert.deepEqual(nested.archivedSessionIds, ['y'])
  assert.equal(uiStateSets(nested).pinned.has('x'), true)
})

test('applySessionUiStateUpdates patches flags without changing revision and can roll back', () => {
  const initial = normalizeSessionUiState({
    revision: 7,
    pinnedSessionIds: ['a'],
    unreadSessionIds: ['b'],
  })
  const optimistic = applySessionUiStateUpdates(initial, [
    { id: 'a', pinned: false, archived: true },
    { id: 'b', unread: false, unread: true },
    { id: 'c', unread: true },
    { id: '', pinned: true },
  ])
  assert.equal(optimistic.revision, 7)
  assert.deepEqual(optimistic.pinnedSessionIds, [])
  assert.deepEqual(optimistic.archivedSessionIds, ['a'])
  assert.deepEqual(optimistic.unreadSessionIds, ['b', 'c'])
  // Rollback is simply re-applying the inverse on the previous snapshot.
  assert.deepEqual(initial.pinnedSessionIds, ['a'])
  assert.deepEqual(initial.unreadSessionIds, ['b'])
  assert.deepEqual(initial.archivedSessionIds, [])

  const noop = applySessionUiStateUpdates(optimistic, [{ id: 'a', archived: true }])
  assert.deepEqual(noop, optimistic)
})

test('removeSessionIdsFromUiState prunes all buckets', () => {
  const state = normalizeSessionUiState({
    revision: 5,
    pinned: ['a', 'b'],
    archived: ['b', 'c'],
    unread: ['a', 'c'],
  })
  const next = removeSessionIdsFromUiState(state, ['b', 'c'])
  assert.equal(next.revision, 5)
  assert.deepEqual(next.pinnedSessionIds, ['a'])
  assert.deepEqual(next.archivedSessionIds, [])
  assert.deepEqual(next.unreadSessionIds, ['a'])
})

test('partition and grouping put pinned first and archived aside', () => {
  const threads = [
    { id: '1', title: 'one', updatedAt: 100 },
    { id: '2', title: 'two', updatedAt: 200 },
    { id: '3', title: 'three', updatedAt: 300 },
    { id: '4', title: 'four', updatedAt: 400 },
  ]
  const uiState = normalizeSessionUiState({ pinned: ['2'], archived: ['4'] })
  const { pinned, active, archived } = partitionSessions(threads, uiState)
  assert.deepEqual(pinned.map((t) => t.id), ['2'])
  assert.deepEqual(active.map((t) => t.id), ['1', '3'])
  assert.deepEqual(archived.map((t) => t.id), ['4'])

  const view = buildSessionView({
    threads,
    uiState,
    sort: 'recent',
    groupBy: 'project',
    projectKeyOf: (thread) => (thread.id === '1' ? 'p1' : 'p2'),
    projectLabelOf: (thread) => (thread.id === '1' ? 'P1' : 'P2'),
    labels: { pinned: 'Pinned', archived: 'Archived' },
  })
  assert.deepEqual(view.pinned.map((t) => t.id), ['2'])
  assert.deepEqual(view.groups.map((group) => group.key), ['p2', 'p1'])
  assert.deepEqual(view.archived.map((t) => t.id), ['4'])
  assert.equal(view.archivedCount, 1)
  assert.equal(view.activeCount, 3)

  // Archived wins over pinned, query and project filters apply before grouping.
  const archivedPinned = partitionSessions(threads, {
    pinned: ['4'],
    archived: ['4'],
  })
  assert.deepEqual(archivedPinned.pinned, [])
  assert.deepEqual(archivedPinned.archived.map((t) => t.id), ['4'])

  const filtered = buildSessionView({
    threads,
    uiState,
    query: 'TH',
    sort: 'name',
    groupBy: 'none',
    projectFilter: 'p2',
    projectKeyOf: () => 'p2',
  })
  assert.deepEqual(filtered.pinned, [])
  assert.deepEqual(filtered.groups[0].items.map((t) => t.id), ['3'])
  assert.deepEqual(filtered.archived, [])
})

test('time grouping and sorting stay stable', () => {
  const now = new Date(2026, 0, 10, 12, 0, 0)
  const today = new Date(2026, 0, 10, 8).getTime()
  const week = new Date(2026, 0, 6, 8).getTime()
  const earlier = new Date(2025, 11, 1, 8).getTime()
  const threads = [
    { id: 'old', title: 'b', updatedAt: earlier },
    { id: 'week', title: 'a', updatedAt: week },
    { id: 'today', title: 'c', updatedAt: today },
  ]
  const groups = groupSessionThreads(threads, {
    groupBy: 'time',
    labels: { today: 'Today', week: '7d', earlier: 'Earlier' },
    now,
  })
  assert.deepEqual(groups.map((g) => g.key), ['today', 'week', 'earlier'])
  assert.deepEqual(groups.map((g) => g.items[0].id), ['today', 'week', 'old'])

  assert.deepEqual(
    sortSessionThreads(threads, 'name').map((t) => t.id),
    ['week', 'old', 'today'],
  )
  assert.deepEqual(
    sortSessionThreads(
      [
        { id: 'first', createdAt: 100 },
        { id: 'third', createdAt: 300 },
        { id: 'second', createdAt: 200 },
      ],
      'created',
    ).map((t) => t.id),
    ['third', 'second', 'first'],
  )
})

test('buildSessionRows flattens sections and respects archived expansion', () => {
  const pinned = [{ id: 'p1' }]
  const groups = [
    { key: 'today', label: 'Today', items: [{ id: 'a1' }, { id: 'a2' }] },
  ]
  const archived = [{ id: 'z1' }]
  const collapsed = buildSessionRows({
    pinned,
    groups,
    archived,
    showArchived: false,
    labels: { pinned: 'Pinned', archived: 'Archived' },
  })
  assert.deepEqual(collapsed.map((row) => `${row.type}:${row.key}`), [
    'header:header:pinned',
    'thread:pinned:p1',
    'header:header:group:today',
    'thread:active:a1',
    'thread:active:a2',
    'archived-header:header:archived',
  ])
  const expanded = buildSessionRows({
    pinned,
    groups,
    archived,
    showArchived: true,
    labels: { pinned: 'Pinned', archived: 'Archived' },
  })
  assert.equal(expanded[expanded.length - 1].thread.id, 'z1')
  assert.equal(expanded[expanded.length - 2].expanded, true)

  const chunk = sliceSessionRows(expanded, 3)
  assert.equal(chunk.visible.length, 3)
  assert.equal(chunk.hasMore, true)
  assert.equal(sliceSessionRows(expanded, 100).hasMore, false)
})

test('batch selection helpers toggle, select all and prune', () => {
  const threads = [{ id: 'a' }, { id: 'b' }, { id: 'c' }]
  let selected = new Set()
  selected = toggleSelectedId(selected, 'a')
  assert.deepEqual(Array.from(selected), ['a'])
  selected = toggleSelectedId(selected, 'a')
  assert.equal(selected.size, 0)

  selected = toggleSelectAll(selected, threads)
  assert.equal(isAllSelected(selected, threads), true)
  assert.deepEqual(Array.from(selected).sort(), ['a', 'b', 'c'])
  assert.equal(toggleSelectAll(selected, threads).size, 0)

  selected = new Set(['a', 'b', 'dead'])
  const pruned = pruneSelection(selected, [{ id: 'b' }, { id: 'c' }])
  assert.deepEqual(Array.from(pruned), ['b'])
})
