/**
 * LRU cache for settled session snapshots (including their message context).
 * Keeps switching between sessions instant: the cached snapshot is shown first
 * while a fresh snapshot is fetched in the background.
 *
 * Pure JS with an injectable clock so TTL behaviour is unit-testable.
 */

export const DEFAULT_SESSION_CACHE_LIMIT = 8
export const DEFAULT_SESSION_CACHE_BYTES = 32 * 1024 * 1024
export const DEFAULT_SESSION_CACHE_TTL_MS = 10 * 60 * 1000

function byteLength(value) {
  let json
  try {
    json = JSON.stringify(value ?? null)
  } catch {
    return 0
  }
  if (typeof json !== 'string') return 0
  if (typeof TextEncoder !== 'undefined') {
    try {
      return new TextEncoder().encode(json).length
    } catch {
      // fall through to the conservative UTF-16 estimate
    }
  }
  return json.length * 2
}

/** Approximate serialized byte size of a snapshot/context payload. */
export function estimateSessionSnapshotBytes(snapshot) {
  return byteLength(snapshot)
}

function normalizePositiveInt(value, fallback) {
  const number = Number(value)
  if (!Number.isFinite(number) || number <= 0) return fallback
  return Math.floor(number)
}

export function createSessionViewCache(options = {}) {
  const maxEntries = normalizePositiveInt(options.maxEntries, DEFAULT_SESSION_CACHE_LIMIT)
  const maxBytes = normalizePositiveInt(options.maxBytes, DEFAULT_SESSION_CACHE_BYTES)
  const ttlMs = normalizePositiveInt(options.ttlMs, DEFAULT_SESSION_CACHE_TTL_MS)
  const now = typeof options.now === 'function' ? options.now : () => Date.now()

  /** @type {Map<string, { snapshot: any, revision: string|null, bytes: number, storedAt: number }>} */
  const entries = new Map()
  let totalBytes = 0

  const remove = (key) => {
    const entry = entries.get(key)
    if (!entry) return false
    entries.delete(key)
    totalBytes = Math.max(0, totalBytes - entry.bytes)
    return true
  }

  const isExpired = (entry, at) => (at - entry.storedAt) >= ttlMs

  const pruneExpired = (at = now()) => {
    for (const [key, entry] of [...entries]) {
      if (isExpired(entry, at)) remove(key)
    }
  }

  const evictToFit = () => {
    while (entries.size > maxEntries || (totalBytes > maxBytes && entries.size > 0)) {
      const oldestKey = entries.keys().next().value
      if (oldestKey === undefined) break
      remove(oldestKey)
    }
  }

  return {
    get(sessionId) {
      const key = String(sessionId ?? '')
      if (!key) return null
      const entry = entries.get(key)
      if (!entry) return null
      if (isExpired(entry, now())) {
        remove(key)
        return null
      }
      // Touch for LRU ordering.
      entries.delete(key)
      entries.set(key, entry)
      return entry.snapshot
    },

    getEntry(sessionId) {
      const key = String(sessionId ?? '')
      if (!key) return null
      const entry = entries.get(key)
      if (!entry) return null
      if (isExpired(entry, now())) {
        remove(key)
        return null
      }
      entries.delete(key)
      entries.set(key, entry)
      return { ...entry, snapshot: entry.snapshot }
    },

    set(sessionId, snapshot, meta = {}) {
      const key = String(sessionId ?? '')
      if (!key || !snapshot || typeof snapshot !== 'object') return false
      const at = now()
      pruneExpired(at)
      if (entries.has(key)) remove(key)
      const bytes = Number.isFinite(meta.bytes)
        ? Math.max(0, Math.floor(meta.bytes))
        : estimateSessionSnapshotBytes(snapshot)
      if (bytes > maxBytes) return false
      const revision = meta.revision
        ?? snapshot.snapshotRevision
        ?? null
      entries.set(key, {
        snapshot,
        revision: revision == null ? null : String(revision),
        bytes,
        storedAt: at,
      })
      totalBytes += bytes
      evictToFit()
      return entries.has(key)
    },

    delete(sessionId) {
      return remove(String(sessionId ?? ''))
    },

    invalidate(sessionId) {
      return remove(String(sessionId ?? ''))
    },

    has(sessionId) {
      const key = String(sessionId ?? '')
      if (!key) return false
      const entry = entries.get(key)
      if (!entry) return false
      if (isExpired(entry, now())) {
        remove(key)
        return false
      }
      return true
    },

    clear() {
      entries.clear()
      totalBytes = 0
    },

    keys() {
      pruneExpired()
      return [...entries.keys()]
    },

    stats() {
      pruneExpired()
      return {
        size: entries.size,
        totalBytes,
        maxEntries,
        maxBytes,
        ttlMs,
      }
    },
  }
}

export const sessionViewCache = createSessionViewCache()
