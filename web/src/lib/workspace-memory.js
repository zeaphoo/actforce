/**
 * Persistent per-workspace memory shared across browser tabs.
 *
 * Remembers the last conversation/model used for a workspace directory in
 * `localStorage` (injectable for tests). Entries are keyed by a normalized
 * workspace path, deduplicated, bounded, and ordered by most recent use.
 * Storage failures degrade gracefully to an in-memory map.
 */

export const WORKSPACE_MEMORY_STORAGE_KEY = 'actforce:workspace-memory:v1'
export const MAX_WORKSPACE_ENTRIES = 30
export const MAX_WORKSPACE_FIELD_CHARS = 2048

function clean(value, max = MAX_WORKSPACE_FIELD_CHARS) {
  if (typeof value !== 'string' && typeof value !== 'number') return ''
  return String(value).trim().slice(0, max)
}

function defaultStorage() {
  try {
    if (typeof localStorage !== 'undefined' && localStorage) return localStorage
  } catch {
    // localStorage may be blocked (private mode / sandbox)
  }
  return null
}

/** Canonical key for a workspace directory (slash-normalized, no trailing slash). */
export function normalizeWorkspacePath(path) {
  if (path === null || path === undefined) return ''
  const trimmed = String(path).trim()
  if (!trimmed) return ''
  const unified = trimmed.replace(/\\/g, '/')
  const stripped = unified.replace(/\/+$/, '')
  if (stripped) return stripped
  return unified.startsWith('/') ? '/' : ''
}

function normalizeEntry(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const workspace = normalizeWorkspacePath(
    raw.workspace ?? raw.cwd ?? raw.path ?? raw.root_dir,
  )
  if (!workspace) return null
  const updatedAt = Number(raw.updatedAt ?? raw.at)
  return {
    workspace,
    sessionId: clean(raw.sessionId ?? raw.threadId),
    modelId: clean(raw.modelId ?? raw.llmModelId),
    updatedAt: Number.isFinite(updatedAt) && updatedAt > 0 ? updatedAt : 0,
  }
}

function normalizeEntries(value) {
  const raw = Array.isArray(value)
    ? value
    : (Array.isArray(value?.entries) ? value.entries : [])
  const byWorkspace = new Map()
  for (const item of raw) {
    const entry = normalizeEntry(item)
    if (!entry) continue
    const existing = byWorkspace.get(entry.workspace)
    if (!existing || entry.updatedAt >= existing.updatedAt) {
      byWorkspace.set(entry.workspace, entry)
    }
  }
  return [...byWorkspace.values()].sort(
    (a, b) => (b.updatedAt || 0) - (a.updatedAt || 0),
  )
}

export function createWorkspaceMemory(options = {}) {
  const storage = options.storage !== undefined ? options.storage : defaultStorage()
  const storageKey = options.storageKey || WORKSPACE_MEMORY_STORAGE_KEY
  const now = options.now || (() => Date.now())
  const maxEntries = Number.isFinite(options.maxEntries)
    ? Math.max(1, Math.floor(options.maxEntries))
    : MAX_WORKSPACE_ENTRIES

  // Only populated when storage is missing or a write fails.
  const fallback = new Map()
  let lastTimestamp = 0

  function readStoredEntries() {
    if (!storage) return []
    let raw = null
    try {
      raw = storage.getItem(storageKey)
    } catch {
      return []
    }
    if (!raw) return []
    try {
      return normalizeEntries(JSON.parse(raw)).slice(0, maxEntries)
    } catch {
      return []
    }
  }

  function readEntries() {
    const byWorkspace = new Map(
      readStoredEntries().map((entry) => [entry.workspace, entry]),
    )
    for (const entry of fallback.values()) {
      const existing = byWorkspace.get(entry.workspace)
      if (!existing || (entry.updatedAt || 0) >= (existing.updatedAt || 0)) {
        byWorkspace.set(entry.workspace, entry)
      }
    }
    return [...byWorkspace.values()]
      .sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0))
      .slice(0, maxEntries)
  }

  function useFallback(entries) {
    fallback.clear()
    for (const entry of entries) fallback.set(entry.workspace, entry)
  }

  function writeEntries(entries) {
    const sorted = [...entries]
      .sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0))
      .slice(0, maxEntries)
    if (!storage) {
      useFallback(sorted)
      return
    }
    const serialize = (list) => JSON.stringify({
      version: 1,
      entries: list.map((entry) => ({
        workspace: entry.workspace,
        sessionId: entry.sessionId,
        modelId: entry.modelId,
        updatedAt: entry.updatedAt,
      })),
    })
    try {
      storage.setItem(storageKey, serialize(sorted))
      fallback.clear()
    } catch {
      // QuotaExceeded: drop the oldest half and retry once.
      const trimmed = sorted.slice(0, Math.max(1, Math.floor(maxEntries / 2)))
      try {
        storage.setItem(storageKey, serialize(trimmed))
        useFallback(trimmed)
      } catch {
        useFallback(sorted)
      }
    }
  }

  function remember(workspace, patch = {}) {
    const key = normalizeWorkspacePath(workspace)
    if (!key) return null
    const source = patch && typeof patch === 'object' && !Array.isArray(patch) ? patch : {}
    const entries = readEntries()
    const existing = entries.find((entry) => entry.workspace === key)
    const next = {
      workspace: key,
      sessionId: existing?.sessionId || '',
      modelId: existing?.modelId || '',
      updatedAt: 0,
    }
    if (Object.prototype.hasOwnProperty.call(source, 'sessionId')) {
      next.sessionId = clean(source.sessionId)
    } else if (Object.prototype.hasOwnProperty.call(source, 'threadId')) {
      next.sessionId = clean(source.threadId)
    }
    if (Object.prototype.hasOwnProperty.call(source, 'modelId')) {
      next.modelId = clean(source.modelId)
    } else if (Object.prototype.hasOwnProperty.call(source, 'llmModelId')) {
      next.modelId = clean(source.llmModelId)
    }
    const existingMax = entries.reduce(
      (max, entry) => Math.max(max, entry.updatedAt || 0),
      0,
    )
    const timestamp = Number(now())
    const base = Math.max(
      Number.isFinite(timestamp) ? timestamp : 0,
      existingMax + 1,
      lastTimestamp + 1,
    )
    next.updatedAt = base
    lastTimestamp = base
    const nextEntries = [next, ...entries.filter((entry) => entry.workspace !== key)]
    writeEntries(nextEntries)
    return { ...next }
  }

  function recall(workspace) {
    const key = normalizeWorkspacePath(workspace)
    if (!key) return null
    const entry = readEntries().find((item) => item.workspace === key)
    return entry ? { ...entry } : null
  }

  function forget(workspace) {
    const key = normalizeWorkspacePath(workspace)
    if (!key) return false
    const entries = readEntries()
    const next = entries.filter((entry) => entry.workspace !== key)
    if (next.length === entries.length) return false
    writeEntries(next)
    return true
  }

  /** Clear a deleted session id from every workspace while keeping model memory. */
  function forgetSession(sessionId) {
    const id = clean(sessionId)
    if (!id) return 0
    let changed = 0
    const entries = readEntries()
    const next = entries.map((entry) => {
      if (entry.sessionId !== id) return entry
      changed += 1
      return { ...entry, sessionId: '' }
    })
    if (changed) writeEntries(next)
    return changed
  }

  function list() {
    return readEntries().map((entry) => ({ ...entry }))
  }

  function mostRecent() {
    const entry = readEntries()[0]
    return entry ? { ...entry } : null
  }

  function clear() {
    fallback.clear()
    if (!storage) return
    try {
      if (typeof storage.removeItem === 'function') storage.removeItem(storageKey)
      else storage.setItem(storageKey, JSON.stringify({ version: 1, entries: [] }))
    } catch {
      try {
        storage.setItem(storageKey, JSON.stringify({ version: 1, entries: [] }))
      } catch {
        // Storage is unavailable; the cleared memory fallback is all we can do.
      }
    }
  }

  return {
    remember,
    recall,
    forget,
    forgetSession,
    list,
    mostRecent,
    clear,
    storageKey,
    maxEntries,
  }
}

export const workspaceMemory = createWorkspaceMemory()
