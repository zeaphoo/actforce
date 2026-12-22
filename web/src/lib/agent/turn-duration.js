/**
 * Turn duration helpers ported from Pi Star's `turn-duration.ts`, with a
 * timestamp-only fallback for transcripts that predate recorded `durationMs`.
 */

import { recordedDurationMs } from './thinking-duration.js'

function recordedMs(value) {
  return recordedDurationMs(value)
}

/** When a response ended: its request start plus the time recorded for it. */
function responseEnd(message) {
  if (!message || message.role !== 'assistant') return undefined
  const start = recordedMs(message.timestamp)
  const duration = recordedMs(message.durationMs)
  return start !== undefined && duration !== undefined ? start + duration : undefined
}

function answersTurn(message) {
  return Boolean(message)
    && message.role === 'assistant'
    && (message.stopReason === 'stop' || message.stopReason === 'length')
}

function timedTurnDurationMs(messages, anchorIdx, endIdx) {
  const start = recordedMs(messages[anchorIdx]?.timestamp)
  if (start === undefined) return undefined
  let end
  let lastResponseTimed = false
  let idle = 0
  let answeredAt
  let nextRunAt
  for (let idx = anchorIdx + 1; idx < endIdx; idx += 1) {
    const message = messages[idx]
    if (!message) continue
    if (message.role === 'assistant') {
      if (answeredAt !== undefined && nextRunAt !== undefined) {
        idle += Math.max(0, nextRunAt - answeredAt)
      }
      answeredAt = nextRunAt = undefined
      const ended = responseEnd(message)
      lastResponseTimed = ended !== undefined
      if (ended !== undefined) end = Math.max(end ?? ended, ended)
      if (ended !== undefined && answersTurn(message)) answeredAt = end
    } else if (message.role === 'toolResult') {
      const ended = recordedMs(message.timestamp)
      if (ended !== undefined) end = Math.max(end ?? ended, ended)
    } else if (answeredAt !== undefined) {
      const at = recordedMs(message.timestamp)
      if (at !== undefined) nextRunAt = Math.max(nextRunAt ?? at, at)
    }
  }
  if (!lastResponseTimed || end === undefined) return undefined
  return Math.max(0, end - start - idle)
}

/**
 * How long a turn took: from its anchor (user message, compaction summary,
 * subagent completion) until the last response or tool result in
 * `messages[anchorIdx + 1, endIdx)` ended. Falls back to the timestamp
 * difference when recorded `durationMs` is unavailable.
 */
export function getTurnDurationMs(messages, anchorIdx, endIdx = messages.length) {
  if (!Array.isArray(messages) || anchorIdx < 0 || anchorIdx >= messages.length) return undefined
  const end = Math.min(Number.isInteger(endIdx) ? endIdx : messages.length, messages.length)
  const start = recordedMs(messages[anchorIdx]?.timestamp)
  if (start === undefined) return undefined

  const timed = timedTurnDurationMs(messages, anchorIdx, end)
  if (timed !== undefined) return timed

  // Older transcripts only carry timestamps: take the latest assistant or
  // tool-result timestamp in the turn.
  let fallbackEnd
  for (let idx = anchorIdx + 1; idx < end; idx += 1) {
    const message = messages[idx]
    if (!message) continue
    if (message.role !== 'assistant' && message.role !== 'toolResult' && message.role !== 'bashExecution') continue
    const timestamp = recordedMs(message.timestamp)
    if (timestamp === undefined) continue
    const derived = message.role === 'assistant'
      ? timestamp + (recordedMs(message.durationMs) ?? 0)
      : timestamp
    fallbackEnd = Math.max(fallbackEnd ?? derived, derived)
  }
  if (fallbackEnd === undefined) return undefined
  return Math.max(0, fallbackEnd - start)
}

/** A turn's length as the chat shows it: 14s, then 3m 5s, then 1h 2m 5s. */
export function formatTurnDuration(ms) {
  const numeric = Number(ms)
  const totalSeconds = Number.isFinite(numeric)
    ? Math.max(0, Math.floor(numeric / 1000))
    : 0
  if (totalSeconds < 60) return `${totalSeconds}s`
  const minutes = Math.floor(totalSeconds / 60)
  const seconds = totalSeconds % 60
  if (minutes < 60) return `${minutes}m ${seconds}s`
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m ${seconds}s`
}
