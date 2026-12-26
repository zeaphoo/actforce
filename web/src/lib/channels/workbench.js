/**
 * Pure view-model and action helpers for work (`presentation = workbench`)
 * channels. Framework-free so node --test can cover the data-layer logic.
 */

const VALID_WORK_STATUSES = new Set(['active', 'paused', 'stopped'])
const VALID_EXECUTION_STATUSES = new Set([
  'running',
  'succeeded',
  'failed',
  'aborted',
  'interrupted',
])
const DEFAULT_THINKING_INTERVAL_SECS = 300
export const MIN_THINKING_INTERVAL_SECS = 5
export const MAX_THINKING_INTERVAL_SECS = 86_400
const PARTICIPANT_ROLE_ORDER = { owner: 0, agent: 1, member: 2 }

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function asString(value) {
  if (typeof value === 'string') return value
  if (value === null || value === undefined) return ''
  return String(value)
}

function normalizeStringList(value) {
  if (Array.isArray(value)) {
    return value.map((entry) => asString(entry).trim()).filter((entry) => entry.length > 0)
  }
  if (typeof value === 'string') {
    return value
      .split(/\r?\n/)
      .map((entry) => entry.trim())
      .filter(Boolean)
  }
  return []
}

// ── channel / thread predicates ─────────────────────────────────────────────

export function isWorkChannel(channel) {
  return Boolean(channel && channel.kind === 'work')
}

export function workExecutionOf(thread) {
  const meta = thread?.settings?.work_execution
  if (!isObject(meta)) return null
  if (meta.role && meta.role !== 'execution') return null
  const runId = asString(meta.run_id).trim()
  if (!runId) return null
  return meta
}

export function isExecutionThread(thread) {
  return workExecutionOf(thread) !== null
}

export function normalizeWorkStatus(value) {
  const status = asString(value).trim().toLowerCase()
  return VALID_WORK_STATUSES.has(status) ? status : 'stopped'
}

export function normalizeExecutionStatus(value) {
  const status = asString(value).trim().toLowerCase()
  if (VALID_EXECUTION_STATUSES.has(status)) return status
  if (status === 'success' || status === 'completed' || status === 'done') return 'succeeded'
  if (status === 'error' || status === 'failure') return 'failed'
  if (status === 'canceled' || status === 'cancelled') return 'aborted'
  return status || 'failed'
}

// ── permissions ─────────────────────────────────────────────────────────────

export function canManageWork({ channel, user, identityId } = {}) {
  if (!channel) return false
  if (user?.role === 'admin') return true
  if (!identityId) return false
  return channel.owner_identity_id === identityId
}

export function participantControls({ canManage = false, participant, currentIdentityId } = {}) {
  const role = participant?.role
  const kind = participant?.kind
  const isAgent = kind === 'agent' || role === 'agent'
  const isOwner = role === 'owner'
  const managed = Boolean(canManage)
  return {
    canManage: managed,
    canAdd: managed,
    canRemove: managed && Boolean(participant) && !isOwner && !isAgent && role === 'member',
    canRemoveSelf: managed && participant?.identity_id === currentIdentityId && !isOwner && !isAgent,
  }
}

// ── participants ───────────────────────────────────────────────────────────

function normalizeParticipant(raw) {
  if (!isObject(raw)) return null
  const identityId = asString(raw.identity_id ?? raw.id).trim()
  if (!identityId) return null
  const rawKind = asString(raw.kind).trim().toLowerCase()
  const kind =
    rawKind === 'agent' || identityId.startsWith('agent:') ? 'agent' : 'user'
  let role = asString(raw.role).trim().toLowerCase()
  if (kind === 'agent') role = 'agent'
  if (role !== 'owner' && role !== 'member' && role !== 'agent') {
    role = 'member'
  }
  if (role === 'agent' && kind !== 'agent') role = 'member'
  const displayName =
    asString(raw.display_name ?? raw.displayName ?? raw.name).trim() || identityId
  return {
    identity_id: identityId,
    role,
    kind,
    display_name: displayName,
  }
}

export function normalizeParticipantList(raw) {
  const list = Array.isArray(raw)
    ? raw
    : Array.isArray(raw?.participants)
      ? raw.participants
      : []
  return list
    .map(normalizeParticipant)
    .filter(Boolean)
    .sort((left, right) => {
      const leftRank = PARTICIPANT_ROLE_ORDER[left.role] ?? 9
      const rightRank = PARTICIPANT_ROLE_ORDER[right.role] ?? 9
      if (leftRank !== rightRank) return leftRank - rightRank
      return (
        left.identity_id.localeCompare(right.identity_id) ||
        left.display_name.localeCompare(right.display_name)
      )
    })
}

export function participantInitial(participant) {
  const name = asString(participant?.display_name || participant?.identity_id || '?')
  return name.slice(0, 1).toUpperCase() || '?'
}

export function participantRoleKey(role) {
  if (role === 'owner') return 'channels.work.roleOwner'
  if (role === 'agent') return 'channels.work.roleAgent'
  return 'channels.work.roleMember'
}

function identityEntries(identities) {
  if (Array.isArray(identities)) return identities
  if (Array.isArray(identities?.identities)) return identities.identities
  return []
}

export function addableParticipants(identities, participants) {
  if (isObject(identities) && !Array.isArray(identities) && identities.participants !== undefined) {
    participants = identities.participants
    identities = identities.identities
  }
  const normalizedParticipants = Array.isArray(participants)
    ? participants
        .map((entry) =>
          entry?.identity_id
            ? entry
            : normalizeParticipant(entry),
        )
        .filter(Boolean)
    : []
  const existing = new Set(
    normalizedParticipants.map((entry) => entry.identity_id || entry.id).filter(Boolean),
  )
  const seen = new Set()
  const candidates = []
  for (const entry of identityEntries(identities)) {
    const id = asString(entry?.id ?? entry?.identity_id).trim()
    if (!id || id.startsWith('agent:') || existing.has(id) || seen.has(id)) continue
    if (asString(entry?.kind).trim().toLowerCase() === 'agent') continue
    seen.add(id)
    const displayName = asString(entry?.display_name ?? entry?.displayName).trim() || id
    candidates.push({ id, identity_id: id, display_name: displayName })
  }
  candidates.sort(
    (left, right) =>
      left.display_name.localeCompare(right.display_name) ||
      left.id.localeCompare(right.id),
  )
  return candidates
}

// ── work snapshot / controls ───────────────────────────────────────────────

function normalizeCurrentExecution(raw) {
  if (!isObject(raw)) return null
  const runId = asString(raw.run_id).trim()
  const threadId = asString(raw.thread_id).trim()
  if (!runId && !threadId) return null
  return {
    run_id: runId,
    thread_id: threadId,
    status: normalizeExecutionStatus(raw.status || 'running'),
    started_at: raw.started_at ? asString(raw.started_at) : null,
    session_id: raw.session_id ? asString(raw.session_id) : null,
  }
}

export function normalizeWorkSnapshot(raw) {
  const source = isObject(raw) ? raw : {}
  const interval = Number(source.thinking_interval_secs)
  return {
    autonomy_agent_id: asString(source.autonomy_agent_id),
    status: normalizeWorkStatus(source.status),
    goal: asString(source.goal),
    rules: normalizeStringList(source.rules),
    plan: normalizeStringList(source.plan),
    thinking_interval_secs:
      Number.isFinite(interval) && interval > 0
        ? Math.floor(interval)
        : DEFAULT_THINKING_INTERVAL_SECS,
    next_think_at: source.next_think_at ? asString(source.next_think_at) : null,
    current_execution: normalizeCurrentExecution(source.current_execution),
    revision: Number.isFinite(Number(source.revision))
      ? Math.max(0, Math.floor(Number(source.revision)))
      : 0,
    updated_at: asString(source.updated_at),
  }
}

export function workControlButtons({ snapshot, canManage = false } = {}) {
  if (!canManage || !snapshot) return []
  const status = normalizeWorkStatus(snapshot.status)
  if (status === 'active') {
    return [
      { action: 'pause', labelKey: 'channels.work.pause', disabled: false },
      { action: 'stop', labelKey: 'channels.work.stop', disabled: false },
    ]
  }
  if (status === 'paused') {
    return [
      { action: 'resume', labelKey: 'channels.work.resume', disabled: false },
      { action: 'stop', labelKey: 'channels.work.stop', disabled: false },
    ]
  }
  return [{ action: 'start', labelKey: 'channels.work.start', disabled: false }]
}

export function canEditWorkSettings(snapshot, canManage = false) {
  return Boolean(snapshot && canManage)
}

export function validateThinkingInterval(value) {
  if (value === '' || value === null || value === undefined) return null
  const numeric = Number(value)
  if (!Number.isFinite(numeric) || !Number.isInteger(numeric)) return null
  if (numeric < MIN_THINKING_INTERVAL_SECS || numeric > MAX_THINKING_INTERVAL_SECS) return null
  return numeric
}

// ── work.state.update event merge ──────────────────────────────────────────

export function applyWorkStateEvent(updates, event) {
  if (!event || event.type !== 'work.state.update') return updates
  const channelId = asString(event.channel_id || event.data?.channel_id).trim()
  if (!channelId) return updates
  const rawSeq = Number(event.seq)
  const seq = Number.isFinite(rawSeq) && rawSeq > 0 ? Math.floor(rawSeq) : 0
  const rawRevision = event.data?.revision ?? event.revision
  const hasRevision =
    rawRevision !== undefined &&
    rawRevision !== null &&
    Number.isFinite(Number(rawRevision))
  const revision = hasRevision ? Math.max(0, Math.floor(Number(rawRevision))) : 0
  const status = normalizeWorkStatus(event.data?.status ?? event.status)

  const isMap = updates instanceof Map
  const previous = isMap ? updates.get(channelId) : updates?.[channelId]
  if (isObject(previous)) {
    if (seq > 0 && Number(previous.seq) > 0 && seq <= Number(previous.seq)) {
      return updates
    }
    if (
      hasRevision &&
      previous.revision !== undefined &&
      previous.revision !== null &&
      revision <= Number(previous.revision)
    ) {
      return updates
    }
  }

  const entry = { seq, revision, status }
  if (isMap) {
    const next = new Map(updates)
    next.set(channelId, entry)
    return next
  }
  return { ...(updates || {}), [channelId]: entry }
}

// ── execution records ──────────────────────────────────────────────────────

export function executionRecordsView({
  threads = [],
  currentExecution = null,
  includeArchived = false,
} = {}) {
  const list = Array.isArray(threads) ? threads : []
  const currentThreadId = asString(currentExecution?.thread_id).trim()
  const currentRunId = asString(currentExecution?.run_id).trim()
  const views = []
  for (const thread of list) {
    const meta = workExecutionOf(thread)
    if (!meta) continue
    const archived = Boolean(thread.archived)
    if (archived && !includeArchived) continue
    const status = normalizeExecutionStatus(meta.status)
    const pinned = Boolean(
      status === 'running' ||
        (currentThreadId && thread.id === currentThreadId) ||
        (currentRunId && asString(meta.run_id).trim() === currentRunId),
    )
    const startedAt = meta.started_at ? asString(meta.started_at) : null
    const finishedAt = meta.finished_at ? asString(meta.finished_at) : null
    views.push({
      thread_id: thread.id,
      run_id: asString(meta.run_id),
      session_id: asString(meta.session_id),
      status,
      directive: asString(meta.directive),
      summary: asString(meta.summary),
      error: meta.error ? asString(meta.error) : null,
      name: asString(thread.name),
      started_at: startedAt,
      finished_at: finishedAt,
      started: startedAt,
      finished: finishedAt,
      updated_at: asString(thread.updated_at),
      archived,
      pinned,
    })
  }
  views.sort((left, right) => {
    if (left.pinned !== right.pinned) return left.pinned ? -1 : 1
    const updated = right.updated_at.localeCompare(left.updated_at)
    if (updated !== 0) return updated
    return String(left.thread_id).localeCompare(String(right.thread_id))
  })
  return views
}

export function findCurrentExecutionThread(threads, currentExecution) {
  if (!Array.isArray(threads)) {
    const options = threads || {}
    currentExecution = options.currentExecution
    threads = options.threads
  }
  const list = Array.isArray(threads) ? threads : []
  const threadId = asString(currentExecution?.thread_id).trim()
  const runId = asString(currentExecution?.run_id).trim()
  if (threadId) {
    const match = list.find((thread) => thread?.id === threadId && isExecutionThread(thread))
    if (match) return match
  }
  if (runId) {
    const match = list.find((thread) => {
      const meta = workExecutionOf(thread)
      return meta && asString(meta.run_id).trim() === runId
    })
    if (match) return match
  }
  return list.find((thread) => {
    const meta = workExecutionOf(thread)
    return meta && normalizeExecutionStatus(meta.status) === 'running'
  }) || null
}

// ── execution session view ─────────────────────────────────────────────────

function finiteNonNegative(value, fallback) {
  const numeric = Number(value)
  if (!Number.isFinite(numeric) || numeric < 0) return fallback
  return Math.floor(numeric)
}

export function executionSessionMeta(thread) {
  const meta = workExecutionOf(thread) || {}
  const status = normalizeExecutionStatus(meta.status)
  return {
    thread_id: asString(thread?.id),
    run_id: asString(meta.run_id),
    session_id: asString(meta.session_id),
    status,
    role: 'execution',
    directive: asString(meta.directive),
    summary: asString(meta.summary),
    error: meta.error ? asString(meta.error) : null,
    started_at: meta.started_at ? asString(meta.started_at) : null,
    finished_at: meta.finished_at ? asString(meta.finished_at) : null,
    entry_start:
      meta.entry_start === undefined || meta.entry_start === null
        ? 0
        : finiteNonNegative(meta.entry_start, 0),
    entry_end:
      meta.entry_end === undefined || meta.entry_end === null
        ? null
        : finiteNonNegative(meta.entry_end, 0),
    running: status === 'running',
  }
}

function isEmptyEntry(entry) {
  if (entry === null || entry === undefined) return true
  if (typeof entry === 'string') return entry.trim().length === 0
  if (Array.isArray(entry)) return entry.length === 0
  if (isObject(entry)) return Object.keys(entry).length === 0
  return false
}

export function sessionEntriesForRun(response) {
  const source = isObject(response) ? response : {}
  const entries = Array.isArray(source.entries)
    ? source.entries.filter((entry) => !isEmptyEntry(entry))
    : []
  const entryEndRaw = source.entry_end
  const entryEnd =
    entryEndRaw === undefined || entryEndRaw === null
      ? null
      : finiteNonNegative(entryEndRaw, 0)
  return {
    session_id: asString(source.session_id),
    run_id: asString(source.run_id),
    status: normalizeExecutionStatus(source.status),
    running: Boolean(source.running),
    entry_start: finiteNonNegative(source.entry_start, 0),
    entry_end: entryEnd,
    entries,
  }
}

function contentToText(content) {
  if (typeof content === 'string') return content
  if (!Array.isArray(content)) return ''
  return content
    .map((block) => {
      if (typeof block === 'string') return block
      if (block?.type === 'text' && typeof block.text === 'string') return block.text
      return ''
    })
    .filter(Boolean)
    .join('\n')
}

function toolResultTextOf(message) {
  if (!isObject(message)) return ''
  if (message.result !== undefined) {
    const result = message.result
    if (typeof result === 'string') return result
    if (isObject(result)) {
      if (typeof result.text === 'string') return result.text
      if (result.content !== undefined) return contentToText(result.content)
    }
    if (Array.isArray(result)) return contentToText(result)
  }
  if (message.content !== undefined) return contentToText(message.content)
  if (message.output !== undefined) return asString(message.output)
  return ''
}

function formatToolInput(input) {
  if (input === null || input === undefined || input === '') return ''
  if (typeof input === 'string') return input
  try {
    return JSON.stringify(input, null, 2)
  } catch {
    return asString(input)
  }
}

/** Turn persisted session entries into readable view items for the panel. */
export function sessionEntryItems(entries = []) {
  const list = Array.isArray(entries) ? entries : []
  const items = []
  list.forEach((entry, entryIndex) => {
    if (!isObject(entry)) return
    const entryId = asString(entry.id) || `entry-${entryIndex}`
    const timestamp = entry.timestamp ? asString(entry.timestamp) : null
    if (entry.type !== 'message') return
    const message = entry.message
    if (!isObject(message)) return
    const role = asString(message.role).toLowerCase()
    if (role === 'system') return
    if (role === 'user') {
      const text = contentToText(message.content)
      if (text.trim()) {
        items.push({
          key: `${entryId}-user`,
          entry_id: entryId,
          kind: 'user',
          role: 'user',
          text,
          timestamp,
        })
      }
      return
    }
    if (role === 'toolresult') {
      const text = toolResultTextOf(message)
      items.push({
        key: `${entryId}-tool-result`,
        entry_id: entryId,
        kind: 'tool_result',
        tool_name: asString(message.toolName || message.tool_name || 'tool'),
        text,
        is_error: Boolean(message.isError || message.is_error),
        timestamp,
      })
      return
    }
    if (role === 'assistant') {
      const blocks = Array.isArray(message.content)
        ? message.content
        : [{ type: 'text', text: contentToText(message.content) }]
      blocks.forEach((block, blockIndex) => {
        if (!isObject(block)) return
        const keyBase = `${entryId}-${blockIndex}`
        if (block.type === 'thinking' || block.type === 'reasoning') {
          const text = asString(block.thinking ?? block.text).trim()
          if (text) {
            items.push({
              key: `${keyBase}-thinking`,
              entry_id: entryId,
              kind: 'thinking',
              text,
              timestamp,
            })
          }
          return
        }
        if (block.type === 'toolCall' || block.type === 'tool_call') {
          const toolName = asString(block.toolName || block.name || 'tool')
          const input = block.input ?? block.arguments ?? {}
          items.push({
            key: `${keyBase}-tool`,
            entry_id: entryId,
            kind: 'tool',
            tool_name: toolName,
            tool_call_id: asString(block.toolCallId || block.id),
            text: formatToolInput(input),
            timestamp,
          })
          return
        }
        if (block.type === 'text') {
          const text = asString(block.text).trim()
          if (text) {
            items.push({
              key: `${keyBase}-text`,
              entry_id: entryId,
              kind: 'assistant',
              role: 'assistant',
              text,
              timestamp,
            })
          }
        }
      })
      if (message.stopReason === 'error' && message.errorMessage) {
        items.push({
          key: `${entryId}-error`,
          entry_id: entryId,
          kind: 'error',
          text: asString(message.errorMessage),
          timestamp,
        })
      }
    }
  })
  return items
}

// ── action controller (injectable for tests) ───────────────────────────────

function makeActionError(code, message, status = 403) {
  const error = new Error(message || code)
  error.code = code
  error.status = status
  return error
}

export function createWorkbenchActions({
  api,
  store,
  channelId,
  canManage = true,
  onSnapshot,
  onParticipants,
  onError,
} = {}) {
  if (!api) throw new Error('workbench actions require an api client')
  if (!channelId) throw new Error('workbench actions require a channelId')

  let snapshot = null
  let participants = []

  function report(error) {
    try {
      onError?.(error)
    } catch {
      // A listener failure must not mask the action error.
    }
    return error
  }

  function requireManage() {
    if (canManage) return null
    const error = makeActionError(
      'forbidden',
      'only the channel owner or a workspace admin can manage work settings',
      403,
    )
    throw report(error)
  }

  function acceptSnapshot(raw) {
    const next = normalizeWorkSnapshot(raw)
    snapshot = next
    onSnapshot?.(next)
    return next
  }

  async function loadSnapshot() {
    try {
      const raw = await api.getWork(channelId)
      return acceptSnapshot(raw)
    } catch (error) {
      throw report(error)
    }
  }

  async function loadParticipants() {
    try {
      const raw = await api.listParticipants(channelId)
      participants = normalizeParticipantList(raw)
      onParticipants?.(participants)
      return participants
    } catch (error) {
      throw report(error)
    }
  }

  async function control(action) {
    requireManage()
    const fn = api[`${action}Work`]
    if (typeof fn !== 'function') {
      throw report(makeActionError('unavailable', `${action}Work is unavailable`, 503))
    }
    try {
      const raw = await fn(channelId)
      return acceptSnapshot(raw)
    } catch (error) {
      throw report(error)
    }
  }

  async function sendChat(content) {
    const text = typeof content === 'string' ? content : ''
    if (!text.trim()) {
      throw report(makeActionError('empty_message', 'message cannot be empty', 400))
    }
    if (!store || typeof store.sendMessage !== 'function') {
      throw report(makeActionError('unavailable', 'channel store is unavailable', 503))
    }
    try {
      return await store.sendMessage({ channelId, content: text })
    } catch (error) {
      throw report(error)
    }
  }

  async function saveRequirements({ goal, rules, revision } = {}) {
    requireManage()
    const payload = {}
    if (goal !== undefined) payload.goal = goal === null || goal === undefined ? '' : String(goal)
    if (rules !== undefined) {
      payload.rules = normalizeStringList(rules)
    }
    if (revision !== undefined && revision !== null) payload.revision = revision
    try {
      const raw = await api.patchWork(channelId, payload)
      return acceptSnapshot(raw)
    } catch (error) {
      if (error?.status === 409 || error?.code === 'revision_conflict') {
        try {
          const fresh = await api.getWork(channelId)
          if (fresh) acceptSnapshot(fresh)
        } catch {
          // The original conflict is the actionable error.
        }
      }
      throw report(error)
    }
  }

  async function saveInterval(secs) {
    requireManage()
    const value = validateThinkingInterval(secs)
    if (value === null) {
      throw report(
        makeActionError(
          'invalid_settings',
          `thinking_interval_secs must be an integer between ${MIN_THINKING_INTERVAL_SECS} and ${MAX_THINKING_INTERVAL_SECS}`,
          400,
        ),
      )
    }
    try {
      return await api.patchChannelSettings(channelId, { thinking_interval_secs: value })
    } catch (error) {
      throw report(error)
    }
  }

  async function addParticipant(identityId) {
    requireManage()
    const id = asString(identityId).trim()
    if (!id || id.startsWith('agent:')) {
      throw report(
        makeActionError(
          'invalid_participant',
          'participant must be an existing human identity',
          400,
        ),
      )
    }
    try {
      await api.addParticipant(channelId, id)
      return await loadParticipants()
    } catch (error) {
      throw report(error)
    }
  }

  async function removeParticipant(identityId) {
    requireManage()
    const id = asString(identityId).trim()
    const existing = participants.find((entry) => entry.identity_id === id)
    if (
      id.startsWith('agent:') ||
      existing?.kind === 'agent' ||
      existing?.role === 'agent'
    ) {
      throw report(
        makeActionError('cannot_remove_agent', 'the work channel agent cannot be removed', 409),
      )
    }
    if (existing?.role === 'owner') {
      throw report(
        makeActionError('cannot_remove_owner', 'the work channel owner cannot be removed', 409),
      )
    }
    if (!id) {
      throw report(makeActionError('invalid_participant', 'participant is required', 400))
    }
    try {
      await api.removeParticipant(channelId, id)
      return await loadParticipants()
    } catch (error) {
      throw report(error)
    }
  }

  async function handleWorkStateEvent(event) {
    if (!event || event.type !== 'work.state.update') return null
    const eventChannel = asString(event.channel_id || event.data?.channel_id).trim()
    if (eventChannel && eventChannel !== channelId) return null
    return loadSnapshot()
  }

  return {
    canManage,
    loadSnapshot,
    reload: loadSnapshot,
    loadParticipants,
    start: () => control('start'),
    pause: () => control('pause'),
    resume: () => control('resume'),
    stop: () => control('stop'),
    sendChat,
    saveRequirements,
    saveInterval,
    addParticipant,
    removeParticipant,
    handleWorkStateEvent,
    getSnapshot: () => snapshot,
    getParticipants: () => participants,
  }
}
