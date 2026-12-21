/**
 * Per-browser-tab navigation memory.
 *
 * The active conversation/workspace is stored in `sessionStorage` (injectable
 * for tests) so a reload in the same tab keeps its place while a freshly
 * opened tab starts without inheriting the previous tab's active session.
 * Storage reads/writes are best-effort and never throw: the in-memory state is
 * still usable when storage is blocked or full.
 */

export const TAB_SESSION_STORAGE_KEY = 'actforce:tab-session:v1'
export const MAX_TAB_FIELD_CHARS = 2048
export const MAX_TAB_ID_CHARS = 128

function clean(value, max = MAX_TAB_FIELD_CHARS) {
  if (typeof value !== 'string' && typeof value !== 'number') return ''
  return String(value).trim().slice(0, max)
}

function defaultStorage() {
  try {
    if (typeof sessionStorage !== 'undefined' && sessionStorage) return sessionStorage
  } catch {
    // sessionStorage can be blocked (private mode / sandboxed iframe)
  }
  return null
}

function defaultCreateId() {
  try {
    if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
      return crypto.randomUUID()
    }
  } catch {
    // crypto may be unavailable in older/webview environments
  }
  return `tab-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
}

/** Normalize a persisted or partial tab-session object. */
export function normalizeTabSession(raw, fallbackTabId = '') {
  const source = raw && typeof raw === 'object' && !Array.isArray(raw) ? raw : {}
  const updatedAt = Number(source.updatedAt)
  return {
    tabId: clean(source.tabId, MAX_TAB_ID_CHARS) || clean(fallbackTabId, MAX_TAB_ID_CHARS) || '',
    sessionId: clean(source.sessionId ?? source.threadId),
    channelId: clean(source.channelId),
    workspace: clean(source.workspace ?? source.cwd),
    modelId: clean(source.modelId ?? source.llmModelId),
    updatedAt: Number.isFinite(updatedAt) && updatedAt > 0 ? updatedAt : 0,
  }
}

export function createTabSession(options = {}) {
  const storage = options.storage !== undefined ? options.storage : defaultStorage()
  const storageKey = options.storageKey || TAB_SESSION_STORAGE_KEY
  const now = options.now || (() => Date.now())
  const createId = options.createId || defaultCreateId

  let tabId = clean(options.tabId, MAX_TAB_ID_CHARS)
  let state = null

  function ensureTabId() {
    if (!tabId) tabId = clean(createId(), MAX_TAB_ID_CHARS) || 'tab'
    return tabId
  }

  function readStored() {
    if (!storage) return null
    let raw = null
    try {
      raw = storage.getItem(storageKey)
    } catch {
      return null
    }
    if (!raw) return null
    try {
      const parsed = JSON.parse(raw)
      return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : null
    } catch {
      return null
    }
  }

  function load() {
    if (state) return { ...state }
    const parsed = readStored()
    const storedTabId = parsed?.tabId ? clean(parsed.tabId, MAX_TAB_ID_CHARS) : ''
    if (storedTabId) tabId = storedTabId
    const normalized = normalizeTabSession(parsed, ensureTabId())
    normalized.tabId = ensureTabId()
    state = normalized
    return { ...state }
  }

  function persist(next) {
    if (!storage) return
    try {
      storage.setItem(storageKey, JSON.stringify({
        version: 1,
        tabId: next.tabId,
        sessionId: next.sessionId,
        channelId: next.channelId,
        workspace: next.workspace,
        modelId: next.modelId,
        updatedAt: next.updatedAt,
      }))
    } catch {
      // Keep the state in memory for this tab; the next navigation can retry.
    }
  }

  function save(patch = {}) {
    const source = patch && typeof patch === 'object' && !Array.isArray(patch) ? patch : {}
    const current = load()
    const next = { ...current, tabId: ensureTabId() }
    let changed = false

    if (Object.prototype.hasOwnProperty.call(source, 'sessionId')) {
      next.sessionId = clean(source.sessionId)
      changed = true
    } else if (Object.prototype.hasOwnProperty.call(source, 'threadId')) {
      next.sessionId = clean(source.threadId)
      changed = true
    }
    if (Object.prototype.hasOwnProperty.call(source, 'channelId')) {
      next.channelId = clean(source.channelId)
      changed = true
    }
    if (Object.prototype.hasOwnProperty.call(source, 'workspace')) {
      next.workspace = clean(source.workspace)
      changed = true
    } else if (Object.prototype.hasOwnProperty.call(source, 'cwd')) {
      next.workspace = clean(source.cwd)
      changed = true
    }
    if (Object.prototype.hasOwnProperty.call(source, 'modelId')) {
      next.modelId = clean(source.modelId)
      changed = true
    } else if (Object.prototype.hasOwnProperty.call(source, 'llmModelId')) {
      next.modelId = clean(source.llmModelId)
      changed = true
    }
    if (!changed) return { ...current }

    const timestamp = Number(now())
    next.updatedAt = Number.isFinite(timestamp) && timestamp > 0 ? timestamp : 0
    state = next
    persist(next)
    return { ...next }
  }

  function clear() {
    const next = {
      tabId: ensureTabId(),
      sessionId: '',
      channelId: '',
      workspace: '',
      modelId: '',
      updatedAt: 0,
    }
    state = next
    if (storage) {
      try {
        if (typeof storage.removeItem === 'function') storage.removeItem(storageKey)
        else storage.setItem(storageKey, '')
      } catch {
        // Ignore blocked storage; the in-memory reset already happened.
      }
    }
    return { ...next }
  }

  return {
    load,
    save,
    clear,
    get tabId() {
      return ensureTabId()
    },
    storageKey,
  }
}

export const tabSession = createTabSession()
