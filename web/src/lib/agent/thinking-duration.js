/** A duration pi recorded on a message, or undefined when there is none to trust. */
export function recordedDurationMs(value) {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : undefined
}

/**
 * Thinking duration in whole seconds for a completed assistant message:
 * prefer the recorded `durationMs`, otherwise fall back to the time since the
 * previous message in the same list. Zero or invalid durations are hidden.
 */
export function computeThinkingDurationSeconds({ durationMs, timestamp, prevTimestamp } = {}) {
  const recorded = recordedDurationMs(durationMs)
  const derived = typeof timestamp === 'number' && Number.isFinite(timestamp)
    && typeof prevTimestamp === 'number' && Number.isFinite(prevTimestamp)
    ? timestamp - prevTimestamp
    : undefined
  const ms = recorded ?? derived
  if (ms === undefined) return undefined
  const seconds = Math.round(ms / 1000)
  return seconds > 0 ? seconds : undefined
}
