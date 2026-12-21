/**
 * Transcript reducer ported from Pi Star's `session-state.ts`.
 *
 * Owns the canonical message window and entry ids, early tool-result copies
 * (`activeToolResults`), run phase, pending bash card and compaction banner.
 * Also understands optional `actforce:process` custom messages from the
 * agent-core compatibility engine.
 */

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function extractMessageText(message) {
  if (!isObject(message)) return ''
  const content = message.content
  if (typeof content === 'string') return content
  if (!Array.isArray(content)) return ''
  return content
    .map((block) => (
      isObject(block) && block.type === 'text' && typeof block.text === 'string'
        ? block.text
        : ''
    ))
    .filter(Boolean)
    .join('\n')
}

function imageSignature(block) {
  if (!isObject(block) || block.type !== 'image') return ''
  const source = isObject(block.source) ? block.source : null
  if (source) {
    return [
      source.type === 'url' ? 'url' : 'base64',
      typeof source.media_type === 'string' ? source.media_type : '',
      typeof source.data === 'string' ? source.data : '',
      typeof source.url === 'string' ? source.url : '',
    ].join(':')
  }
  const flat = block
  const deferred = flat.deferred === true || (!flat.data && typeof flat.url === 'string')
  return [
    deferred ? 'url' : 'base64',
    typeof flat.mimeType === 'string' ? flat.mimeType : (typeof flat.mediaType === 'string' ? flat.mediaType : ''),
    typeof flat.data === 'string' ? flat.data : '',
    typeof flat.url === 'string' ? flat.url : '',
  ].join(':')
}

/** Stable optimistic-bubble key for a user message (text + image signatures). */
export function userMessageKey(message) {
  if (!isObject(message)) return JSON.stringify({ text: '', images: [] })
  const content = message.content
  if (typeof content === 'string') return JSON.stringify({ text: content, images: [] })
  if (!Array.isArray(content)) return JSON.stringify({ text: '', images: [] })
  return JSON.stringify({
    text: extractMessageText(message),
    images: content.map(imageSignature).filter(Boolean),
  })
}

export const INITIAL_SESSION_STATE = createInitialSessionState()

export function createInitialSessionState() {
  return {
    messages: [],
    entryIds: [],
    activeToolResults: new Map(),
    pendingBash: null,
    agentRunning: false,
    agentPhase: null,
    isCompacting: false,
    compactError: null,
    compactResult: null,
  }
}

function resolveUpdate(previous, update) {
  return typeof update === 'function' ? update(previous) : update
}

/**
 * One canonical toolResult per toolCallId. Replayed `message_end` updates the
 * existing slot instead of adding another card; first slot keeps its position.
 */
export function normalizeToolResults(messages) {
  let indexById = null
  let next = null
  for (let index = 0; index < messages.length; index += 1) {
    const message = messages[index]
    if (!isObject(message) || message.role !== 'toolResult' || !message.toolCallId) {
      if (next) next.push(message)
      continue
    }
    if (!indexById) indexById = new Map()
    const first = indexById.get(message.toolCallId)
    if (first === undefined) {
      indexById.set(message.toolCallId, next ? next.length : index)
      if (next) next.push(message)
      continue
    }
    if (!next) next = messages.slice(0, index)
    next[first] = message
  }
  return next ?? messages
}

export function isProcessMessage(message) {
  return isObject(message)
    && message.role === 'custom'
    && message.customType === 'actforce:process'
}

/**
 * Collapse duplicate live `actforce:process` messages sharing `details.id`,
 * keeping the latest payload at the first position.
 */
export function normalizeProcessMessages(messages) {
  let indexById = null
  let next = null
  for (let index = 0; index < messages.length; index += 1) {
    const message = messages[index]
    const id = isProcessMessage(message) && isObject(message.details)
      && typeof message.details.id === 'string'
      && message.details.id
      ? message.details.id
      : null
    if (!id) {
      if (next) next.push(message)
      continue
    }
    if (!indexById) indexById = new Map()
    const first = indexById.get(id)
    if (first === undefined) {
      indexById.set(id, next ? next.length : index)
      if (next) next.push(message)
      continue
    }
    if (!next) next = messages.slice(0, index)
    next[first] = message
  }
  return next ?? messages
}

/** Early tool copies are only for calls without a canonical result yet. */
export function pruneActiveToolResults(active, messages) {
  if (active.size === 0) return active
  let next = null
  for (const message of messages) {
    if (!isObject(message) || message.role !== 'toolResult' || !active.has(message.toolCallId)) continue
    if (!next) next = new Map(active)
    next.delete(message.toolCallId)
  }
  return next ?? active
}

function hasCanonicalToolResult(messages, toolCallId) {
  return messages.some((message) => (
    isObject(message) && message.role === 'toolResult' && message.toolCallId === toolCallId
  ))
}

function setEarlyToolResult(state, result, removeId) {
  const id = result?.toolCallId ?? removeId
  if (!id) return state.activeToolResults
  if (result && hasCanonicalToolResult(state.messages, id)) {
    if (!state.activeToolResults.has(id)) return state.activeToolResults
    const next = new Map(state.activeToolResults)
    next.delete(id)
    return next
  }
  if (!result && !state.activeToolResults.has(id)) return state.activeToolResults
  const next = new Map(state.activeToolResults)
  if (result) next.set(id, result)
  else next.delete(id)
  return next
}

function withMessages(state, messages, entryIds = state.entryIds) {
  const normalized = normalizeToolResults(messages)
  const activeToolResults = pruneActiveToolResults(state.activeToolResults, normalized)
  if (
    normalized === state.messages
    && entryIds === state.entryIds
    && activeToolResults === state.activeToolResults
  ) {
    return state
  }
  return { ...state, messages: normalized, entryIds, activeToolResults }
}

export function buildEarlyToolResult(input) {
  const { result } = input
  if (!isObject(result) || !Array.isArray(result.content)) return null
  const early = {
    role: 'toolResult',
    toolCallId: input.toolCallId,
    toolName: input.toolName,
    content: result.content,
    isError: result.isError ?? input.isError,
    details: result.details,
    usage: result.usage,
    durationMs: input.durationMs ?? result.durationMs,
  }
  if (result.timestamp !== undefined) early.timestamp = result.timestamp
  return early
}

/** Build a custom process message from a `process_update` / `process_end` payload. */
export function processToCustomMessage(process, timestamp) {
  if (!isObject(process)) return null
  const id = typeof process.id === 'string' ? process.id : undefined
  const content = typeof process.content === 'string' ? process.content : ''
  const msgTimestamp = timestamp !== undefined
    ? timestamp
    : (typeof process.timestamp === 'number' ? process.timestamp : undefined)
  return {
    role: 'custom',
    customType: 'actforce:process',
    content,
    display: true,
    details: { version: 1, ...process, ...(id !== undefined ? { id } : {}) },
    ...(msgTimestamp !== undefined ? { timestamp: msgTimestamp } : {}),
  }
}

function upsertProcessMessage(messages, message) {
  const id = isObject(message.details) && typeof message.details.id === 'string'
    ? message.details.id
    : null
  if (!id) return [...messages, message]
  const index = messages.findIndex((existing) => (
    isProcessMessage(existing)
    && isObject(existing.details)
    && existing.details.id === id
  ))
  if (index === -1) return [...messages, message]
  return [...messages.slice(0, index), message, ...messages.slice(index + 1)]
}

/**
 * @typedef {Object} SessionStateAction
 * @property {string} type
 */

export function sessionStateReducer(state, action) {
  if (!isObject(action)) return state
  switch (action.type) {
    case 'session/reset':
      return createInitialSessionState()

    case 'messages/update': {
      const messages = resolveUpdate(state.messages, action.update)
      return withMessages(state, messages)
    }

    case 'messages/append': {
      if (isProcessMessage(action.message)) {
        return withMessages(state, upsertProcessMessage(state.messages, action.message))
      }
      return withMessages(state, [...state.messages, action.message])
    }

    case 'messages/deliverUser': {
      const optimisticKey = action.optimisticKey
      const deliveredKey = userMessageKey(action.delivered)
      const lastIndex = state.messages.length - 1
      const last = state.messages[lastIndex]
      const replaceAt = (index) => {
        if (state.messages[index] === action.delivered) return state
        return withMessages(state, [
          ...state.messages.slice(0, index),
          action.delivered,
          ...state.messages.slice(index + 1),
        ])
      }
      if (optimisticKey && deliveredKey === optimisticKey) {
        if (
          isObject(last)
          && last.role === 'user'
          && userMessageKey(last) === optimisticKey
        ) {
          return replaceAt(lastIndex)
        }
        // Retrying/reusing an existing user bubble (no new optimistic entry) or
        // reconciling after a non-adjacent optimistic bubble: replace the latest
        // matching user message instead of appending a duplicate.
        for (let index = state.messages.length - 1; index >= 0; index -= 1) {
          const message = state.messages[index]
          if (
            isObject(message)
            && message.role === 'user'
            && userMessageKey(message) === optimisticKey
          ) {
            return replaceAt(index)
          }
        }
      }
      // Queued prompts can be confirmed out of send order: a delivered prompt
      // may match an earlier optimistic bubble while pendingPromptKey points at
      // a later one. Only reconcile bubbles that are still optimistic.
      if (optimisticKey && deliveredKey) {
        for (let index = state.messages.length - 1; index >= 0; index -= 1) {
          const message = state.messages[index]
          if (
            isObject(message)
            && message.role === 'user'
            && !message.entryId
            && userMessageKey(message) === deliveredKey
          ) {
            return replaceAt(index)
          }
        }
      }
      // The backend can expand the pending prompt (attachments etc.), changing
      // its display key while it remains the adjacent optimistic bubble.
      if (
        optimisticKey
        && isObject(last)
        && last.role === 'user'
        && !last.entryId
        && userMessageKey(last) === optimisticKey
      ) {
        return replaceAt(lastIndex)
      }
      if (isObject(action.delivered) && action.delivered.entryId) {
        for (let index = state.messages.length - 1; index >= 0; index -= 1) {
          const message = state.messages[index]
          if (
            isObject(message)
            && message.role === 'user'
            && message.entryId === action.delivered.entryId
          ) {
            return replaceAt(index)
          }
        }
      }
      return withMessages(state, [...state.messages, action.delivered])
    }

    case 'messages/remove': {
      const index = state.messages.lastIndexOf(action.message)
      if (index === -1) return state
      return withMessages(state, [
        ...state.messages.slice(0, index),
        ...state.messages.slice(index + 1),
      ])
    }

    case 'messages/replace':
      return withMessages(state, action.messages, action.entryIds)

    case 'messages/context': {
      const messages = action.mode === 'prepend'
        ? [...action.messages, ...state.messages]
        : action.messages
      const entryIds = action.mode === 'prepend'
        ? [...action.entryIds, ...state.entryIds]
        : action.entryIds
      return withMessages(state, messages, entryIds)
    }

    case 'process/update':
    case 'process/end': {
      const message = processToCustomMessage(action.process, action.timestamp)
      if (!message) return state
      return withMessages(state, upsertProcessMessage(state.messages, message))
    }

    case 'entryIds/update':
      return { ...state, entryIds: resolveUpdate(state.entryIds, action.update) }

    case 'tools/update': {
      const updated = resolveUpdate(state.activeToolResults, action.update)
      const activeToolResults = pruneActiveToolResults(updated, state.messages)
      return activeToolResults === state.activeToolResults
        ? state
        : { ...state, activeToolResults }
    }

    case 'tools/updateOne': {
      const activeToolResults = pruneActiveToolResults(
        setEarlyToolResult(state, action.result),
        state.messages,
      )
      return activeToolResults === state.activeToolResults
        ? state
        : { ...state, activeToolResults }
    }

    case 'tools/clear':
      return state.activeToolResults.size === 0
        ? state
        : { ...state, activeToolResults: new Map() }

    case 'toolExecution/start': {
      const phase = state.agentPhase
      const tools = phase?.kind === 'running_tools' ? [...phase.tools] : []
      if (!tools.some((tool) => tool.id === action.id)) {
        tools.push({ id: action.id, name: action.name })
      }
      return { ...state, agentPhase: { kind: 'running_tools', tools } }
    }

    case 'toolExecution/update': {
      const earlyResult = buildEarlyToolResult({
        toolCallId: action.id,
        toolName: action.name,
        result: action.result,
      })
      const activeToolResults = earlyResult
        ? pruneActiveToolResults(setEarlyToolResult(state, earlyResult), state.messages)
        : state.activeToolResults
      const phase = state.agentPhase
      const existingTools = phase?.kind === 'running_tools' ? [...phase.tools] : []
      const existing = existingTools.find((tool) => tool.id === action.id)
      const updated = {
        id: action.id,
        name: action.name || existing?.name || 'tool',
        progress: action.progress ?? existing?.progress,
      }
      return {
        ...state,
        activeToolResults,
        agentPhase: {
          kind: 'running_tools',
          tools: [...existingTools.filter((tool) => tool.id !== action.id), updated],
        },
      }
    }

    case 'toolExecution/end': {
      const earlyResult = buildEarlyToolResult({
        toolCallId: action.id,
        toolName: action.name,
        result: action.result,
        isError: action.isError,
        durationMs: action.durationMs,
      })
      // The browser wire omits `result` on tool_execution_end and relies on the
      // following canonical toolResult message. Keep the last streaming
      // snapshot (including codemode `details.calls` and bash truncation info)
      // until that message lands instead of blanking the card.
      const existing = action.id ? state.activeToolResults.get(action.id) : undefined
      const keptResult = earlyResult
        ?? (existing
          ? {
            ...existing,
            ...(action.isError !== undefined ? { isError: action.isError } : {}),
            ...(action.durationMs !== undefined ? { durationMs: action.durationMs } : {}),
          }
          : null)
      const nextActive = keptResult
        ? setEarlyToolResult(state, keptResult, action.id)
        : state.activeToolResults
      const activeToolResults = pruneActiveToolResults(nextActive, state.messages)
      const phase = state.agentPhase
      if (phase?.kind !== 'running_tools') {
        return activeToolResults === state.activeToolResults
          ? state
          : { ...state, activeToolResults }
      }
      const tools = phase.tools.filter((tool) => tool.id !== action.id)
      return {
        ...state,
        activeToolResults,
        agentPhase: tools.length === 0
          ? { kind: 'waiting_model' }
          : { kind: 'running_tools', tools },
      }
    }

    case 'bash/pending':
      return state.pendingBash === action.pending
        ? state
        : { ...state, pendingBash: action.pending }

    case 'run/started':
      return {
        ...state,
        agentRunning: true,
        agentPhase: action.phase,
      }

    case 'run/updateRunning': {
      const agentRunning = resolveUpdate(state.agentRunning, action.update)
      return agentRunning === state.agentRunning
        ? state
        : { ...state, agentRunning }
    }

    case 'run/settled':
      return {
        ...state,
        agentRunning: false,
        agentPhase: null,
        activeToolResults: state.activeToolResults.size === 0
          ? state.activeToolResults
          : new Map(),
      }

    case 'run/idle':
      return {
        ...state,
        agentRunning: false,
        agentPhase: null,
      }

    case 'phase/update': {
      const agentPhase = resolveUpdate(state.agentPhase, action.update)
      return agentPhase === state.agentPhase
        ? state
        : { ...state, agentPhase }
    }

    case 'phase/set':
      return state.agentPhase === action.phase
        ? state
        : { ...state, agentPhase: action.phase }

    case 'compaction/start':
      return {
        ...state,
        isCompacting: true,
        compactError: null,
        compactResult: null,
      }

    case 'compaction/setActive':
      return state.isCompacting === action.active
        ? state
        : { ...state, isCompacting: action.active }

    case 'compaction/setResult':
      return state.compactResult === action.result
        ? state
        : { ...state, compactResult: action.result }

    case 'compaction/setError':
      return state.compactError === action.error && state.compactResult === null
        ? state
        : { ...state, compactError: action.error, compactResult: null }

    case 'compaction/dismissError':
      return state.compactError === null
        ? state
        : { ...state, compactError: null }

    case 'compaction/clearResult':
      return state.compactResult === null
        ? state
        : { ...state, compactResult: null }

    case 'compaction/finish': {
      if (action.error) {
        return {
          ...state,
          isCompacting: false,
          compactError: action.error,
          compactResult: null,
        }
      }
      if (action.aborted) return { ...state, isCompacting: false }
      return {
        ...state,
        isCompacting: false,
        compactError: null,
        compactResult: action.result ?? null,
      }
    }

    default:
      return state
  }
}
