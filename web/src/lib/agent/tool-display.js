/**
 * Pure helpers for rendering tool calls: argument normalization (including
 * safely displayed streaming partial JSON), flat field rows, bash execution
 * normalization, and full-output path/URL resolution. Framework-free so it can
 * be unit tested with `node --test`.
 */

import { stripAnsi } from './message-display.js'

const EMPTY_FIELD_VALUE = '(empty)'

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function truncate(text, max = 160) {
  const value = String(text ?? '')
  if (value.length <= max) return value
  return `${value.slice(0, Math.max(0, max - 1))}…`
}

export function isCodemodeToolName(name) {
  return String(name ?? '').toLowerCase() === 'codemode'
}

export function isBashToolName(name) {
  const value = String(name ?? '').toLowerCase()
  return value === 'bash' || value === 'bash (local)' || value === 'bashexecution'
}

/** The arguments as rows, or null for nested/empty/non-object input. */
export function toolFieldsOfInput(input) {
  if (!isObject(input)) return null
  const entries = Object.entries(input)
  if (entries.length === 0) return null
  const fields = []
  for (const [key, value] of entries) {
    if (
      value !== null
      && typeof value !== 'string'
      && typeof value !== 'number'
      && typeof value !== 'boolean'
    ) {
      return null
    }
    const text = value === null ? 'null' : String(value)
    fields.push({
      key,
      value: text === '' ? EMPTY_FIELD_VALUE : text,
      multiline: text.includes('\n'),
    })
  }
  return fields
}

function parseJsonStringAt(text, start) {
  if (text[start] !== '"') return null
  let index = start + 1
  let result = ''
  while (index < text.length) {
    const ch = text[index]
    if (ch === '"') return { value: result, end: index + 1 }
    if (ch === '\\') {
      if (index + 1 >= text.length) return null
      const next = text[index + 1]
      if (next === 'u') {
        if (index + 6 > text.length) return null
        const hex = text.slice(index + 2, index + 6)
        if (!/^[0-9a-fA-F]{4}$/.test(hex)) return null
        result += String.fromCharCode(parseInt(hex, 16))
        index += 6
        continue
      }
      const escapes = {
        '"': '"',
        '\\': '\\',
        '/': '/',
        b: '\b',
        f: '\f',
        n: '\n',
        r: '\r',
        t: '\t',
      }
      if (!(next in escapes)) return null
      result += escapes[next]
      index += 2
      continue
    }
    result += ch
    index += 1
  }
  return null
}

function skipWs(text, index) {
  let i = index
  while (i < text.length && /\s/.test(text[i])) i += 1
  return i
}

/**
 * Best-effort parser for a tool call's arguments while they stream. Returns a
 * plain object containing only completed primitive fields; never throws and
 * never evaluates arbitrary code. Incomplete trailing values are omitted.
 */
export function parseStreamingJson(raw) {
  const text = String(raw ?? '').trim()
  if (!text) return null
  try {
    const parsed = JSON.parse(text)
    return isObject(parsed) ? parsed : null
  } catch {
    // fall through to the conservative field scanner
  }
  let index = text.indexOf('{')
  if (index < 0) return null
  index += 1
  const result = {}
  let found = false
  while (index < text.length) {
    index = skipWs(text, index)
    if (index >= text.length) break
    if (text[index] === ',') {
      index += 1
      continue
    }
    if (text[index] === '}') break
    const key = parseJsonStringAt(text, index)
    if (!key) break
    index = skipWs(text, key.end)
    if (text[index] !== ':') break
    index = skipWs(text, index + 1)
    if (index >= text.length) break
    const ch = text[index]
    if (ch === '"') {
      const value = parseJsonStringAt(text, index)
      if (!value) break
      result[key.value] = value.value
      found = true
      index = value.end
      continue
    }
    const rest = text.slice(index)
    const literal = rest.match(/^(true|false|null)(?=\s*[,}]|\s*$)/)
    if (literal) {
      result[key.value] = literal[1] === 'true'
        ? true
        : (literal[1] === 'false' ? false : null)
      found = true
      index += literal[1].length
      continue
    }
    const number = rest.match(/^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?(?=\s*[,}]|\s*$)/)
    if (number) {
      result[key.value] = Number(number[0])
      found = true
      index += number[0].length
      continue
    }
    // Nested object/array or an incomplete value: stop rather than guess.
    break
  }
  return found ? result : null
}

/**
 * Extract the partially received text of a top-level JSON string field. Used
 * for codemode's `code` while the model is still streaming arguments.
 */
export function extractPartialJsonString(raw, fieldName) {
  const text = String(raw ?? '')
  const needle = `"${fieldName}"`
  const fieldIndex = text.indexOf(needle)
  if (fieldIndex < 0) return null
  let index = skipWs(text, fieldIndex + needle.length)
  if (text[index] !== ':') return null
  index = skipWs(text, index + 1)
  if (text[index] !== '"') return null
  index += 1
  let result = ''
  while (index < text.length) {
    const ch = text[index]
    if (ch === '"') return result
    if (ch === '\\') {
      if (index + 1 >= text.length) return result
      const next = text[index + 1]
      if (next === 'u') {
        if (index + 6 > text.length) return result
        const hex = text.slice(index + 2, index + 6)
        if (/^[0-9a-fA-F]{4}$/.test(hex)) {
          result += String.fromCharCode(parseInt(hex, 16))
          index += 6
          continue
        }
        return result
      }
      const escapes = {
        '"': '"',
        '\\': '\\',
        '/': '/',
        b: '\b',
        f: '\f',
        n: '\n',
        r: '\r',
        t: '\t',
      }
      if (next in escapes) {
        result += escapes[next]
        index += 2
        continue
      }
      return result
    }
    result += ch
    index += 1
  }
  return result
}

export function toolInputIsStreaming(step) {
  return typeof step?.rawInput === 'string' && step.rawInput.length > 0 && step?.result === undefined
}

/** Full, safely formatted arguments for display (pretty JSON or raw partial). */
export function prettyToolInput(input, rawInput = null) {
  if (typeof rawInput === 'string' && rawInput.trim()) {
    const cleaned = stripAnsi(rawInput)
    try {
      const parsed = JSON.parse(cleaned)
      return JSON.stringify(parsed, null, 2)
    } catch {
      return cleaned
    }
  }
  if (isObject(input) && Object.keys(input).length > 0) {
    try {
      return JSON.stringify(input, null, 2)
    } catch {
      return String(input)
    }
  }
  if (typeof rawInput === 'string' && rawInput) return stripAnsi(rawInput)
  return ''
}

const SUMMARY_KEYS = [
  'command',
  'cmd',
  'path',
  'file_path',
  'filePath',
  'pattern',
  'query',
  'url',
  'code',
  'description',
  'task',
  'prompt',
  'name',
]

function summarizeValue(value) {
  if (typeof value === 'string') return value.replace(/\s+/g, ' ').trim()
  try {
    return JSON.stringify(value)
  } catch {
    return String(value)
  }
}

/** Compact one-line input summary for a collapsed tool card. */
export function toolInputSummary(input, rawInput = null, max = 140) {
  let source = isObject(input) ? input : null
  if (!source && typeof rawInput === 'string' && rawInput.trim()) {
    source = parseStreamingJson(rawInput)
  }
  if (source && Object.keys(source).length > 0) {
    const orderedKeys = [
      ...SUMMARY_KEYS.filter((key) => key in source),
      ...Object.keys(source).filter((key) => !SUMMARY_KEYS.includes(key)),
    ].slice(0, 2)
    const parts = orderedKeys
      .map((key) => {
        const value = summarizeValue(source[key])
        if (!value) return ''
        if (key === 'command' || key === 'cmd' || key === 'code') return value
        return `${key}: ${value}`
      })
      .filter(Boolean)
    if (parts.length > 0) return truncate(parts.join(' · '), max)
  }
  if (typeof rawInput === 'string' && rawInput.trim()) {
    return truncate(stripAnsi(rawInput).replace(/\s+/g, ' ').trim(), max)
  }
  if (isObject(input) && Object.keys(input).length > 0) {
    return truncate(JSON.stringify(input), max)
  }
  return ''
}

export function normalizeBashExecution(message) {
  if (!isObject(message)) return null
  const command = typeof message.command === 'string' ? message.command : ''
  const output = typeof message.output === 'string' ? message.output : ''
  const exitCode = Number.isFinite(message.exitCode)
    ? message.exitCode
    : (Number.isFinite(message.exit_code) ? message.exit_code : undefined)
  const cancelled = message.cancelled === true
  const truncated = message.truncated === true
  const fullOutputPath = typeof message.fullOutputPath === 'string' && message.fullOutputPath
    ? message.fullOutputPath
    : (typeof message.full_output_path === 'string' && message.full_output_path
      ? message.full_output_path
      : null)
  const excludeFromContext = message.excludeFromContext === true
    || message.exclude_from_context === true
  const error = cancelled
    ? 'Command aborted'
    : (exitCode !== undefined && exitCode !== 0 ? `Command exited with code ${exitCode}` : null)
  return {
    command,
    output,
    exitCode,
    cancelled,
    truncated,
    fullOutputPath,
    excludeFromContext,
    error,
    pending: !output && exitCode === undefined && !cancelled,
    timestamp: message.timestamp,
  }
}

/** Find a saved full-output path on a tool result, bashExecution message, or step. */
export function getFullOutputPath(source) {
  if (!isObject(source)) return null
  const direct = source.fullOutputPath ?? source.full_output_path
  if (typeof direct === 'string' && direct) return direct
  if (isObject(source.details)) {
    const nested = source.details.fullOutputPath ?? source.details.full_output_path
    if (typeof nested === 'string' && nested) return nested
  }
  if (isObject(source.result)) {
    const nested = getFullOutputPath(source.result)
    if (nested) return nested
  }
  if (isObject(source.bashExecution)) {
    const nested = getFullOutputPath(source.bashExecution)
    if (nested) return nested
  }
  return null
}

export function buildBashOutputUrl(sessionId, path, { download = false } = {}) {
  if (!sessionId || typeof path !== 'string' || !path.trim()) return null
  const base = `/api/agent/${encodeURIComponent(sessionId)}/bash-output?path=${encodeURIComponent(path)}`
  return download ? `${base}&download=1` : base
}

export function toolHasTruncatedOutput(result) {
  if (!isObject(result)) return false
  const details = result.details
  if (!isObject(details)) return false
  if (details.truncation && typeof details.truncation === 'object') {
    return details.truncation.truncated === true
  }
  return details.truncated === true
}
