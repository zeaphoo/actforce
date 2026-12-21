/**
 * Pure helpers for the sidebar session-management features: UI-state
 * normalization/patching, pinned/archived grouping, row flattening for chunked
 * rendering, and multi-select operations. Framework-free for node --test.
 */

const isObject = (value) => typeof value === 'object' && value !== null && !Array.isArray(value)

export const EMPTY_SESSION_UI_STATE = {
  revision: 0,
  pinnedSessionIds: [],
  archivedSessionIds: [],
  unreadSessionIds: [],
}

function uniqueIds(values) {
  if (!Array.isArray(values)) return []
  const seen = new Set()
  const out = []
  for (const value of values) {
    if (typeof value !== 'string' && typeof value !== 'number') continue
    const id = String(value).trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    out.push(id)
  }
  return out
}

function firstArray(...candidates) {
  for (const candidate of candidates) {
    if (Array.isArray(candidate)) return candidate
  }
  return []
}

function revisionOf(raw, source) {
  const candidates = [
    raw?.revision,
    raw?.sessionUiStateRevision,
    raw?.uiStateRevision,
    source?.revision,
    source?.sessionUiStateRevision,
  ]
  for (const candidate of candidates) {
    const value = Number(candidate)
    if (Number.isFinite(value) && value >= 0) return Math.floor(value)
  }
  return 0
}

/** Normalize `GET/POST /api/sessions/ui-state` (or list/status) into arrays. */
export function normalizeSessionUiState(raw) {
  if (!isObject(raw)) return { ...EMPTY_SESSION_UI_STATE }
  const source = isObject(raw.uiState) ? raw.uiState : raw
  return {
    revision: revisionOf(raw, source),
    pinnedSessionIds: uniqueIds(firstArray(
      source.pinnedSessionIds,
      source.pinned,
      raw.pinnedSessionIds,
      raw.pinned,
    )),
    archivedSessionIds: uniqueIds(firstArray(
      source.archivedSessionIds,
      source.archived,
      raw.archivedSessionIds,
      raw.archived,
    )),
    unreadSessionIds: uniqueIds(firstArray(
      source.unreadSessionIds,
      source.unread,
      raw.unreadSessionIds,
      raw.unread,
    )),
  }
}

export function uiStateSets(raw) {
  const state = normalizeSessionUiState(raw)
  return {
    pinned: new Set(state.pinnedSessionIds),
    archived: new Set(state.archivedSessionIds),
    unread: new Set(state.unreadSessionIds),
  }
}

function applyFlag(list, id, enabled) {
  if (typeof enabled !== 'boolean') return list
  const index = list.indexOf(id)
  if (enabled) {
    if (index >= 0) return list
    return [...list, id]
  }
  if (index < 0) return list
  return list.filter((item) => item !== id)
}

/**
 * Optimistically apply `[{id, pinned?, archived?, unread?}]` patches while
 * keeping the current revision (the server owns revision bumps).
 */
export function applySessionUiStateUpdates(raw, updates) {
  const state = normalizeSessionUiState(raw)
  const list = Array.isArray(updates) ? updates : (updates ? [updates] : [])
  let pinned = state.pinnedSessionIds
  let archived = state.archivedSessionIds
  let unread = state.unreadSessionIds
  for (const update of list) {
    if (!isObject(update)) continue
    if (typeof update.id !== 'string' && typeof update.id !== 'number') continue
    const id = String(update.id).trim()
    if (!id) continue
    pinned = applyFlag(pinned, id, update.pinned)
    archived = applyFlag(archived, id, update.archived)
    unread = applyFlag(unread, id, update.unread)
  }
  if (
    pinned === state.pinnedSessionIds
    && archived === state.archivedSessionIds
    && unread === state.unreadSessionIds
  ) {
    return state
  }
  return {
    revision: state.revision,
    pinnedSessionIds: pinned,
    archivedSessionIds: archived,
    unreadSessionIds: unread,
  }
}

/** Drop deleted session ids from every bucket without changing revision. */
export function removeSessionIdsFromUiState(raw, ids) {
  const state = normalizeSessionUiState(raw)
  const removed = new Set((Array.isArray(ids) ? ids : [ids]).map((id) => String(id)))
  if (removed.size === 0) return state
  const nextPinned = state.pinnedSessionIds.filter((id) => !removed.has(id))
  const nextArchived = state.archivedSessionIds.filter((id) => !removed.has(id))
  const nextUnread = state.unreadSessionIds.filter((id) => !removed.has(id))
  if (
    nextPinned.length === state.pinnedSessionIds.length
    && nextArchived.length === state.archivedSessionIds.length
    && nextUnread.length === state.unreadSessionIds.length
  ) {
    return state
  }
  return {
    revision: state.revision,
    pinnedSessionIds: nextPinned,
    archivedSessionIds: nextArchived,
    unreadSessionIds: nextUnread,
  }
}

export function sessionTimestamp(value) {
  if (!value) return 0
  if (typeof value === 'number') return Number.isFinite(value) ? value : 0
  const numeric = Number(value)
  if (Number.isFinite(numeric) && String(value).trim() !== '') return numeric
  const parsed = Date.parse(value)
  return Number.isFinite(parsed) ? parsed : 0
}

function defaultTitleOf(thread) {
  return String(thread?.title || '')
}

function updatedTimestamp(thread) {
  return sessionTimestamp(thread?.updatedAt || thread?.createdAt)
}

export function sortSessionThreads(threads, sort = 'recent', options = {}) {
  const titleOf = options.titleOf || defaultTitleOf
  const timestampOf = options.timestampOf || sessionTimestamp
  const sorted = Array.isArray(threads) ? [...threads] : []
  if (sort === 'created') {
    sorted.sort((a, b) => timestampOf(b.createdAt) - timestampOf(a.createdAt))
  } else if (sort === 'name') {
    sorted.sort((a, b) => String(titleOf(a)).localeCompare(String(titleOf(b))))
  } else {
    sorted.sort((a, b) => (
      timestampOf(b.updatedAt || b.createdAt) - timestampOf(a.updatedAt || a.createdAt)
    ))
  }
  return sorted
}

export function partitionSessions(threads, rawUiState) {
  const state = normalizeSessionUiState(rawUiState)
  const pinnedIds = new Set(state.pinnedSessionIds)
  const archivedIds = new Set(state.archivedSessionIds)
  const pinned = []
  const active = []
  const archived = []
  for (const thread of Array.isArray(threads) ? threads : []) {
    if (!thread?.id) continue
    const id = String(thread.id)
    if (archivedIds.has(id)) archived.push(thread)
    else if (pinnedIds.has(id)) pinned.push(thread)
    else active.push(thread)
  }
  return { pinned, active, archived }
}

export function groupSessionThreads(threads, options = {}) {
  const list = Array.isArray(threads) ? threads : []
  const groupBy = options.groupBy || 'time'
  const projectKeyOf = options.projectKeyOf || (() => 'all')
  const projectLabelOf = options.projectLabelOf || (() => '')
  const timestampOf = options.timestampOf || sessionTimestamp
  const labels = isObject(options.labels) ? options.labels : {}
  if (groupBy === 'project') {
    const groups = new Map()
    for (const thread of list) {
      const key = projectKeyOf(thread)
      if (!groups.has(key)) {
        groups.set(key, { key, label: projectLabelOf(thread), items: [] })
      }
      groups.get(key).items.push(thread)
    }
    return Array.from(groups.values())
  }
  if (groupBy !== 'time') return [{ key: 'all', label: null, items: list }]
  const now = options.now instanceof Date ? options.now : new Date()
  const startToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()
  const startWeek = startToday - 6 * 24 * 60 * 60 * 1000
  const today = []
  const week = []
  const earlier = []
  for (const thread of list) {
    const ts = timestampOf(thread.updatedAt || thread.createdAt)
    if (ts >= startToday) today.push(thread)
    else if (ts >= startWeek) week.push(thread)
    else earlier.push(thread)
  }
  return [
    { key: 'today', label: labels.today || 'Today', items: today },
    { key: 'week', label: labels.week || 'Previous 7 days', items: week },
    { key: 'earlier', label: labels.earlier || 'Earlier', items: earlier },
  ].filter((group) => group.items.length)
}

/**
 * Filter/sort/partition the conversation list. Pinned sessions are returned
 * separately from the regular groups; archived sessions are returned in their
 * own bucket so the sidebar can render a dedicated section.
 */
export function buildSessionView(options = {}) {
  const threads = Array.isArray(options.threads) ? options.threads : []
  const query = String(options.query || '').trim().toLowerCase()
  const projectFilter = options.projectFilter || 'all'
  const titleOf = options.titleOf || defaultTitleOf
  const projectKeyOf = options.projectKeyOf || (() => 'none')
  const projectLabelOf = options.projectLabelOf || (() => '')
  const timestampOf = options.timestampOf || sessionTimestamp
  const filtered = threads.filter((thread) => {
    if (!thread?.id) return false
    if (query && !String(titleOf(thread)).toLowerCase().includes(query)) return false
    if (projectFilter !== 'all' && projectKeyOf(thread) !== projectFilter) return false
    return true
  })
  const partitioned = partitionSessions(filtered, options.uiState)
  const sortOptions = { titleOf, timestampOf }
  const pinned = sortSessionThreads(partitioned.pinned, options.sort, sortOptions)
  const active = sortSessionThreads(partitioned.active, options.sort, sortOptions)
  const archived = sortSessionThreads(partitioned.archived, options.sort, sortOptions)
  const groups = groupSessionThreads(active, {
    groupBy: options.groupBy,
    projectKeyOf,
    projectLabelOf,
    timestampOf,
    labels: options.labels,
    now: options.now,
  })
  return {
    pinned,
    groups,
    archived,
    archivedCount: archived.length,
    activeCount: pinned.length + active.length,
  }
}

/**
 * Flatten pinned/grouped/archived sections into renderable rows. The caller
 * slices this array to bound mounted DOM rows for long session lists.
 */
export function buildSessionRows({
  pinned = [],
  groups = [],
  archived = [],
  showArchived = false,
  labels = {},
} = {}) {
  const rows = []
  if (pinned.length) {
    rows.push({
      type: 'header',
      key: 'header:pinned',
      kind: 'pinned',
      label: labels.pinned || 'Pinned',
      count: pinned.length,
    })
    for (const thread of pinned) {
      rows.push({
        type: 'thread',
        key: `pinned:${thread.id}`,
        thread,
        pinned: true,
        archived: false,
      })
    }
  }
  for (const group of Array.isArray(groups) ? groups : []) {
    if (group.label) {
      rows.push({
        type: 'header',
        key: `header:group:${group.key}`,
        groupKey: group.key,
        kind: 'group',
        label: group.label,
        count: group.items.length,
      })
    }
    for (const thread of group.items || []) {
      rows.push({
        type: 'thread',
        key: `active:${thread.id}`,
        thread,
        pinned: false,
        archived: false,
      })
    }
  }
  if (archived.length) {
    rows.push({
      type: 'archived-header',
      key: 'header:archived',
      kind: 'archived',
      label: labels.archived || 'Archived',
      count: archived.length,
      expanded: Boolean(showArchived),
    })
    if (showArchived) {
      for (const thread of archived) {
        rows.push({
          type: 'thread',
          key: `archived:${thread.id}`,
          thread,
          pinned: false,
          archived: true,
        })
      }
    }
  }
  return rows
}

export function sliceSessionRows(rows, limit) {
  const list = Array.isArray(rows) ? rows : []
  const count = Number.isFinite(limit) ? Math.max(0, Math.floor(limit)) : list.length
  return {
    visible: list.slice(0, count),
    hasMore: list.length > count,
  }
}

export function toggleSelectedId(selectedIds, id) {
  const next = new Set(selectedIds instanceof Set ? selectedIds : (selectedIds || []))
  const key = String(id)
  if (next.has(key)) next.delete(key)
  else next.add(key)
  return next
}

export function isAllSelected(selectedIds, threads) {
  const list = Array.isArray(threads) ? threads : []
  if (!list.length) return false
  const selected = selectedIds instanceof Set ? selectedIds : new Set(selectedIds || [])
  return list.every((thread) => selected.has(String(thread.id)))
}

export function toggleSelectAll(selectedIds, threads) {
  const list = Array.isArray(threads) ? threads : []
  if (!list.length) return new Set()
  if (isAllSelected(selectedIds, list)) return new Set()
  const next = new Set(selectedIds instanceof Set ? selectedIds : (selectedIds || []))
  for (const thread of list) next.add(String(thread.id))
  return next
}

export function pruneSelection(selectedIds, threads) {
  const selected = selectedIds instanceof Set ? selectedIds : new Set(selectedIds || [])
  if (!selected.size) return selected
  const live = new Set((Array.isArray(threads) ? threads : []).map((thread) => String(thread.id)))
  const next = new Set()
  for (const id of selected) {
    if (live.has(String(id))) next.add(String(id))
  }
  return next
}

export function selectedThreads(threads, selectedIds) {
  const selected = selectedIds instanceof Set ? selectedIds : new Set(selectedIds || [])
  return (Array.isArray(threads) ? threads : []).filter((thread) => selected.has(String(thread.id)))
}
