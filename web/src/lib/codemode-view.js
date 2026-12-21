/**
 * Display helpers for the `codemode` tool, whose calls carry a JavaScript
 * script and whose results list the nested tool calls the script made.
 * Ported from Pi Star's `lib/codemode-view.ts` and kept framework-free.
 */

import { extractPartialJsonString, parseStreamingJson } from './agent/tool-display.js'

export const CODEMODE_TOOL_NAME = 'codemode'
export const CODEMODE_VISIBLE_CALLS = 20

const STATUSES = new Set(['running', 'ok', 'error', 'cancelled'])

function isRecord(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function finiteNumber(value) {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined
}

/** The script of a codemode call, or null when the input has none. */
export function codemodeScript(input, rawInput = null) {
  if (isRecord(input) && typeof input.code === 'string') return input.code
  if (typeof rawInput === 'string' && rawInput.trim()) {
    const parsed = parseStreamingJson(rawInput)
    if (isRecord(parsed) && typeof parsed.code === 'string') return parsed.code
    const partial = extractPartialJsonString(rawInput, 'code')
    if (typeof partial === 'string') return partial
  }
  return null
}

function toCall(value) {
  if (!isRecord(value)) return null
  const name = typeof value.name === 'string' && value.name
    ? value.name
    : (typeof value.toolName === 'string' && value.toolName ? value.toolName : null)
  if (!name) return null
  const rawStatus = typeof value.status === 'string' ? value.status : 'ok'
  const status = STATUSES.has(rawStatus)
    ? rawStatus
    : (rawStatus === 'completed' || rawStatus === 'success' ? 'ok' : 'ok')
  const durationMs = finiteNumber(value.durationMs) ?? finiteNumber(value.duration_ms)
  const cost = finiteNumber(value.cost)
  const args = typeof value.args === 'string'
    ? value.args
    : (value.args !== undefined
      ? (() => {
        try {
          return JSON.stringify(value.args)
        } catch {
          return String(value.args)
        }
      })()
      : '')
  const preview = typeof value.preview === 'string' ? value.preview : ''
  const result = typeof value.result === 'string'
    ? value.result
    : (value.result !== undefined && value.result !== null
      ? (() => {
        try {
          return typeof value.result === 'string' ? value.result : JSON.stringify(value.result)
        } catch {
          return String(value.result)
        }
      })()
      : undefined)
  return {
    id: typeof value.id === 'string'
      ? value.id
      : (typeof value.toolCallId === 'string' ? value.toolCallId : ''),
    name,
    args,
    preview,
    status,
    ...(durationMs !== undefined ? { durationMs } : {}),
    ...(typeof value.error === 'string' && value.error ? { error: value.error } : {}),
    ...(typeof result === 'string' ? { result } : {}),
    ...(cost !== undefined && cost > 0 ? { cost } : {}),
  }
}

/** Normalize `details.calls` / `omittedCalls` from a codemode result or snapshot. */
export function codemodeCalls(details) {
  if (!isRecord(details) || !Array.isArray(details.calls)) return { calls: [], omitted: 0 }
  const calls = details.calls.flatMap((call) => {
    const view = toCall(call)
    return view ? [view] : []
  })
  const omitted = finiteNumber(details.omittedCalls)
  return { calls, omitted: omitted !== undefined && omitted > 0 ? Math.floor(omitted) : 0 }
}

const SCRIPT_HEADER = /^Script (completed|failed)\nWall time ([\d.]+) seconds\nOutput:\n?$/

/**
 * A codemode result's content without its "Script completed / Wall time /
 * Output:" header, which the card already shows as status and duration.
 */
export function stripCodemodeHeader(content) {
  if (typeof content === 'string') {
    const [first, ...rest] = content.split('\n')
    const header = content.match(/^Script (?:completed|failed)\nWall time ([\d.]+) seconds\nOutput:\n?/)
    return header ? content.slice(header[0].length) : content
  }
  if (!Array.isArray(content)) return []
  const [first, ...rest] = content
  return first?.type === 'text'
    && typeof first.text === 'string'
    && SCRIPT_HEADER.test(first.text)
    ? rest
    : [...content]
}

/** Pull the wall-time seconds and ok flag out of a codemode result header. */
export function parseCodemodeHeader(result) {
  const content = typeof result === 'string'
    ? result
    : (Array.isArray(result?.content) ? result.content : [])
  const text = typeof content === 'string'
    ? content
    : content
      .filter((block) => block?.type === 'text' && typeof block.text === 'string')
      .map((block) => block.text)
      .join('\n')
  const match = text.match(/^Script (completed|failed)\nWall time ([\d.]+) seconds\nOutput:/)
  if (!match) return null
  const seconds = Number(match[2])
  return {
    ok: match[1] === 'completed',
    wallTimeMs: Number.isFinite(seconds) ? seconds * 1000 : undefined,
  }
}

export function formatCodemodeDuration(ms) {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms < 0) return ''
  return ms < 1000 ? `${Math.round(ms)}ms` : `${(ms / 1000).toFixed(1)}s`
}

export function formatCodemodeCost(cost) {
  if (typeof cost !== 'number' || !Number.isFinite(cost)) return ''
  return `$${cost >= 0.01 ? cost.toFixed(2) : cost.toPrecision(2)}`
}

/** Total cost of the script's model calls when more than one reported one. */
export function codemodeTotalCost(calls) {
  if (!Array.isArray(calls)) return null
  const priced = calls.filter((call) => call?.cost !== undefined)
  return priced.length > 1 ? priced.reduce((sum, call) => sum + (call.cost ?? 0), 0) : null
}

/** First meaningful line of the script, for the collapsed card. */
export function codemodeScriptPreview(code) {
  for (const line of String(code ?? '').split(/\r?\n/)) {
    const trimmed = line.trim()
    if (trimmed && !trimmed.startsWith('// @options:')) return trimmed
  }
  return ''
}

const PROGRESS_ARGS_LENGTH = 120

export function truncateCodemodeArgs(args, max = PROGRESS_ARGS_LENGTH) {
  const value = String(args ?? '')
  if (value.length <= max) return value
  return `${value.slice(0, Math.max(0, max - 3))}...`
}

/** Status line while a codemode script runs, from a partial result snapshot. */
export function getCodemodeProgress(partialResult) {
  if (!isRecord(partialResult)) return null
  const { calls } = codemodeCalls(partialResult.details)
  if (calls.length === 0) return null
  const call = [...calls].reverse().find((candidate) => candidate.status === 'running')
    ?? calls[calls.length - 1]
  if (!call) return null
  const args = truncateCodemodeArgs(call.args)
  return args ? `${call.name} ${args}` : call.name
}

/**
 * Which calls stay visible before the "show earlier calls" fold. Keeps the
 * newest calls visible and reports how many were folded.
 */
export function visibleCodemodeCalls(calls, showAll = false, limit = CODEMODE_VISIBLE_CALLS) {
  const list = Array.isArray(calls) ? calls : []
  if (showAll || list.length <= limit) {
    return { calls: list, hidden: 0 }
  }
  const hidden = list.length - limit
  return { calls: list.slice(hidden), hidden }
}

/** One normalized view model for a codemode tool card/step. */
export function codemodeView({ input, rawInput, result, status } = {}) {
  const code = codemodeScript(input, rawInput)
  const { calls, omitted } = codemodeCalls(result?.details)
  const header = parseCodemodeHeader(result)
  const running = status === 'running'
  const progress = running
    ? (getCodemodeProgress(result) ?? (calls.length > 0 ? `${calls.length} calls` : null))
    : null
  return {
    code,
    calls,
    omitted,
    header,
    running,
    progress,
    preview: code ? codemodeScriptPreview(code) : '',
    callCount: calls.length + omitted,
    totalCost: codemodeTotalCost(calls),
  }
}
