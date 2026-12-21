/**
 * Pure helpers for the agent stream's read-only diagnostics snapshot.
 *
 * The live connection keeps a small bounded log of recent events and gaps in
 * memory. These helpers summarize/redact payloads and normalize the snapshot
 * shape so it is safe to render and copy without exposing large bodies or
 * credential-looking fields.
 */

export const MAX_RECENT_EVENTS = 50
export const MAX_RECENT_GAPS = 50

const VALID_STATUSES = new Set(['connecting', 'open', 'reconnecting', 'closed'])
const VALID_SHARED_MODES = new Set(['leader', 'follower', 'direct', 'pending', 'none'])
const SENSITIVE_KEY = /(?:password|passwd|secret|token|api[_-]?key|authorization|cookie|credential|private[_-]?key|session[_-]?key)/i
const DEFAULT_LIMITS = {
  maxStringLength: 160,
  maxArrayLength: 8,
  maxDepth: 3,
  maxKeys: 24,
}

export function truncateString(value, maxLength = DEFAULT_LIMITS.maxStringLength) {
  if (typeof value !== 'string') return value
  const limit = Number.isFinite(maxLength) && maxLength >= 0 ? Math.floor(maxLength) : 160
  if (value.length <= limit) return value
  return `${value.slice(0, limit)}… (+${value.length - limit} chars)`
}

export function estimateBytes(value) {
  if (value === undefined) return 0
  try {
    const raw = JSON.stringify(value)
    return raw ? raw.length : 0
  } catch {
    return 0
  }
}

export function redactValue(value, options = {}, depth = 0) {
  const limits = { ...DEFAULT_LIMITS, ...options }
  if (value === null || value === undefined) return null
  if (typeof value === 'string') return truncateString(value, limits.maxStringLength)
  if (typeof value === 'number' || typeof value === 'boolean') return value
  if (typeof value !== 'object') return String(value)
  if (depth >= limits.maxDepth) {
    if (Array.isArray(value)) return `[Array(${value.length})]`
    return `[Object(${Object.keys(value).length})]`
  }
  if (Array.isArray(value)) {
    const out = value
      .slice(0, limits.maxArrayLength)
      .map((item) => redactValue(item, options, depth + 1))
    if (value.length > limits.maxArrayLength) {
      out.push(`… (+${value.length - limits.maxArrayLength} more)`)
    }
    return out
  }
  const entries = Object.entries(value)
  const out = {}
  for (const [key, item] of entries.slice(0, limits.maxKeys)) {
    out[key] = SENSITIVE_KEY.test(key)
      ? '[redacted]'
      : redactValue(item, options, depth + 1)
  }
  if (entries.length > limits.maxKeys) {
    out.__truncated__ = `+${entries.length - limits.maxKeys} keys`
  }
  return out
}

export function summarizeStreamEvent(frame, options = {}) {
  const data = frame?.data ?? frame ?? null
  const type = typeof data?.type === 'string' && data.type ? data.type : 'unknown'
  let subtype = null
  if (typeof data?.assistantMessageEvent?.type === 'string') {
    subtype = data.assistantMessageEvent.type
  } else if (typeof data?.event?.type === 'string' && data.event.type !== type) {
    subtype = data.event.type
  }
  const rawSeq = Number(frame?.seq)
  const time = Number.isFinite(frame?.time)
    ? frame.time
    : typeof options.now === 'function'
      ? options.now()
      : Number.isFinite(options.now)
        ? options.now
        : Date.now()
  const detail = redactValue(data, {
    maxStringLength: options.maxStringLength ?? DEFAULT_LIMITS.maxStringLength,
    maxArrayLength: options.maxArrayLength ?? 6,
    maxDepth: options.maxDepth ?? 2,
    maxKeys: options.maxKeys ?? 12,
  })
  return {
    type,
    ...(subtype ? { subtype } : {}),
    seq: Number.isFinite(rawSeq) ? rawSeq : 0,
    channel: typeof frame?.channel === 'string' ? frame.channel : '',
    time,
    bytes: estimateBytes(data),
    detail,
  }
}

export function appendRecent(items, item, limit = MAX_RECENT_EVENTS) {
  const list = Array.isArray(items) ? items : []
  const bounded = Math.max(
    1,
    Number.isFinite(limit) ? Math.floor(limit) : MAX_RECENT_EVENTS,
  )
  const next = [...list, item]
  return next.length > bounded ? next.slice(next.length - bounded) : next
}

export const appendRecentEvent = appendRecent
export const appendRecentGap = appendRecent

function normalizeChannelEntry(name, raw) {
  const value = raw && typeof raw === 'object' ? raw : {}
  const cursor = Number.isFinite(Number(value.cursor)) && value.cursor !== null
    ? Number(value.cursor)
    : null
  const lastSeq = Number.isFinite(Number(value.lastSeq))
    ? Math.max(0, Number(value.lastSeq))
    : 0
  return {
    channel: String(name),
    cursor,
    lastSeq,
    subscribed: Boolean(value.subscribed),
    connectedOnce: Boolean(value.connectedOnce),
  }
}

export function normalizeChannelMap(rawChannels) {
  const entries = []
  if (rawChannels instanceof Map) {
    entries.push(...rawChannels.entries())
  } else if (Array.isArray(rawChannels)) {
    for (const item of rawChannels) {
      if (Array.isArray(item)) entries.push(item)
      else if (item && typeof item === 'object' && typeof item.channel === 'string') {
        entries.push([item.channel, item])
      }
    }
  } else if (rawChannels && typeof rawChannels === 'object') {
    entries.push(...Object.entries(rawChannels))
  }
  const normalized = {}
  entries
    .filter(([name]) => typeof name === 'string' && name)
    .sort(([left], [right]) => String(left).localeCompare(String(right)))
    .forEach(([name, value]) => {
      normalized[name] = normalizeChannelEntry(name, value)
    })
  return normalized
}

function normalizeEventEntry(raw, now) {
  const value = raw && typeof raw === 'object' ? raw : {}
  if (value.detail === undefined && value.data !== undefined) {
    return summarizeStreamEvent(value, { now })
  }
  const rawSeq = Number(value.seq)
  const time = Number.isFinite(value.time) ? value.time : now
  return {
    type: typeof value.type === 'string' && value.type ? value.type : 'unknown',
    ...(typeof value.subtype === 'string' && value.subtype ? { subtype: value.subtype } : {}),
    seq: Number.isFinite(rawSeq) ? rawSeq : 0,
    channel: typeof value.channel === 'string' ? value.channel : '',
    time,
    bytes: Number.isFinite(Number(value.bytes)) ? Math.max(0, Number(value.bytes)) : 0,
    detail: redactValue(value.detail ?? null, { maxStringLength: 160, maxDepth: 3 }),
  }
}

function normalizeGapEntry(raw, now) {
  const value = raw && typeof raw === 'object' ? raw : {}
  const isResync = value.kind === 'resync' || value.type === 'resync'
  const from = Number.isFinite(Number(value.from)) ? Number(value.from) : null
  const to = Number.isFinite(Number(value.to)) ? Number(value.to) : null
  return {
    kind: isResync ? 'resync' : 'gap',
    channel: typeof value.channel === 'string' ? value.channel : '',
    time: Number.isFinite(value.time) ? value.time : now,
    ...(typeof value.reason === 'string' && value.reason ? { reason: value.reason } : {}),
    ...(from !== null ? { from } : {}),
    ...(to !== null ? { to } : {}),
  }
}

export function normalizeConnectionSnapshot(input = {}, options = {}) {
  const now = Number.isFinite(options.now) ? options.now : Date.now()
  const raw = input && typeof input === 'object' ? input : {}
  const rawStatus = typeof raw.status === 'string' ? raw.status : 'closed'
  const status = VALID_STATUSES.has(rawStatus)
    ? rawStatus
    : rawStatus === 'idle'
      ? 'closed'
      : 'closed'
  const rawMode =
    typeof raw.sharedMode === 'string'
      ? raw.sharedMode
      : typeof raw.mode === 'string'
        ? raw.mode
        : typeof raw.shared?.mode === 'string'
          ? raw.shared.mode
          : 'none'
  const sharedMode = VALID_SHARED_MODES.has(rawMode) ? rawMode : 'none'
  const eventLimit = Number.isFinite(options.eventLimit)
    ? Math.max(1, Math.floor(options.eventLimit))
    : MAX_RECENT_EVENTS
  const gapLimit = Number.isFinite(options.gapLimit)
    ? Math.max(1, Math.floor(options.gapLimit))
    : MAX_RECENT_GAPS
  const rawEvents = Array.isArray(raw.events) ? raw.events : []
  const events = rawEvents
    .slice(-eventLimit)
    .map((entry) => normalizeEventEntry(entry, now))
  const rawGaps = Array.isArray(raw.gaps) ? raw.gaps : []
  const gaps = rawGaps
    .slice(-gapLimit)
    .map((entry) => normalizeGapEntry(entry, now))
  const reconnectCount = Number.isFinite(Number(raw.reconnectCount))
    ? Math.max(0, Math.floor(Number(raw.reconnectCount)))
    : 0
  return {
    at: Number.isFinite(raw.at) ? raw.at : now,
    status,
    ready: Boolean(raw.ready),
    sharedMode,
    reconnectCount,
    channels: normalizeChannelMap(raw.channels),
    events,
    gaps,
    shared: {
      mode: sharedMode,
      leaderId: typeof raw.shared?.leaderId === 'string'
        ? raw.shared.leaderId
        : typeof raw.leaderId === 'string'
          ? raw.leaderId
          : null,
      tabId: typeof raw.shared?.tabId === 'string'
        ? raw.shared.tabId
        : typeof raw.tabId === 'string'
          ? raw.tabId
          : null,
    },
  }
}
