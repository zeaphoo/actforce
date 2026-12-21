/**
 * Pure helpers for server-side session search results, snippets and locate
 * targets. Kept free of React/DOM imports so they can be unit tested with
 * `node --test`.
 */

export const SEARCH_QUERY_MAX = 200

export function normalizeSearchQuery(value) {
  return String(value ?? '').trim()
}

export function isSearchableQuery(value) {
  const query = normalizeSearchQuery(value)
  if (!query) return false
  return Array.from(query).length <= SEARCH_QUERY_MAX
}

export function buildSessionSearchUrl(query) {
  const value = normalizeSearchQuery(query)
  return `/api/sessions/search?q=${encodeURIComponent(value)}`
}

/**
 * Split a query into whitespace-separated terms while keeping double-quoted
 * phrases together. Mirrors the server's `parse_terms` so highlighting within
 * snippets uses the same phrase boundaries.
 */
export function parseSearchTerms(query) {
  const terms = []
  let current = ''
  let quoted = false
  for (const ch of Array.from(String(query ?? ''))) {
    if (ch === '"' && (quoted || current.length === 0)) {
      if (quoted && current.length > 0) {
        terms.push(current)
        current = ''
      }
      if (quoted) current = ''
      quoted = !quoted
    } else if (!quoted && /\s/.test(ch)) {
      if (current.length > 0) {
        terms.push(current)
        current = ''
      }
    } else {
      current += ch
    }
  }
  if (current.length > 0) terms.push(current)
  const unique = []
  for (const term of terms) {
    if (term && !unique.includes(term)) unique.push(term)
  }
  return unique
}

function asString(value) {
  return value == null ? '' : String(value)
}

function sessionOf(item) {
  return item && typeof item.session === 'object' && item.session ? item.session : {}
}

export function normalizeSessionSearchHit(item = {}) {
  const source = item && typeof item === 'object' ? item : {}
  const session = sessionOf(source)
  const rawSnippet = source.snippet && typeof source.snippet === 'object' ? source.snippet : null
  const before = asString(source.before ?? rawSnippet?.before)
  const matchText = asString(
    source.matchText ?? source.match ?? source.match_text ?? rawSnippet?.match,
  )
  const after = asString(source.after ?? rawSnippet?.after)
  const rawSnippetText = typeof source.snippet === 'string'
    ? source.snippet
    : asString(rawSnippet?.text ?? rawSnippet?.snippet)
  const snippet = rawSnippetText || [before, matchText, after].filter(Boolean).join('')

  const sessionId = asString(source.sessionId ?? source.session_id ?? session.id)
  const firstMessage = asString(session.firstMessage ?? session.first_message)
  const titleFallback = firstMessage === '(no messages)' ? '' : firstMessage
  const title = asString(
    source.title
    ?? session.name
    ?? titleFallback,
  )
  const blockValue = source.blockIndex ?? source.block_index
  const blockIndex = Number.isInteger(blockValue) && blockValue >= 0 ? blockValue : null
  const modified = asString(source.modified ?? source.updatedAt ?? session.modified)
  const updatedAt = asString(source.updatedAt ?? source.modified ?? session.modified)

  return {
    sessionId,
    title,
    entryId: source.entryId ?? source.entry_id ?? null,
    blockIndex,
    role: source.role ?? null,
    titleMatch: Boolean(source.titleMatch ?? source.title_match),
    before,
    matchText,
    after,
    snippet,
    modified,
    updatedAt,
    cwd: asString(source.cwd ?? session.cwd),
    projectId: source.projectId ?? source.project_id ?? session.projectId ?? null,
    projectName: source.projectName ?? source.project_name ?? session.projectName ?? null,
  }
}

export function normalizeSessionSearchResponse(data, fallbackQuery = '') {
  const source = data && typeof data === 'object' ? data : {}
  const list = Array.isArray(source.results) ? source.results : []
  return {
    query: asString(source.query ?? fallbackQuery),
    results: list.map(normalizeSessionSearchHit).filter((hit) => hit.sessionId),
    truncated: Boolean(source.truncated),
  }
}

export function buildSearchTarget(result) {
  const hit = normalizeSessionSearchHit(result)
  if (!hit.sessionId) return null
  return {
    sessionId: hit.sessionId,
    entryId: hit.entryId || null,
    blockIndex: hit.blockIndex,
    titleMatch: hit.titleMatch,
  }
}

export function resolveLocateTarget(raw) {
  if (!raw || typeof raw !== 'object') return null
  const sessionId = asString(raw.sessionId).trim()
  if (!sessionId) return null
  const entry = raw.entryId == null ? null : asString(raw.entryId).trim()
  const blockValue = raw.blockIndex
  const blockIndex = Number.isInteger(blockValue) && blockValue >= 0 ? blockValue : null
  return {
    sessionId,
    entryId: entry || null,
    blockIndex,
    titleMatch: Boolean(raw.titleMatch),
    query: raw.query == null ? '' : asString(raw.query),
    nonce: raw.nonce == null ? '' : asString(raw.nonce),
  }
}

export function targetBelongsToThread(target, threadId) {
  if (!target || !threadId) return false
  return String(target.sessionId) === String(threadId)
}

export function findMessageIndexForTarget(messages, entryIds, target) {
  if (!Array.isArray(messages) || !target?.entryId) return -1
  const wanted = String(target.entryId)
  for (let index = 0; index < messages.length; index += 1) {
    const message = messages[index]
    const id = message?.entryId ?? message?.id ?? (Array.isArray(entryIds) ? entryIds[index] : null)
    if (id != null && String(id) === wanted) return index
  }
  return -1
}

function escapeRegExp(value) {
  return String(value).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

/**
 * Split text into unmatched/matched segments for every occurrence of the query
 * terms (case-insensitive). Overlapping ranges are merged.
 */
export function splitHighlightParts(text, terms = []) {
  const source = asString(text)
  if (!source) return []
  const usable = (Array.isArray(terms) ? terms : [])
    .map((term) => asString(term))
    .filter(Boolean)
  if (usable.length === 0) return [{ text: source, match: false }]

  const pattern = new RegExp(
    usable
      .slice()
      .sort((a, b) => b.length - a.length)
      .map(escapeRegExp)
      .join('|'),
    'gi',
  )
  const ranges = []
  let found = pattern.exec(source)
  while (found) {
    if (!found[0]) {
      pattern.lastIndex += 1
    } else {
      ranges.push([found.index, found.index + found[0].length])
    }
    found = pattern.exec(source)
  }
  if (ranges.length === 0) return [{ text: source, match: false }]

  ranges.sort((a, b) => a[0] - b[0] || a[1] - b[1])
  const merged = []
  for (const range of ranges) {
    const last = merged[merged.length - 1]
    if (last && range[0] <= last[1]) {
      last[1] = Math.max(last[1], range[1])
    } else {
      merged.push([...range])
    }
  }

  const parts = []
  let cursor = 0
  for (const [start, end] of merged) {
    if (start > cursor) parts.push({ text: source.slice(cursor, start), match: false })
    if (end > start) parts.push({ text: source.slice(start, end), match: true })
    cursor = end
  }
  if (cursor < source.length) parts.push({ text: source.slice(cursor), match: false })
  return parts
}

/** Segments for a search hit snippet: prefer server-provided match boundaries. */
export function snippetSegments(result, query = '') {
  const hit = result?.matchText !== undefined && result?.before !== undefined
    ? result
    : normalizeSessionSearchHit(result)
  if (hit.matchText) {
    const parts = []
    if (hit.before) parts.push({ text: hit.before, match: false })
    parts.push({ text: hit.matchText, match: true })
    if (hit.after) parts.push({ text: hit.after, match: false })
    return parts
  }
  return splitHighlightParts(hit.snippet, parseSearchTerms(query || hit.title || ''))
}
