/**
 * Small LRU cache of in-flight streaming state (streaming assistant message +
 * agent phase) keyed by session id. Allows switching away from a running
 * session and back without losing the live preview.
 */

export const DEFAULT_STREAMING_CACHE_LIMIT = 8

function normalizeEntry(input, at) {
  if (!input || typeof input !== 'object') return null
  const streamingMessage = input.streamingMessage ?? null
  const agentPhase = input.agentPhase ?? null
  const isStreaming = input.isStreaming === true
    || Boolean(streamingMessage)
    || Boolean(agentPhase)
  if (!isStreaming && !streamingMessage && !agentPhase) return null
  return {
    isStreaming,
    streamingMessage,
    agentPhase,
    updatedAt: at,
  }
}

export function createStreamingCache(options = {}) {
  const maxEntries = Number.isFinite(options.maxEntries) && options.maxEntries > 0
    ? Math.floor(options.maxEntries)
    : DEFAULT_STREAMING_CACHE_LIMIT
  const now = typeof options.now === 'function' ? options.now : () => Date.now()
  /** @type {Map<string, ReturnType<typeof normalizeEntry>>} */
  const entries = new Map()

  const touch = (key, entry) => {
    entries.delete(key)
    entries.set(key, entry)
  }

  return {
    get(sessionId) {
      const key = String(sessionId ?? '')
      if (!key) return null
      const entry = entries.get(key)
      if (!entry) return null
      touch(key, entry)
      return { ...entry }
    },

    set(sessionId, input) {
      const key = String(sessionId ?? '')
      if (!key) return false
      const entry = normalizeEntry(input, now())
      if (!entry) {
        entries.delete(key)
        return false
      }
      entries.delete(key)
      entries.set(key, entry)
      while (entries.size > maxEntries) {
        const oldest = entries.keys().next().value
        if (oldest === undefined) break
        entries.delete(oldest)
      }
      return true
    },

    delete(sessionId) {
      return entries.delete(String(sessionId ?? ''))
    },

    has(sessionId) {
      return entries.has(String(sessionId ?? ''))
    },

    clear() {
      entries.clear()
    },

    keys() {
      return [...entries.keys()]
    },

    get size() {
      return entries.size
    },
  }
}

export const streamingCache = createStreamingCache()
