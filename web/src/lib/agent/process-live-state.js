/**
 * Pure helpers for the live process group shown while a turn runs. Kept
 * framework-free so node tests can cover phase fallback, elapsed time, the
 * peek threshold and header parts.
 */

import { phaseLabel } from './chat-phase-label.js'
import { formatTurnDuration } from './turn-duration.js'

/** A turn with this few messages already fits on screen, so peek adds noise. */
export const PROCESS_PEEK_MIN_MESSAGES = 4
/** Do not show a live elapsed timer before the first full second. */
export const LIVE_ELAPSED_MIN_MS = 1000

function finiteNumber(value) {
  return typeof value === 'number' && Number.isFinite(value) ? value : null
}

/** Header summary parts; zero counts are omitted instead of reading "0 messages". */
export function processHeaderParts({
  messageCount = 0,
  toolCallCount = 0,
  durationMs,
  t = (key) => key,
} = {}) {
  const parts = []
  const messages = finiteNumber(messageCount)
  if (messages !== null && messages > 0) {
    parts.push(`${messages} ${t(messages === 1 ? 'chat.message' : 'chat.messages')}`)
  }
  const tools = finiteNumber(toolCallCount)
  if (tools !== null && tools > 0) {
    parts.push(`${tools} ${t(tools === 1 ? 'chat.toolCall' : 'chat.toolCalls')}`)
  }
  if (typeof durationMs === 'number' && Number.isFinite(durationMs) && durationMs >= 0) {
    parts.push(t('chat.turnDuration', { time: formatTurnDuration(durationMs) }))
  }
  return parts
}

/** Text for the live elapsed timer, or null until at least one second passed. */
export function formatLiveElapsed(since, now = Date.now(), minMs = LIVE_ELAPSED_MIN_MS) {
  const start = finiteNumber(since)
  const end = finiteNumber(now)
  if (start === null || end === null) return null
  const elapsed = Math.max(0, end - start)
  if (elapsed < minMs) return null
  return formatTurnDuration(elapsed)
}

/**
 * Resolve the live process group's state from the current turn signals.
 *
 * `liveStep` follows phaseLabel first (including compaction and queued
 * messages), then falls back to Responding / Waiting for model based on
 * whether a streaming reply is already visible. `liveSince` prefers the anchor
 * user message timestamp, then the thread start time, then the current clock.
 */
export function liveProcessState({
  active = false,
  agentRunning = false,
  isCompacting = false,
  isStreaming = false,
  agentPhase = null,
  queuedCount = 0,
  streamingReply = false,
  messageCount = 0,
  itemCount = 0,
  toolCallCount = 0,
  durationMs,
  anchorTimestamp = null,
  startedAt = null,
  now = Date.now(),
  t = (key) => key,
} = {}) {
  const live = Boolean(active || agentRunning || isCompacting || isStreaming)
  const liveStep = live
    ? (
      phaseLabel(agentPhase, t, Boolean(isCompacting), queuedCount)
      ?? t(streamingReply ? 'chat.responding' : 'chat.waitingModel')
    )
    : undefined
  const liveSince = live
    ? (
      finiteNumber(anchorTimestamp)
      ?? finiteNumber(startedAt)
      ?? finiteNumber(now)
      ?? Date.now()
    )
    : undefined
  const resolvedMessageCount = finiteNumber(messageCount) ?? 0
  const resolvedItemCount = finiteNumber(itemCount) ?? 0
  const hasBody = resolvedItemCount > 0 || Boolean(streamingReply)
  const showPeek = resolvedMessageCount >= PROCESS_PEEK_MIN_MESSAGES
  const parts = processHeaderParts({
    messageCount: resolvedMessageCount,
    toolCallCount,
    durationMs,
    t,
  })
  return {
    live,
    liveStep,
    liveSince,
    hasBody,
    showPeek,
    parts,
  }
}
