/**
 * Final-answer view splitting ported from Pi Star's `turn-views.ts`.
 * Splits a turn's final assistant message into the answer shown below the
 * process group and the prefix that belongs inside the process group.
 */

import {
  getAssistantErrorMessage,
  isAssistantTruncated,
  splitFinalAssistantBlocks,
} from './message-display.js'

function withAssistantBlocks(message, content, options = {}) {
  const next = { ...message, content }
  if (options.omitUsage) next.usage = undefined
  return next
}

/**
 * Splits a turn's final assistant message into its answer and its process part.
 * Copies are cached per stored message object, which is never mutated, so
 * memoized views keep their identity across renders.
 */
export function getFinalAnswerViews(cache, message, options = {}) {
  if (!message || typeof message !== 'object' || message.role !== 'assistant') {
    return { answer: null, process: message }
  }
  const store = cache && typeof cache.get === 'function' && typeof cache.set === 'function'
    ? cache
    : null
  const cached = store?.get(message)
  if (cached) return cached

  const { answerBlocks } = splitFinalAssistantBlocks(message, options)
  const answer = answerBlocks.length > 0
    || getAssistantErrorMessage(message, options)
    || isAssistantTruncated(message, options)
    ? withAssistantBlocks(message, answerBlocks)
    : null
  const content = Array.isArray(message.content) ? message.content : []
  const processEnd = answerBlocks.length > 0 ? content.indexOf(answerBlocks[0]) : -1
  const views = {
    answer,
    // Keep the original prefix so deferred thinking retains its stored block indices.
    process: withAssistantBlocks(
      message,
      content.slice(0, processEnd < 0 ? undefined : processEnd),
      { omitUsage: Boolean(answer) },
    ),
  }
  if (store) store.set(message, views)
  return views
}

/** Keep the same written-files array while the turn still wrote the same files. */
export function keepWrittenFiles(views, next) {
  const previous = views?.writtenFiles
  if (
    previous
    && Array.isArray(next)
    && previous.length === next.length
    && previous.every((file, index) => file.filePath === next[index].filePath)
  ) return previous
  if (views) views.writtenFiles = next
  return next
}
