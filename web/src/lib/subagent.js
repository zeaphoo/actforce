/**
 * Pure helpers for subagent UI: notification parsing, tool-step subagent
 * recognition and profile form normalization. Framework-free for node --test.
 */

import { getToolResultText, toolResultStatus } from './agent/message-display.js'

export const SUBAGENT_NOTIFICATION_TYPES = Object.freeze([
  'actforce:subagent-notification',
  'pi-star:subagent-notification',
  'pi-web:subagent-notification',
  'subagent-notification',
])

export const SUBAGENT_TOOL_NAMES = Object.freeze([
  'agent',
  'get_subagent_result',
  'stop_subagent',
  'resume',
])

export const SUBAGENT_STATUSES = Object.freeze([
  'queued',
  'starting',
  'running',
  'completed',
  'failed',
  'aborted',
  'interrupted',
])

export const SUBAGENT_THINKING_LEVELS = Object.freeze([
  'off',
  'minimal',
  'low',
  'medium',
  'high',
  'xhigh',
  'max',
])

export const WRITE_CAPABLE_TOOLS = Object.freeze([
  'bash',
  'powershell',
  'edit',
  'write',
])

export function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function firstString(...values) {
  for (const value of values) {
    if (typeof value === 'string' && value.trim()) return value.trim()
  }
  return null
}

function firstValue(...values) {
  for (const value of values) {
    if (value !== undefined && value !== null && value !== '') return value
  }
  return null
}

function toFiniteNumber(value) {
  if (typeof value === 'number' && Number.isFinite(value)) return value
  if (typeof value === 'string' && value.trim()) {
    const parsed = Number(value)
    if (Number.isFinite(parsed)) return parsed
  }
  return null
}

function normalizeEpochNumber(value) {
  if (!Number.isFinite(value)) return null
  // Epoch seconds are ~1e9; millisecond values are ~1e12. Small relative
  // values (e.g. test fixtures) stay as milliseconds.
  if (value >= 1e9 && value < 1e11) return Math.round(value * 1000)
  return Math.round(value)
}

export function parseTimestampMs(value) {
  if (typeof value === 'number' && Number.isFinite(value)) {
    return normalizeEpochNumber(value)
  }
  if (typeof value === 'string' && value.trim()) {
    const numeric = Number(value)
    if (Number.isFinite(numeric) && /^\d+(\.\d+)?$/.test(value.trim())) {
      return normalizeEpochNumber(numeric)
    }
    const parsed = Date.parse(value)
    if (Number.isFinite(parsed)) return parsed
  }
  return null
}

function messageContentText(content) {
  if (typeof content === 'string') return content.trim()
  if (!Array.isArray(content)) return ''
  return content
    .map((block) => {
      if (typeof block === 'string') return block
      if (isObject(block) && block.type === 'text' && typeof block.text === 'string') {
        return block.text
      }
      return ''
    })
    .filter(Boolean)
    .join('\n')
    .trim()
}

export function isSubagentNotificationMessage(message) {
  if (!isObject(message)) return false
  const customType = message.customType || message.custom_type
  return typeof customType === 'string'
    && SUBAGENT_NOTIFICATION_TYPES.includes(customType)
}

export function normalizeSubagentStatus(value) {
  if (typeof value !== 'string') return ''
  const status = value.trim().toLowerCase()
  if (!status) return ''
  if (status === 'done' || status === 'success' || status === 'complete') return 'completed'
  if (status === 'canceled' || status === 'cancelled' || status === 'stopped') return 'aborted'
  if (status === 'error') return 'failed'
  return status
}

/** Coarse status bucket used for color/tone decisions. */
export function subagentStatusTone(status) {
  const normalized = normalizeSubagentStatus(status)
  if (normalized === 'queued' || normalized === 'starting' || normalized === 'running') {
    return 'running'
  }
  if (normalized === 'completed') return 'success'
  if (normalized === 'failed') return 'error'
  if (normalized === 'aborted' || normalized === 'interrupted') return 'warning'
  return 'neutral'
}

/** Normalize a notification message/entry/details object for the report card. */
export function parseSubagentNotification(input) {
  if (!isObject(input)) return null
  const customType = input.customType || input.custom_type || null
  const details = isObject(input.details)
    ? input.details
    : (isObject(input.data)
      ? input.data
      : (input.role ? {} : input))
  if (customType && !SUBAGENT_NOTIFICATION_TYPES.includes(customType)) {
    // Only recognized notification custom messages should be parsed.
    if (!details.childSessionId && !details.sessionId) return null
  }
  const contentText = messageContentText(input.content)
  const childSessionId = firstString(
    details.childSessionId,
    details.child_session_id,
    details.sessionId,
    details.session_id,
    details.agentId,
    details.agent_id,
    details.childId,
    input.childSessionId,
  )
  let status = normalizeSubagentStatus(
    firstString(details.status, input.status) || '',
  )
  let result = firstString(
    details.result,
    details.resultSummary,
    details.result_summary,
    details.summary,
    details.output,
    input.result,
  )
  let error = firstString(
    details.error,
    details.errorMessage,
    details.error_message,
    input.error,
  )
  if (!result && !error && contentText) {
    if (['failed', 'aborted', 'interrupted'].includes(status)) error = contentText
    else result = contentText
  }
  if (!status) status = error ? 'failed' : (result ? 'completed' : '')
  if (!status && !childSessionId) return null

  let durationMs = toFiniteNumber(firstValue(
    details.durationMs,
    details.elapsedMs,
    details.duration_ms,
    details.elapsed_ms,
    input.durationMs,
  ))
  if (durationMs === null) {
    const createdAt = details.createdAt || details.created_at || input.createdAt
    const completedAt = details.completedAt || details.completed_at || input.completedAt
    const startMs = parseTimestampMs(createdAt)
    const endMs = parseTimestampMs(completedAt)
    if (startMs !== null && endMs !== null && endMs >= startMs) {
      durationMs = endMs - startMs
    }
  }
  return {
    childSessionId,
    parentSessionId: firstString(details.parentSessionId, details.parent_session_id),
    profile: firstString(details.profile, details.subagentType, details.agentType),
    description: firstString(details.description, details.title),
    status,
    result,
    error,
    durationMs: durationMs === null ? null : Math.max(0, Math.round(durationMs)),
    createdAt: firstString(details.createdAt, details.created_at) || null,
    completedAt: firstString(details.completedAt, details.completed_at) || null,
    content: contentText || null,
  }
}

export function isSubagentToolName(name) {
  if (typeof name !== 'string' || !name.trim()) return false
  const lower = name.trim().toLowerCase()
  return SUBAGENT_TOOL_NAMES.includes(lower) || lower.includes('subagent')
}

function mapToolStatus(status) {
  if (typeof status !== 'string') return ''
  const normalized = normalizeSubagentStatus(status)
  if (['completed', 'failed', 'running', 'queued', 'starting', 'aborted', 'interrupted'].includes(normalized)) {
    return normalized
  }
  if (status.trim().toLowerCase() === 'success') return 'completed'
  if (status.trim().toLowerCase() === 'error') return 'failed'
  return ''
}

function durationFromTimestamps(step) {
  const startMs = parseTimestampMs(step.assistantTimestamp)
  const endMs = parseTimestampMs(step.result?.timestamp ?? step.timestamp)
  if (startMs !== null && endMs !== null && endMs >= startMs) return endMs - startMs
  return null
}

/** Identify and normalize subagent metadata attached to a paired tool step. */
export function extractSubagentFromToolStep(step) {
  if (!isObject(step)) return null
  const toolName = firstString(step.toolName, step.result?.toolName) || ''
  const input = isObject(step.input) ? step.input : {}
  const details = isObject(step.result?.details) ? step.result.details : null
  const hasRelationDetails = Boolean(
    details && (details.childSessionId || details.sessionId || details.agentId)
      && (details.parentSessionId || details.profile || details.status || details.description),
  )
  if (!isSubagentToolName(toolName) && !hasRelationDetails) return null

  const childSessionId = firstString(
    details?.childSessionId,
    details?.sessionId,
    details?.agentId,
    input.agent_id,
    input.session_id,
    input.sessionId,
    input.resume,
    input.resume_session_id,
    input.subagent_id,
  )
  const detailsStatus = normalizeSubagentStatus(details?.status)
  const toolStatus = mapToolStatus(step.status) || mapToolStatus(toolResultStatus(step.result))
  const status = detailsStatus || toolStatus || (childSessionId ? 'running' : '')

  let durationMs = toFiniteNumber(
    details?.durationMs ?? details?.elapsedMs ?? details?.duration_ms
    ?? step.durationMs,
  )
  if (durationMs === null && details?.createdAt && details?.completedAt) {
    const startMs = parseTimestampMs(details.createdAt)
    const endMs = parseTimestampMs(details.completedAt)
    if (startMs !== null && endMs !== null && endMs >= startMs) durationMs = endMs - startMs
  }
  if (durationMs === null) durationMs = durationFromTimestamps(step)

  return {
    childSessionId,
    parentSessionId: firstString(details?.parentSessionId),
    profile: firstString(details?.profile, input.subagent_type, input.profile, input.agent_type, input.type),
    description: firstString(details?.description, input.description, input.title),
    task: firstString(input.prompt, input.task, input.message),
    status,
    runInBackground: typeof details?.runInBackground === 'boolean'
      ? details.runInBackground
      : (typeof input.run_in_background === 'boolean'
        ? input.run_in_background
        : (typeof input.runInBackground === 'boolean' ? input.runInBackground : null)),
    error: firstString(details?.error),
    createdAt: firstString(details?.createdAt) || null,
    completedAt: firstString(details?.completedAt) || null,
    durationMs: durationMs === null ? null : Math.max(0, Math.round(durationMs)),
    toolName,
    resultText: getToolResultText(step.result),
  }
}

export function formatDurationMs(ms) {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms < 0) return ''
  if (ms < 1000) return `${Math.round(ms)}ms`
  const seconds = ms / 1000
  if (seconds < 60) return `${seconds.toFixed(seconds < 10 ? 1 : 0)}s`.replace(/\.0s$/, 's')
  const whole = Math.floor(seconds)
  const minutes = Math.floor(whole / 60)
  const rest = whole % 60
  if (minutes < 60) return rest ? `${minutes}m ${rest}s` : `${minutes}m`
  const hours = Math.floor(minutes / 60)
  const mins = minutes % 60
  return mins ? `${hours}h ${mins}m` : `${hours}h`
}

export function splitToolNames(value) {
  if (Array.isArray(value)) {
    return value
      .map((item) => String(item ?? '').trim())
      .filter(Boolean)
  }
  return String(value ?? '')
    .split(/[,\s]+/)
    .map((item) => item.trim())
    .filter(Boolean)
}

export function profileToForm(profile = {}) {
  const source = isObject(profile) ? profile : {}
  const tools = Array.isArray(source.tools)
    ? source.tools.join(', ')
    : String(source.tools ?? '')
  const disallowed = Array.isArray(source.disallowedTools)
    ? source.disallowedTools.join(', ')
    : (Array.isArray(source.disallowed_tools)
      ? source.disallowed_tools.join(', ')
      : String(source.disallowedTools ?? source.disallowed_tools ?? ''))
  const maxTurns = source.maxTurns ?? source.max_turns
  return {
    name: source.name || '',
    displayName: source.displayName || source.display_name || '',
    description: source.description || '',
    systemPrompt: source.systemPrompt ?? source.system_prompt ?? '',
    tools,
    disallowedTools: disallowed,
    readOnly: Boolean(source.readOnly ?? source.read_only),
    model: source.model || '',
    thinking: source.thinking || '',
    maxTurns: maxTurns === undefined || maxTurns === null ? '' : String(maxTurns),
    enabled: source.enabled !== false,
    scope: source.scope || 'custom',
  }
}

export function initialProfileForm(overrides = {}) {
  return {
    ...profileToForm({ enabled: true }),
    ...overrides,
  }
}

/** Normalize the editable form into the camelCase `SubagentProfile` API shape. */
export function normalizeProfileForm(form = {}) {
  const source = isObject(form) ? form : {}
  const maxTurnsRaw = source.maxTurns
  let maxTurns = null
  if (maxTurnsRaw !== undefined && maxTurnsRaw !== null && String(maxTurnsRaw).trim() !== '') {
    const parsed = Number(String(maxTurnsRaw).trim())
    if (Number.isFinite(parsed)) maxTurns = Math.trunc(parsed)
  }
  return {
    name: String(source.name ?? '').trim(),
    displayName: String(source.displayName ?? '').trim() || null,
    description: String(source.description ?? '').trim(),
    systemPrompt: String(source.systemPrompt ?? ''),
    tools: splitToolNames(source.tools),
    disallowedTools: splitToolNames(source.disallowedTools),
    readOnly: Boolean(source.readOnly),
    model: String(source.model ?? '').trim() || null,
    thinking: String(source.thinking ?? '').trim() || null,
    maxTurns,
    enabled: source.enabled !== false,
  }
}

/** Client-side validation codes; the server still validates authoritatively. */
export function profileFormErrors(form = {}) {
  const source = isObject(form) ? form : {}
  const errors = []
  const name = String(source.name ?? '').trim()
  if (!name) {
    errors.push('nameRequired')
  } else if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(name)) {
    errors.push('nameInvalid')
  }
  const rawTurns = source.maxTurns
  if (rawTurns !== undefined && rawTurns !== null && String(rawTurns).trim() !== '') {
    const turns = Number(String(rawTurns).trim())
    if (!Number.isFinite(turns) || !Number.isInteger(turns) || turns <= 0) {
      errors.push('maxTurnsInvalid')
    }
  }
  const thinking = String(source.thinking ?? '').trim()
  if (thinking && !SUBAGENT_THINKING_LEVELS.includes(thinking)) {
    errors.push('thinkingInvalid')
  }
  if (source.readOnly) {
    const tools = splitToolNames(source.tools).map((tool) => tool.toLowerCase())
    const grantsWrite = tools.some((tool) => (
      WRITE_CAPABLE_TOOLS.includes(tool) || tool === 'all' || tool === '*'
    ))
    if (grantsWrite) errors.push('readOnlyWriteTool')
  }
  return errors
}
