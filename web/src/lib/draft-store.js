/**
 * Per-conversation composer draft persistence.
 *
 * Drafts are throttled (300ms by default), bounded (50 entries, 20k chars per
 * entry) and stored as one JSON blob so injected storage stays easy to test.
 */

export const DRAFT_STORAGE_KEY = 'actforce:composer-drafts:v1'
export const MAX_DRAFT_ENTRIES = 50
export const MAX_DRAFT_CHARS = 20000
export const DRAFT_THROTTLE_MS = 300

const DRAFT_PREFIX = '__draft__'

export function buildDraftKey(threadId, cwd = '') {
  const id = String(threadId ?? '').trim()
  if (id && id !== DRAFT_PREFIX) return id
  const root = String(cwd ?? '').trim()
  return `${DRAFT_PREFIX}:${root}`
}

function defaultStorage() {
  try {
    if (typeof localStorage !== 'undefined' && localStorage) return localStorage
  } catch {
    // storage may be blocked (private mode / sandbox)
  }
  return null
}

function normalizeEntries(value) {
  const raw = Array.isArray(value)
    ? value
    : (Array.isArray(value?.drafts) ? value.drafts : [])
  const entries = []
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue
    const key = typeof item.key === 'string' ? item.key : ''
    if (!key) continue
    const text = typeof item.text === 'string' ? item.text.slice(0, MAX_DRAFT_CHARS) : ''
    if (!text) continue
    const updatedAt = Number.isFinite(Number(item.updatedAt)) ? Number(item.updatedAt) : 0
    entries.push({ key, text, updatedAt })
  }
  return entries
}

export function createDraftStore(options = {}) {
  const storage = options.storage !== undefined ? options.storage : defaultStorage()
  const storageKey = options.storageKey || DRAFT_STORAGE_KEY
  const throttleMs = Number.isFinite(options.throttleMs) ? Math.max(0, options.throttleMs) : DRAFT_THROTTLE_MS
  const maxEntries = Number.isFinite(options.maxEntries) ? Math.max(1, options.maxEntries) : MAX_DRAFT_ENTRIES
  const maxChars = Number.isFinite(options.maxChars) ? Math.max(1, options.maxChars) : MAX_DRAFT_CHARS
  const setTimeoutFn = options.setTimeoutFn || ((fn, ms) => setTimeout(fn, ms))
  const clearTimeoutFn = options.clearTimeoutFn || ((id) => clearTimeout(id))
  const now = options.now || (() => Date.now())

  const pending = new Map()
  let timer = null
  let lastTimestamp = 0

  const clip = (text) => String(text ?? '').slice(0, maxChars)

  function readEntries() {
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

  function writeEntries(entries) {
    if (!storage) return
    const payload = JSON.stringify({
      version: 1,
      drafts: entries.slice(0, maxEntries).map((entry) => ({
        key: entry.key,
        text: clip(entry.text),
        updatedAt: entry.updatedAt,
      })),
    })
    try {
      storage.setItem(storageKey, payload)
    } catch {
      // QuotaExceeded: drop the oldest half and retry once.
      const trimmed = entries.slice(0, Math.max(1, Math.floor(maxEntries / 2)))
      try {
        storage.setItem(storageKey, JSON.stringify({
          version: 1,
          drafts: trimmed.map((entry) => ({
            key: entry.key,
            text: clip(entry.text),
            updatedAt: entry.updatedAt,
          })),
        }))
      } catch {
        // give up; drafts remain available in memory for this session
      }
    }
  }

  function scheduleFlush() {
    if (timer !== null) return
    timer = setTimeoutFn(() => {
      timer = null
      flush()
    }, throttleMs)
  }

  function loadDraft(key) {
    if (!key) return ''
    if (pending.has(key)) return pending.get(key) || ''
    const entry = readEntries().find((item) => item.key === key)
    return entry?.text || ''
  }

  function saveDraft(key, text) {
    if (!key) return
    const next = clip(text)
    pending.delete(key)
    pending.set(key, next)
    scheduleFlush()
  }

  function clearDraft(key) {
    if (!key) return
    pending.delete(key)
    const entries = readEntries().filter((item) => item.key !== key)
    writeEntries(entries)
  }

  function flush() {
    if (timer !== null) {
      clearTimeoutFn(timer)
      timer = null
    }
    if (pending.size === 0) return
    const entries = readEntries()
    const byKey = new Map(entries.map((entry) => [entry.key, entry]))
    const existingMax = entries.reduce((max, entry) => Math.max(max, entry.updatedAt || 0), 0)
    const base = Math.max(now(), existingMax + 1, lastTimestamp + 1)
    let offset = 0
    for (const [key, text] of pending) {
      byKey.delete(key)
      if (text) {
        byKey.set(key, { key, text: clip(text), updatedAt: base + offset })
        offset += 1
      }
    }
    lastTimestamp = base + offset
    pending.clear()
    const next = [...byKey.values()]
      .sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0))
      .slice(0, maxEntries)
    writeEntries(next)
  }

  function getStats() {
    return {
      pending: pending.size,
      throttled: timer !== null,
      maxEntries,
      maxChars,
    }
  }

  return {
    loadDraft,
    saveDraft,
    clearDraft,
    flush,
    getStats,
    storageKey,
  }
}

export const composerDraftStore = createDraftStore()
