/**
 * Pure completion-detection and notification helpers for background sessions.
 * Framework-free so they can be unit-tested with `node --test`.
 */

export function normalizeSessionIds(values) {
  if (!values) return []
  const list = values instanceof Set
    ? [...values]
    : (Array.isArray(values) ? values : [])
  const seen = new Set()
  const out = []
  for (const value of list) {
    if (typeof value !== 'string' && typeof value !== 'number') continue
    const id = String(value).trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    out.push(id)
  }
  return out
}

export function sameSessionIdLists(a, b) {
  const left = normalizeSessionIds(a)
  const right = normalizeSessionIds(b)
  if (left.length !== right.length) return false
  const rightSet = new Set(right)
  return left.every((id) => rightSet.has(id))
}

/** Active work includes running sessions and parents waiting on subagents. */
export function computeActiveSessionIds(runningSessionIds = [], subagentsActiveSessionIds = []) {
  return new Set(normalizeSessionIds([
    ...normalizeSessionIds(runningSessionIds),
    ...normalizeSessionIds(subagentsActiveSessionIds),
  ]))
}

export function diffSessionActivity(previousActiveIds = [], nextActiveIds = []) {
  const previous = new Set(normalizeSessionIds(previousActiveIds))
  const next = new Set(normalizeSessionIds(nextActiveIds))
  const started = [...next].filter((id) => !previous.has(id))
  const finished = [...previous].filter((id) => !next.has(id))
  started.sort()
  finished.sort()
  return { started, finished }
}

/**
 * Split finished sessions into the currently open conversation vs background
 * conversations, dropping aborted/suppressed/subagent runs.
 */
export function filterCompletions(finishedIds = [], options = {}) {
  const selected = options.selectedSessionId === null || options.selectedSessionId === undefined
    ? null
    : String(options.selectedSessionId)
  const aborted = new Set(normalizeSessionIds(options.abortedSessionIds))
  const suppressed = new Set(normalizeSessionIds(options.suppressedSessionIds))
  const knownSubagents = new Set(normalizeSessionIds(options.knownSubagentIds))
  const finished = normalizeSessionIds(finishedIds)
  const eligible = finished.filter((id) => (
    !aborted.has(id) && !suppressed.has(id) && !knownSubagents.has(id)
  ))
  return {
    current: selected && eligible.includes(selected) ? [selected] : [],
    background: eligible.filter((id) => id !== selected),
    skipped: finished.filter((id) => !eligible.includes(id)),
  }
}

export function detectSessionCompletions(previousActiveIds, nextActiveIds, options = {}) {
  const { started, finished } = diffSessionActivity(previousActiveIds, nextActiveIds)
  return { started, ...filterCompletions(finished, options) }
}

export function isAbortedThread(thread) {
  return Boolean(thread?.lastAbortAt || thread?.lastRunAborted)
}

export function readAttentionState(doc = (typeof document !== 'undefined' ? document : null)) {
  if (!doc) return { visibilityState: 'visible', hasFocus: true }
  const hasFocus = typeof doc.hasFocus === 'function' ? Boolean(doc.hasFocus()) : true
  return {
    visibilityState: doc.visibilityState || 'visible',
    hasFocus,
  }
}

export function shouldShowBrowserNotification(attentionState = readAttentionState()) {
  if (!attentionState) return false
  const visibility = attentionState.visibilityState ?? 'visible'
  const hasFocus = attentionState.hasFocus !== false
  return visibility !== 'visible' || !hasFocus
}

export function shouldNotifyCompletion({
  sessionId,
  selectedSessionId = null,
  attentionState,
  notificationsEnabled = true,
  aborted = false,
  suppressed = false,
  knownSubagent = false,
} = {}) {
  if (!sessionId || !notificationsEnabled) return false
  if (aborted || suppressed || knownSubagent) return false
  if (
    selectedSessionId !== null
    && selectedSessionId !== undefined
    && String(sessionId) === String(selectedSessionId)
  ) {
    return false
  }
  return shouldShowBrowserNotification(attentionState)
}

/** Deduplicates completion side effects until the session starts running again. */
export function createCompletionDeduper() {
  const claimed = new Set()
  return {
    claim(sessionId) {
      const id = String(sessionId ?? '').trim()
      if (!id || claimed.has(id)) return false
      claimed.add(id)
      return true
    },
    release(sessionId) {
      claimed.delete(String(sessionId ?? '').trim())
    },
    has(sessionId) {
      return claimed.has(String(sessionId ?? '').trim())
    },
    clear() {
      claimed.clear()
    },
    get size() {
      return claimed.size
    },
  }
}

export function buildCompletionNotification({
  sessionId,
  title,
  body,
  labels = {},
} = {}) {
  const fallbackTitle = labels.sessionComplete || 'Conversation complete'
  const fallbackBody = labels.taskFinished || 'The task has finished.'
  return {
    title: String(title || '').trim() || fallbackTitle,
    body: fallbackBody,
    tag: `actforce-session-complete:${sessionId}`,
  }
}

export async function showBrowserNotification({
  title,
  body,
  tag,
  onClick,
  env = (typeof window !== 'undefined' ? window : null),
} = {}) {
  if (!env || !('Notification' in env) || !env.Notification) return null
  const NotificationCtor = env.Notification
  if (NotificationCtor.permission !== 'granted') return null
  try {
    const notification = new NotificationCtor(title, {
      body,
      ...(tag ? { tag } : {}),
    })
    notification.onclick = () => {
      try {
        notification.close?.()
      } catch {
        // ignore
      }
      try {
        onClick?.()
      } catch {
        // ignore
      }
    }
    return notification
  } catch {
    // Some browsers expose Notification but throw without service-worker delivery.
    return null
  }
}

export function requestNotificationPermission(env = (typeof window !== 'undefined' ? window : null)) {
  if (!env || !('Notification' in env) || !env.Notification) return Promise.resolve('unsupported')
  const NotificationCtor = env.Notification
  try {
    if (NotificationCtor.permission === 'granted') return Promise.resolve('granted')
    if (NotificationCtor.permission === 'denied') return Promise.resolve('denied')
    if (typeof NotificationCtor.requestPermission !== 'function') return Promise.resolve('unsupported')
    return Promise.resolve(NotificationCtor.requestPermission()).catch(() => 'denied')
  } catch {
    return Promise.resolve('unsupported')
  }
}
