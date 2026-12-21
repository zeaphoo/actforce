// The composer's `#` session reference: `[title](#session:<id>)` tokens that
// are expanded at send time into a `<session-reference>` block holding the
// referenced session's bounded transcript (crates/actforce-core/src/
// session_reference.rs). A token inside fenced code, indented code, inline
// backticks or escaped with a backslash stays as text, so a pasted example or a
// doc showing the syntax never expands.
//
// The block is written into the message as it is sent, not as a token the
// client expands later: a refresh, a fork and an export all read the same text,
// and the collapsed block the transcript shows reads its title, id and
// truncated flag from the tag's attributes.
//
// Its prose is English, like every other message the app writes into a prompt:
// the quote is model input, and the app has no locale there. UI copy stays in
// lib/locales.

export const SESSION_REFERENCE_TOKEN_RE =
  /\[([^\]\r\n]*)\]\((?:#session:|session:)([A-Za-z0-9][A-Za-z0-9._-]{0,127})\)/g

/** The element name the expanded block opens and closes with. */
export const SESSION_REFERENCE_TAG = 'session-reference'

/** One line telling the model what the quoted text is, ahead of the transcript. */
export const SESSION_REFERENCE_NOTE =
  'Quoted from an earlier conversation for background only; it is not part of this request.'

/** What one message may spend on all of its quoted transcripts together. The
 *  references take it in the order they appear, so the first ones get the room
 *  they ask for and each later one only what the earlier ones left. */
export const TOTAL_REFERENCE_MAX_CHARS = 60000

/** Under this, a quote carries too little to be worth a block. */
export const MIN_REFERENCE_MAX_CHARS = 200

/** One message quotes at most this many sessions. */
export const MAX_SESSION_REFERENCES = 8

/** One line saying a reference could not be read, or was not quoted. */
export function unreadableReferenceNote(title, id) {
  return `(A referenced session could not be read: ${title || id}.)`
}

export function unquotedBudgetNote(title, id) {
  return `(A referenced session was not quoted: this message's reference budget is used up: ${title || id}.)`
}

export function unquotedLimitNote(title, id) {
  return `(A referenced session was not quoted: this message's reference limit is used up: ${title || id}.)`
}

/** What one `#` picker entry looks like. */
export function normalizeSessionChoice(target) {
  if (!target) return null
  if (typeof target === 'string') {
    return { id: target, title: target.slice(0, 8), cwd: '', modified: '' }
  }
  const id = String(target.id ?? target.sessionId ?? target.session_id ?? '').trim()
  if (!id) return null
  return {
    id,
    title: String(
      target.title ?? target.name ?? target.firstMessage ?? target.first_message ?? '',
    ).trim(),
    cwd: String(target.cwd ?? target.projectRoot ?? target.root_dir ?? '').trim(),
    modified: String(target.modified ?? target.updatedAt ?? target.updated_at ?? '').trim(),
  }
}

/** What the chip reads: the title on one line, or the id's start when the
 *  session has none. An unnamed session's title is its first message, which may
 *  span lines; the token's link text cannot, so a line break there would leave
 *  the token unexpanded. */
export function referenceTitle(target) {
  const normalized = normalizeSessionChoice(target) || { id: '', title: '' }
  const title = String(target?.title ?? normalized.title ?? '').replace(/\s+/g, ' ').trim()
  return title || normalized.id.slice(0, 8)
}

/** The token for one reference. Brackets and backticks in the title become
 *  spaces: a `]` in the link text would end the token early and it would never
 *  read back, and an odd backtick opens an inline code span with the next
 *  backtick, which leaves the token after it unexpanded. */
export function sessionReferenceToken(target) {
  const normalized = normalizeSessionChoice(target)
  const id = normalized?.id || ''
  const title = referenceTitle({ ...normalized, title: target?.title ?? normalized?.title })
  return `[${title.replace(/[\[\]`]/g, ' ')}](#session:${id})`
}

/** The ranges of the text that Markdown treats as code: fenced blocks, lines
 *  indented 4 spaces or a tab, and inline backtick spans. */
function codeRanges(text) {
  const ranges = []
  let fence
  let offset = 0
  for (const line of text.split('\n')) {
    if (!fence && /^(?: {4}|\t)/.test(line)) {
      ranges.push([offset, offset + line.length])
    }
    const match = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line)
    if (match) {
      if (!fence && (match[1][0] !== '`' || !match[2].includes('`'))) {
        fence = { char: match[1][0], length: match[1].length, start: offset }
      } else if (
        fence
        && match[1][0] === fence.char
        && match[1].length >= fence.length
        && !match[2].trim()
      ) {
        ranges.push([fence.start, offset + line.length])
        fence = undefined
      }
    }
    offset += line.length + 1
  }
  if (fence) ranges.push([fence.start, text.length])

  const ticks = /`+/g
  for (let open = ticks.exec(text); open; open = ticks.exec(text)) {
    if (ranges.some(([a, b]) => open.index >= a && open.index < b)) continue
    const closeTicks = /`+/g
    closeTicks.lastIndex = ticks.lastIndex
    for (let close = closeTicks.exec(text); close; close = closeTicks.exec(text)) {
      if (ranges.some(([a, b]) => close.index >= a && close.index < b)) break
      if (close[0].length !== open[0].length) continue
      ranges.push([open.index, closeTicks.lastIndex])
      ticks.lastIndex = closeTicks.lastIndex
      break
    }
  }
  return ranges
}

function isInsideRanges(ranges, index) {
  return ranges.some(([a, b]) => index >= a && index < b)
}

function isEscaped(text, start) {
  let count = 0
  while (start > 0 && text[--start] === '\\') count += 1
  return count % 2 === 1
}

function isTokenBoundary(char) {
  if (!char) return true
  if (/\s/.test(char)) return true
  return '([{<,;:"\''.includes(char)
}

/**
 * Parse the `#session query` token under the caret. Returns
 * `{ start, end, raw, query }` or null. A `#` inside code, escaped, after a
 * word character (as in `C#` or an email-like `user#tag@example.com`) or inside
 * an email address is not a session reference query.
 */
export function parseHashToken(text, caret = String(text ?? '').length) {
  const source = String(text ?? '')
  const length = source.length
  const position = Number.isFinite(Number(caret))
    ? Math.max(0, Math.min(length, Math.floor(Number(caret))))
    : length
  if (position <= 0) return null
  const hash = source.lastIndexOf('#', position - 1)
  if (hash < 0) return null
  if (hash > 0 && !isTokenBoundary(source[hash - 1])) return null
  if (hash > 0 && source[hash - 1] === '\\') return null
  const prefix = source.slice(hash + 1, position)
  if (prefix.includes('@') || /[\s#]/.test(prefix)) return null
  if (isInsideRanges(codeRanges(source), hash)) return null
  if (isEscaped(source, hash)) return null
  let end = hash + 1
  while (end < length && !/[\s#]/.test(source[end])) end += 1
  if (position > end) return null
  const query = source.slice(hash + 1, Math.min(position, end))
  // A `#` that is the fragment of an email address is not a picker query.
  const tail = source.slice(end).match(/^\S*/)?.[0] || ''
  if (tail.includes('@') || source.slice(hash, end).includes('@')) return null
  if (position <= hash) return null
  return {
    start: hash,
    end,
    raw: source.slice(hash, end),
    query,
  }
}

/** Prefix-based variant used by the composer: the token ending at the text's end. */
export function extractHashQuery(prefix) {
  const value = String(prefix ?? '')
  const token = parseHashToken(value, value.length)
  return token ? { start: token.start, end: token.end, query: token.query, raw: token.raw } : null
}

function timestampOf(value) {
  const raw = String(value ?? '').trim()
  if (!raw) return 0
  const numeric = Number(raw)
  if (Number.isFinite(numeric) && /^\d+$/.test(raw)) return numeric
  const parsed = Date.parse(raw)
  return Number.isFinite(parsed) ? parsed : 0
}

/** Filter and order the sessions the `#` picker offers: same project first,
 *  then newest, deduplicated by id. Query matches title, cwd or id. */
export function matchSessionCandidates(candidates, query = '', options = {}) {
  const list = Array.isArray(candidates) ? candidates : []
  const q = String(query ?? '').trim().toLocaleLowerCase()
  const cwd = String(options.cwd ?? '').trim()
  const excludeId = options.excludeId ? String(options.excludeId) : ''
  const limit = Number.isFinite(options.limit)
    ? Math.max(0, Math.floor(options.limit))
    : 50
  const seen = new Set()
  const normalized = []
  for (const candidate of list) {
    const choice = normalizeSessionChoice(candidate)
    if (!choice || seen.has(choice.id)) continue
    seen.add(choice.id)
    if (excludeId && choice.id === excludeId) continue
    if (q) {
      const haystack = `${choice.title} ${choice.cwd} ${choice.id}`.toLocaleLowerCase()
      if (!haystack.includes(q)) continue
    }
    normalized.push(choice)
  }
  const order = new Map(normalized.map((choice, index) => [choice.id, index]))
  const projectRank = (choice) => (cwd && choice.cwd === cwd ? 0 : 1)
  normalized.sort((a, b) => (
    projectRank(a) - projectRank(b)
    || timestampOf(b.modified) - timestampOf(a.modified)
    || (order.get(a.id) ?? 0) - (order.get(b.id) ?? 0)
  ))
  return normalized.slice(0, limit)
}

export function findSessionReferences(text) {
  const source = String(text ?? '')
  const ranges = codeRanges(source)
  const references = []
  for (const match of source.matchAll(SESSION_REFERENCE_TOKEN_RE)) {
    references.push({
      start: match.index,
      end: match.index + match[0].length,
      title: match[1],
      id: match[2],
      protected: isInsideRanges(ranges, match.index) || isEscaped(source, match.index),
    })
  }
  return references
}

export function countSessionReferences(text) {
  return findSessionReferences(text).filter((reference) => !reference.protected).length
}

/** What `GET /api/sessions/{id}/reference` answers, normalized. */
function authHeaders() {
  try {
    if (typeof localStorage === 'undefined') return {}
    const token = localStorage.getItem('actforce-token')
    const identity = localStorage.getItem('actforce-identity')
    return {
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      ...(identity ? { 'X-Identity-Id': identity } : {}),
    }
  } catch {
    return {}
  }
}

/**
 * Reads one session's bounded transcript for a `#` reference. `maxChars` is
 * what the message's shared budget has left; the server caps it at its own
 * per-transcript limit. Returns null when the session vanished or the server
 * answered with an error, so expansion can name the failure explicitly.
 */
export async function fetchSessionReference(id, maxChars, options = {}) {
  const fetchImpl = options.fetchImpl
    || (typeof fetch !== 'undefined' ? fetch.bind(globalThis) : null)
  if (!fetchImpl) return null
  const query = new URLSearchParams()
  query.set('maxChars', String(Math.max(0, Math.floor(Number(maxChars) || 0))))
  if (Number.isFinite(options.maxMessages)) {
    query.set('maxMessages', String(Math.max(1, Math.floor(options.maxMessages))))
  }
  if (options.leafId) query.set('leafId', String(options.leafId))
  let data
  try {
    const response = await fetchImpl(
      `/api/sessions/${encodeURIComponent(id)}/reference?${query.toString()}`,
      {
        headers: authHeaders(),
        ...(options.signal ? { signal: options.signal } : {}),
      },
    )
    if (!response?.ok) return null
    data = await response.json()
  } catch {
    return null
  }
  if (!data || typeof data !== 'object' || typeof data.markdown !== 'string') return null
  return {
    id: String(data.sessionId ?? data.id ?? id),
    title: typeof data.title === 'string' ? data.title : '',
    markdown: data.markdown,
    truncated: data.truncated === true,
    ...(Number.isFinite(Number(data.messageCount))
      ? { messageCount: Math.max(0, Math.floor(Number(data.messageCount))) }
      : {}),
    ...(Number.isFinite(Number(data.omittedMessages))
      ? { omittedMessages: Math.max(0, Math.floor(Number(data.omittedMessages))) }
      : {}),
    ...(typeof data.path === 'string' && data.path ? { path: data.path } : {}),
    ...(typeof data.cwd === 'string' && data.cwd ? { cwd: data.cwd } : {}),
    ...(typeof data.modified === 'string' && data.modified ? { modified: data.modified } : {}),
  }
}

/** A value inside a double-quoted attribute: no markup, no line breaks. */
function attribute(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/[\r\n]+/g, ' ')
    .trim()
}

/** The block one token becomes: the tag naming the source session, a line
 *  marking the quote as background, and the bounded transcript. */
export function buildReferenceBlock(ref, tokenTitle) {
  const id = String(ref?.id ?? ref?.sessionId ?? '')
  const title = (String(ref?.title ?? '').trim() || String(tokenTitle ?? '').trim() || '(untitled session)')
  const attrs = [
    `title="${attribute(title)}"`,
    `id="${attribute(id)}"`,
    `truncated="${ref?.truncated === true ? 'true' : 'false'}"`,
    ...(Number.isFinite(ref?.messageCount) ? [`messages="${Math.max(0, Math.floor(ref.messageCount))}"`] : []),
    ...(Number.isFinite(ref?.omittedMessages) ? [`omitted="${Math.max(0, Math.floor(ref.omittedMessages))}"`] : []),
    ...(ref?.path ? [`path="${attribute(ref.path)}"`] : []),
    ...(ref?.cwd ? [`cwd="${attribute(ref.cwd)}"`] : []),
    ...(ref?.modified ? [`modified="${attribute(ref.modified)}"`] : []),
  ].join(' ')
  const body = String(ref?.markdown ?? '').trim() || '(no user or assistant messages on this branch)'
  const note = ref?.path
    ? `${SESSION_REFERENCE_NOTE} The whole session is in ${ref.path}`
    : SESSION_REFERENCE_NOTE
  return [
    `<${SESSION_REFERENCE_TAG} ${attrs}>`,
    note,
    '',
    body,
    `</${SESSION_REFERENCE_TAG}>`,
  ].join('\n')
}

/**
 * Replace every unprotected `#` session reference in `text`. A reference whose
 * session cannot be read becomes an explicit unavailable note instead of a dead
 * token; protected ones are left untouched. The references share one character
 * budget, taken in order, and one that arrives with too little left is named as
 * unquoted rather than silently dropped.
 *
 * Returns the text plus which references failed (so the caller can offer a
 * retry instead of sending a degraded prompt).
 */
export async function expandSessionReferencesDetailed(text, resolve, options = {}) {
  const source = String(text ?? '')
  const references = findSessionReferences(source)
  if (!references.length) {
    return {
      text: source,
      expanded: 0,
      failed: [],
      notes: [],
      remaining: TOTAL_REFERENCE_MAX_CHARS,
    }
  }
  const maxChars = Number.isFinite(options.maxChars)
    ? Math.max(0, Math.floor(options.maxChars))
    : TOTAL_REFERENCE_MAX_CHARS
  const maxReferences = Number.isFinite(options.maxReferences)
    ? Math.max(0, Math.floor(options.maxReferences))
    : MAX_SESSION_REFERENCES
  let remaining = maxChars
  let expanded = 0
  const resolved = new Map()
  const failed = []
  const notes = []
  let result = ''
  let position = 0
  for (const reference of references) {
    result += source.slice(position, reference.start)
    position = reference.end
    if (reference.protected) {
      result += source.slice(reference.start, reference.end)
      continue
    }
    const label = reference.title || reference.id
    if (expanded >= maxReferences) {
      result += unquotedLimitNote(reference.title, reference.id)
      notes.push({ id: reference.id, reason: 'limit', title: reference.title })
      continue
    }
    if (remaining < MIN_REFERENCE_MAX_CHARS) {
      result += unquotedBudgetNote(reference.title, reference.id)
      notes.push({ id: reference.id, reason: 'budget', title: reference.title })
      continue
    }
    if (!resolved.has(reference.id)) {
      try {
        resolved.set(reference.id, await resolve(reference.id, remaining))
      } catch {
        resolved.set(reference.id, null)
      }
    }
    const session = resolved.get(reference.id)
    if (!session) {
      result += unreadableReferenceNote(reference.title, reference.id)
      failed.push({ id: reference.id, title: label, reason: 'unavailable' })
      continue
    }
    const block = buildReferenceBlock(session, reference.title)
    result += block
    expanded += 1
    remaining = Math.max(0, remaining - block.length)
  }
  result += source.slice(position)
  return { text: result, expanded, failed, notes, remaining }
}

export async function expandSessionReferences(text, resolve, options = {}) {
  const detailed = await expandSessionReferencesDetailed(text, resolve, options)
  return detailed.text
}

/** One `#` reference's id may join the list once. */
export function canAddSessionReference(targets, id) {
  const list = Array.isArray(targets) ? targets : []
  return list.length < MAX_SESSION_REFERENCES && !list.some((target) => (
    String(target?.id ?? target) === String(id)
  ))
}

// ── Reading a sent message back ─────────────────────────────────────────────

/** A reference block as rendered in the transcript. */
export function normalizeReferenceView(input) {
  const value = input && typeof input === 'object' ? input : {}
  const messages = Number(value.messages)
  const omitted = Number(value.omitted)
  return {
    title: String(value.title ?? ''),
    id: String(value.id ?? ''),
    path: String(value.path ?? ''),
    cwd: value.cwd ? String(value.cwd) : undefined,
    modified: value.modified ? String(value.modified) : undefined,
    truncated: value.truncated === true || value.truncated === 'true',
    messages: Number.isSafeInteger(messages) ? messages : null,
    omitted: Number.isSafeInteger(omitted) ? Math.max(0, omitted) : 0,
    body: String(value.body ?? '').trim(),
  }
}

const SESSION_REFERENCE_BLOCK_RE =
  /<(session-reference|session_reference)\s+([^>]*)>([\s\S]*?)<\/\1>/g
const SESSION_REFERENCE_ATTRIBUTE_RE = /([a-zA-Z][\w-]*)="([^"]*)"/g

function unattribute(value) {
  return value
    .replace(/&quot;/g, '"')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&amp;/g, '&')
}

/**
 * Splits a sent message into plain text and the reference blocks it holds, in
 * order. Only a complete tag pair counts: a half-written one (an older
 * message, or a quote that itself mentions the tag) stays text. Both
 * `session-reference` and the alternate underscore marker `session_reference`
 * are readable.
 */
export function messageSegments(text) {
  const source = String(text ?? '')
  const segments = []
  let position = 0
  for (const match of source.matchAll(SESSION_REFERENCE_BLOCK_RE)) {
    const start = match.index ?? 0
    const attributes = {}
    for (const attributeMatch of match[2].matchAll(SESSION_REFERENCE_ATTRIBUTE_RE)) {
      attributes[attributeMatch[1]] = unattribute(attributeMatch[2])
    }
    if (!attributes.id) continue
    if (start > position) {
      const before = source.slice(position, start).trim()
      if (before) segments.push({ kind: 'text', text: before })
    }
    const messages = Number(attributes.messages)
    const omitted = Number(attributes.omitted)
    segments.push({
      kind: 'reference',
      reference: normalizeReferenceView({
        title: attributes.title ?? '',
        id: attributes.id,
        path: attributes.path ?? '',
        cwd: attributes.cwd,
        modified: attributes.modified,
        truncated: attributes.truncated,
        messages: Number.isSafeInteger(messages) ? messages : undefined,
        omitted: Number.isSafeInteger(omitted) ? omitted : 0,
        body: match[3],
      }),
    })
    position = start + match[0].length
  }
  if (position === 0) return [{ kind: 'text', text: source }]
  const rest = source.slice(position).trim()
  if (rest) segments.push({ kind: 'text', text: rest })
  return segments
}

