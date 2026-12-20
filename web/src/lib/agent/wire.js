/**
 * Client-side projection of server agent wire events (contracts §4).
 *
 * This is a defensive mirror of the server trim rules: drop irrelevant/oversized
 * events, strip provider signatures, enrich tool-call deltas from a partial
 * message, slim nested/codemode tool events and clip large payloads. The module
 * is pure and framework-agnostic.
 */

import { OMITTED_WIRE_EVENT_TYPES, WIRE_EVENT_TYPES } from './types.js'

export const CODEMODE_SNAPSHOT_CALL_LIMIT = 200

/** Per-string clipping threshold for event payloads (contracts §4.3). */
export const MAX_EVENT_TEXT_CHARS = 64 * 1024

/** Total serialized event budget before aggressive shrinking. */
export const MAX_EVENT_BYTES = 512 * 1024

const SIGNATURE_FIELDS = Object.freeze([
  'thinkingSignature',
  'textSignature',
  'thoughtSignature',
])

const OMITTED_EVENT_TYPES = new Set(OMITTED_WIRE_EVENT_TYPES)
const KNOWN_EVENT_TYPES = new Set(WIRE_EVENT_TYPES)

const PROTECTED_KEYS = new Set([
  'type',
  'role',
  'id',
  'toolCallId',
  'toolName',
  'parentToolCallId',
  'contentIndex',
  'stopReason',
  'code',
  'source',
  'customType',
  'status',
  'isError',
  'retryable',
  'model',
  'provider',
  'attempt',
  'maxRetries',
  'reason',
])

const TRUNCATION_SUFFIX = '…[truncated]'

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasOwn(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key)
}

/** Remove provider-only signature fields from one content block. */
export function withoutContentSignatures(block) {
  if (!isObject(block)) return block
  let changed = false
  for (const field of SIGNATURE_FIELDS) {
    if (hasOwn(block, field)) {
      changed = true
      break
    }
  }
  if (!changed) return block
  const next = { ...block }
  for (const field of SIGNATURE_FIELDS) delete next[field]
  return next
}

/** Remove provider-only signature fields from a message's content blocks. */
export function withoutMessageSignatures(message) {
  if (!isObject(message)) return message
  let changed = false
  let next = message

  for (const field of SIGNATURE_FIELDS) {
    if (hasOwn(next, field)) {
      if (!changed) {
        next = { ...message }
        changed = true
      }
      delete next[field]
    }
  }

  if (Array.isArray(next.content)) {
    let contentChanged = false
    const content = next.content.map((block) => {
      const projected = withoutContentSignatures(block)
      if (projected !== block) contentChanged = true
      return projected
    })
    if (contentChanged) {
      if (!changed) next = { ...message }
      next.content = content
      changed = true
    }
  }

  return changed ? next : message
}

/**
 * A `message_start` / `message_end` for a transcript system message (the
 * persisted prompt / tool loadout). Never rendered; drop before it costs bytes.
 */
export function isSystemMessageEvent(event) {
  return (
    isObject(event)
    && (event.type === 'message_start' || event.type === 'message_end')
    && isObject(event.message)
    && event.message.role === 'system'
  )
}

/**
 * A `tool_execution_*` event for a call that another tool made while it ran
 * (`ctx.executeTool()`, used by codemode). Those carry a non-empty
 * `parentToolCallId`.
 */
export function isNestedToolExecutionEvent(event) {
  return (
    isObject(event)
    && (
      event.type === 'tool_execution_start'
      || event.type === 'tool_execution_update'
      || event.type === 'tool_execution_end'
    )
    && typeof event.parentToolCallId === 'string'
    && event.parentToolCallId !== ''
  )
}

/**
 * Keep the newest calls of a codemode snapshot (`details.calls`) and count the
 * rest. Small snapshots are returned by identity.
 */
export function truncateCodemodeSnapshot(partialResult) {
  if (!isObject(partialResult) || !isObject(partialResult.details)) return partialResult
  const calls = partialResult.details.calls
  if (!Array.isArray(calls) || calls.length <= CODEMODE_SNAPSHOT_CALL_LIMIT) return partialResult
  return {
    ...partialResult,
    details: {
      ...partialResult.details,
      calls: calls.slice(-CODEMODE_SNAPSHOT_CALL_LIMIT),
      omittedCalls: calls.length - CODEMODE_SNAPSHOT_CALL_LIMIT,
    },
  }
}

function toolCallMetadata(assistantEvent) {
  if (
    (assistantEvent.type !== 'toolcall_start' && assistantEvent.type !== 'toolcall_delta')
    || !isObject(assistantEvent.partial)
  ) {
    return null
  }
  const content = assistantEvent.partial.content
  const contentIndex = assistantEvent.contentIndex
  if (!Array.isArray(content) || typeof contentIndex !== 'number') return null
  const block = content[contentIndex]
  if (!isObject(block) || block.type !== 'toolCall') return null
  const id = typeof block.id === 'string'
    ? block.id
    : (typeof block.toolCallId === 'string' ? block.toolCallId : null)
  const toolName = typeof block.name === 'string'
    ? block.name
    : (typeof block.toolName === 'string' ? block.toolName : null)
  return id !== null && toolName !== null ? { id, toolName } : null
}

function toClientToolExecutionEvent(event) {
  const nested = isNestedToolExecutionEvent(event)
  if (event.type === 'tool_execution_start') {
    if (!nested) return event
    return {
      type: 'tool_execution_start',
      toolCallId: event.toolCallId,
      toolName: event.toolName,
      parentToolCallId: event.parentToolCallId,
    }
  }
  if (event.type === 'tool_execution_update') {
    if (nested) return null
    return {
      type: 'tool_execution_update',
      toolCallId: event.toolCallId,
      toolName: event.toolName,
      partialResult: event.toolName === 'codemode'
        ? truncateCodemodeSnapshot(event.partialResult)
        : event.partialResult,
    }
  }
  // tool_execution_end never carries `result`: the browser renders the
  // following toolResult message and ids are enough for pairing.
  const projected = {
    type: 'tool_execution_end',
    toolCallId: event.toolCallId,
    toolName: event.toolName,
    isError: Boolean(event.isError),
  }
  if (nested) projected.parentToolCallId = event.parentToolCallId
  return projected
}

function projectMessageUpdate(event) {
  const assistantEvent = event.assistantMessageEvent
  if (!isObject(assistantEvent)) return null

  let projected = assistantEvent

  if (assistantEvent.type === 'toolcall_end' && isObject(assistantEvent.toolCall)) {
    const toolCall = withoutContentSignatures(assistantEvent.toolCall)
    if (toolCall !== assistantEvent.toolCall) {
      projected = { ...projected, toolCall }
    }
  }

  if (assistantEvent.type === 'done' && isObject(assistantEvent.message)) {
    const message = withoutMessageSignatures(assistantEvent.message)
    if (message !== assistantEvent.message) {
      projected = { ...projected, message }
    }
  }

  if (assistantEvent.type === 'error' && isObject(assistantEvent.error)) {
    const error = withoutMessageSignatures(assistantEvent.error)
    if (error !== assistantEvent.error) {
      projected = { ...projected, error }
    }
  }

  if (isObject(projected) && hasOwn(projected, 'partial')) {
    const { partial: _partial, ...rest } = projected
    projected = rest
  }

  if (isObject(projected) && (projected.type === 'toolcall_start' || projected.type === 'toolcall_delta')) {
    const metadata = toolCallMetadata(assistantEvent)
    if (metadata) projected = { ...projected, ...metadata }
  }

  return {
    type: 'message_update',
    assistantMessageEvent: projected,
  }
}

function clipString(text, maxChars) {
  if (text.length <= maxChars) return text
  let cut = Math.max(0, maxChars)
  if (cut > 0) {
    const code = text.charCodeAt(cut - 1)
    if (code >= 0xd800 && code <= 0xdbff) cut -= 1
  }
  return `${text.slice(0, cut)}${TRUNCATION_SUFFIX}`
}

/**
 * Recursively clip oversized strings. Objects containing a clipped value gain
 * `truncated: true`; protected identifier fields are never dropped or clipped.
 */
function clipValue(value, maxChars, state, depth = 0) {
  if (typeof value === 'string') {
    if (value.length <= maxChars) return value
    state.changed = true
    return clipString(value, maxChars)
  }
  if (depth > 32) return value
  if (Array.isArray(value)) {
    let changed = false
    const next = value.map((item) => {
      const projected = clipValue(item, maxChars, state, depth + 1)
      if (projected !== item) changed = true
      return projected
    })
    return changed ? next : value
  }
  if (!isObject(value)) return value

  let changed = false
  let next = null
  for (const [key, fieldValue] of Object.entries(value)) {
    if (PROTECTED_KEYS.has(key) && !isObject(fieldValue) && !Array.isArray(fieldValue)) continue
    const projected = clipValue(fieldValue, maxChars, state, depth + 1)
    if (projected !== fieldValue) {
      if (!next) next = { ...value }
      next[key] = projected
      changed = true
    }
  }
  if (!changed) return value
  if (next.truncated !== true) next.truncated = true
  state.changed = true
  return next
}

function utf8ByteLength(text) {
  if (typeof TextEncoder !== 'undefined') {
    return new TextEncoder().encode(text).length
  }
  let bytes = 0
  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index)
    if (code < 0x80) bytes += 1
    else if (code < 0x800) bytes += 2
    else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4
      index += 1
    } else bytes += 3
  }
  return bytes
}

function jsonByteLength(value) {
  const json = JSON.stringify(value)
  return json === undefined ? 0 : utf8ByteLength(json)
}

function shrinkArrays(value, maxItems, state, depth = 0) {
  if (depth > 32) return value
  if (Array.isArray(value)) {
    const mapped = value.map((item) => shrinkArrays(item, maxItems, state, depth + 1))
    let result = mapped
    if (value.length > maxItems) {
      const head = Math.floor(maxItems / 2)
      const tail = maxItems - head
      result = [...mapped.slice(0, head), ...mapped.slice(-tail)]
      state.changed = true
    }
    return result.every((item, index) => item === value[index]) && result.length === value.length
      ? value
      : result
  }
  if (!isObject(value)) return value
  let changed = false
  let next = null
  for (const [key, fieldValue] of Object.entries(value)) {
    const projected = shrinkArrays(fieldValue, maxItems, state, depth + 1)
    if (projected !== fieldValue) {
      if (!next) next = { ...value }
      next[key] = projected
      changed = true
    }
  }
  if (!changed) return value
  if (next.truncated !== true) next.truncated = true
  state.changed = true
  return next
}

/**
 * Clip large strings and enforce an overall serialized budget while keeping
 * event identifiers (`type`, `toolCallId`, `isError`, ...) intact.
 */
export function clipLargePayload(
  event,
  { maxFieldChars = MAX_EVENT_TEXT_CHARS, maxEventBytes = MAX_EVENT_BYTES } = {},
) {
  if (!isObject(event)) return event

  const initial = { changed: false }
  let result = clipValue(event, maxFieldChars, initial)
  if (jsonByteLength(result) <= maxEventBytes) return result

  for (const limit of [32 * 1024, 8 * 1024, 1024, 256, 64]) {
    const state = { changed: false }
    result = clipValue(result, limit, state)
    if (!isObject(result) || result.truncated !== true) {
      result = { ...result, truncated: true }
    }
    if (jsonByteLength(result) <= maxEventBytes) return result
  }

  const state = { changed: false }
  result = shrinkArrays(result, 64, state)
  if (!isObject(result) || result.truncated !== true) {
    result = { ...result, truncated: true }
  }
  return result
}

/**
 * Project one server wire event for the browser. Returns `null` when the event
 * is omitted, a system message, unknown, or a nested progress update.
 */
export function toClientAgentEvent(event) {
  if (!isObject(event) || typeof event.type !== 'string') return null
  if (OMITTED_EVENT_TYPES.has(event.type)) return null
  if (isSystemMessageEvent(event)) return null
  if (!KNOWN_EVENT_TYPES.has(event.type)) return null

  let projected

  if (event.type === 'message_start') {
    if (!isObject(event.message)) return null
    const role = event.message.role
    if (role === 'system') return null
    if (role !== 'assistant') {
      projected = { type: 'message_start', message: { role } }
    } else {
      const message = withoutMessageSignatures(event.message)
      projected = message === event.message ? event : { ...event, message }
    }
  } else if (event.type === 'message_end') {
    if (!isObject(event.message)) return null
    const message = withoutMessageSignatures(event.message)
    projected = message === event.message
      ? event
      : { ...event, message }
  } else if (event.type === 'message_update') {
    projected = projectMessageUpdate(event)
    if (!projected) return null
  } else if (
    event.type === 'tool_execution_start'
    || event.type === 'tool_execution_update'
    || event.type === 'tool_execution_end'
  ) {
    projected = toClientToolExecutionEvent(event)
    if (!projected) return null
  } else if (event.type === 'agent_end') {
    projected = { type: 'agent_end' }
  } else {
    // process_update/process_end/turn_checkpoint/error/compaction_*/retry_*
    // queue_update/agent_start/connected/heartbeat pass through (then clipped).
    projected = event
  }

  return clipLargePayload(projected)
}

/** Project an array of events, dropping omitted/invalid ones. */
export function toClientAgentEvents(events) {
  if (!Array.isArray(events)) return []
  const projected = []
  for (const event of events) {
    const next = toClientAgentEvent(event)
    if (next) projected.push(next)
  }
  return projected
}

/** True when an event is already represented by the in-flight snapshot. */
export function isEventIncludedInSnapshot(event, snapshot) {
  return (
    snapshot !== undefined
    && isObject(event)
    && (event.type === 'message_start' || event.type === 'message_update')
    && event.message === snapshot
  )
}
