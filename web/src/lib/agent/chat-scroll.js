/**
 * Pure scroll anchor helpers for the chat transcript.
 *
 * A saved position is either pinned to the bottom (`atBottom`) or anchored to
 * a rendered message entry id plus the entry's offset from the viewport top.
 * Also keeps a small per-session in-memory store for switching back and forth.
 */

export const DEFAULT_BOTTOM_THRESHOLD = 120
export const CHAT_SCROLL_TAIL_TOLERANCE = 8

function clamp(value, min, max) {
  const number = Number(value)
  if (!Number.isFinite(number)) return min
  return Math.min(Math.max(number, min), max)
}

export function isNearBottom({
  scrollTop = 0,
  scrollHeight = 0,
  clientHeight = 0,
  threshold = DEFAULT_BOTTOM_THRESHOLD,
} = {}) {
  const distance = Number(scrollHeight) - Number(scrollTop) - Number(clientHeight)
  if (!Number.isFinite(distance)) return true
  return distance < threshold
}

/** True when the scroll box is within `tolerance` pixels of its tail. */
export function isScrollAtTail(
  scrollTop,
  clientHeight,
  scrollHeight,
  tolerance = CHAT_SCROLL_TAIL_TOLERANCE,
) {
  const top = Number(scrollTop)
  const client = Number(clientHeight)
  const height = Number(scrollHeight)
  const slack = Number.isFinite(Number(tolerance)) ? Number(tolerance) : CHAT_SCROLL_TAIL_TOLERANCE
  if (!Number.isFinite(top) || !Number.isFinite(client) || !Number.isFinite(height)) return true
  return top + client >= height - slack
}

/**
 * Keep an anchored element at its viewport offset when a disclosure toggles.
 * Collapsing content above it moves it up, so the container scrolls up by the
 * same distance; expanding content moves it down and scrolls to follow it.
 */
export function resolveFoldAnchorScroll(scrollTop, anchorTopBefore, anchorTopAfter) {
  const top = Number(scrollTop)
  const before = Number(anchorTopBefore)
  const after = Number(anchorTopAfter)
  if (!Number.isFinite(top)) return 0
  if (!Number.isFinite(before) || !Number.isFinite(after)) return Math.max(0, top)
  return Math.max(0, top + after - before)
}

export function normalizeScrollAnchor(anchor) {
  if (!anchor || typeof anchor !== 'object') return null
  if (anchor.atBottom) {
    return { atBottom: true, entryId: null, offset: 0, scrollTop: null }
  }
  const entryId = anchor.entryId == null || anchor.entryId === ''
    ? null
    : String(anchor.entryId)
  const offset = Number.isFinite(Number(anchor.offset)) ? Number(anchor.offset) : 0
  const scrollTop = Number.isFinite(Number(anchor.scrollTop))
    ? Math.max(0, Number(anchor.scrollTop))
    : null
  if (!entryId && scrollTop === null) return null
  return { atBottom: false, entryId, offset, scrollTop }
}

/** Pick the first rendered entry intersecting the viewport (top-down). */
export function pickAnchorEntry(entries = [], viewportTop = 0, viewportBottom = 0) {
  if (!Array.isArray(entries) || entries.length === 0) return null
  const normalized = entries
    .filter((entry) => entry && entry.entryId != null)
    .map((entry) => ({
      entryId: String(entry.entryId),
      top: Number(entry.top),
      bottom: Number(entry.bottom),
    }))
    .filter((entry) => Number.isFinite(entry.top) && Number.isFinite(entry.bottom))
    .sort((a, b) => a.top - b.top)
  for (const entry of normalized) {
    if (entry.bottom > viewportTop && entry.top < viewportBottom) return entry
  }
  return null
}

export function captureScrollAnchor({
  entries = [],
  viewportTop = 0,
  viewportBottom = 0,
  atBottom = false,
  scrollTop = null,
} = {}) {
  if (atBottom) return { atBottom: true, entryId: null, offset: 0, scrollTop: null }
  const entry = pickAnchorEntry(entries, viewportTop, viewportBottom)
  if (!entry) {
    return normalizeScrollAnchor({ atBottom: false, entryId: null, offset: 0, scrollTop })
  }
  return {
    atBottom: false,
    entryId: entry.entryId,
    offset: entry.top - Number(viewportTop || 0),
    scrollTop: Number.isFinite(Number(scrollTop)) ? Math.max(0, Number(scrollTop)) : null,
  }
}

/**
 * Compute the scrollTop that restores an anchor. Returns `null` when the anchor
 * entry is not currently rendered and there is no fallback scrollTop.
 */
export function computeRestoreScrollTop(anchor, {
  scrollTop = 0,
  viewportTop = 0,
  entries = [],
  maxScrollTop = 0,
} = {}) {
  const max = Math.max(0, Number.isFinite(Number(maxScrollTop)) ? Number(maxScrollTop) : 0)
  const normalized = normalizeScrollAnchor(anchor)
  if (!normalized) return null
  if (normalized.atBottom) return max
  if (normalized.entryId) {
    const match = (Array.isArray(entries) ? entries : []).find(
      (entry) => entry && String(entry.entryId) === normalized.entryId,
    )
    if (match) {
      const top = Number(match.top)
      if (Number.isFinite(top)) {
        return clamp(
          Number(scrollTop) + (top - Number(viewportTop)) - normalized.offset,
          0,
          max,
        )
      }
    }
  }
  if (normalized.scrollTop !== null) return clamp(normalized.scrollTop, 0, max)
  return null
}

export function createScrollPositionStore(options = {}) {
  const maxEntries = Number.isFinite(options.maxEntries) && options.maxEntries > 0
    ? Math.floor(options.maxEntries)
    : 64
  const positions = new Map()

  return {
    get(sessionId) {
      const key = String(sessionId ?? '')
      if (!key) return null
      const value = positions.get(key)
      if (!value) return null
      positions.delete(key)
      positions.set(key, value)
      return { ...value }
    },

    set(sessionId, anchor) {
      const key = String(sessionId ?? '')
      if (!key) return false
      const normalized = normalizeScrollAnchor(anchor)
      if (!normalized) {
        positions.delete(key)
        return false
      }
      positions.delete(key)
      positions.set(key, normalized)
      while (positions.size > maxEntries) {
        const oldest = positions.keys().next().value
        if (oldest === undefined) break
        positions.delete(oldest)
      }
      return true
    },

    delete(sessionId) {
      return positions.delete(String(sessionId ?? ''))
    },

    clear() {
      positions.clear()
    },

    get size() {
      return positions.size
    },
  }
}

export const scrollPositions = createScrollPositionStore()
