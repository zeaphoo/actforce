/**
 * Pure helpers for splitting a turn's messages into process items and the
 * final assistant answer. Kept framework-free so they can be unit tested with
 * `node --test`.
 */

import {
  countToolCallBlocks,
  getDisplayableAssistantBlocks,
  getThinkingPreview,
  isHiddenCustomMessage,
  pairToolCalls,
  splitFinalAssistantBlocks,
} from './message-display.js'
import { computeThinkingDurationSeconds } from './thinking-duration.js'
import { extractSubagentFromToolStep, isSubagentNotificationMessage } from '../subagent.js'

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** Index of the last assistant message in `messages[> userIdx, < endIdx)`. */
export function findFinalAssistantIndex(messages, userIdx = -1, endIdx = messages.length) {
  if (!Array.isArray(messages)) return -1
  const end = Math.min(Number.isInteger(endIdx) ? endIdx : messages.length, messages.length)
  for (let index = end - 1; index > userIdx; index -= 1) {
    if (messages[index]?.role === 'assistant') return index
  }
  return -1
}

function runningToolIdsSet(runningIds) {
  if (runningIds instanceof Set) return runningIds
  if (Array.isArray(runningIds)) return new Set(runningIds)
  return new Set()
}

function toolResultExists(toolResultsMap, toolCallId) {
  if (!toolCallId) return false
  if (toolResultsMap && typeof toolResultsMap.has === 'function') {
    return toolResultsMap.has(toolCallId)
  }
  if (toolResultsMap && typeof toolResultsMap === 'object') {
    return Boolean(toolResultsMap[toolCallId])
  }
  return false
}

function activePhaseHasTool(activePhase, toolCallId) {
  if (!toolCallId || activePhase?.kind !== 'running_tools') return false
  return Array.isArray(activePhase.tools)
    && activePhase.tools.some((tool) => tool?.id === toolCallId)
}

function enrichToolStep(step, {
  toolResultsMap,
  runningIds,
  activePhase,
  isStreaming,
  isThreadRunning,
}) {
  let status = step.status
  const explicitlyRunning = Boolean(step.toolCallId && runningIds.has(step.toolCallId))
    || activePhaseHasTool(activePhase, step.toolCallId)
  if (step.toolCallId && runningIds.has(step.toolCallId) && !toolResultExists(toolResultsMap, step.toolCallId)) {
    status = 'running'
  }
  if (activePhaseHasTool(activePhase, step.toolCallId) && status !== 'success' && status !== 'error' && status !== 'interrupted') {
    status = 'running'
  }
  if (status === 'running' && !isStreaming && !explicitlyRunning && !isThreadRunning) {
    status = 'interrupted'
  }
  const enrichedStep = {
    ...step,
    status,
    interrupted: Boolean(step.interrupted) || status === 'interrupted',
  }
  const subagent = extractSubagentFromToolStep(enrichedStep)
  return subagent ? { ...enrichedStep, subagent } : enrichedStep
}

/**
 * Build process rows in original message/block order.
 *
 * `finalAssistantIndex` identifies the turn's final assistant message: only its
 * process prefix (`processBlocks`) belongs here. Every earlier assistant
 * message contributes all of its displayable blocks to the process, not only
 * its own trailing answer split.
 */
export function buildProcessItems(groupMessages, options = {}) {
  const messages = Array.isArray(groupMessages) ? groupMessages : []
  const toolResultsMap = options.toolResultsMap || new Map()
  const runningIds = runningToolIdsSet(options.runningIds)
  const activePhase = options.activePhase || null
  const isThreadRunning = options.isThreadRunning === true
  const finalAssistantIndex = Number.isInteger(options.finalAssistantIndex)
    ? options.finalAssistantIndex
    : findFinalAssistantIndex(messages, -1, messages.length)

  const items = []
  const processEntryIds = []
  let messageCount = 0
  let toolCallCount = 0
  let stepCount = 0
  let assistantIndex = 0
  let prevTimestamp

  const rememberEntryId = (entryId) => {
    if (entryId == null || entryId === '') return
    const value = String(entryId)
    if (!processEntryIds.includes(value)) processEntryIds.push(value)
  }

  for (let messageIndex = 0; messageIndex < messages.length; messageIndex += 1) {
    const message = messages[messageIndex]
    if (!isObject(message)) continue
    const previousTimestamp = prevTimestamp
    prevTimestamp = typeof message.timestamp === 'number' && Number.isFinite(message.timestamp)
      ? message.timestamp
      : undefined

    if (message.role === 'assistant') {
      assistantIndex += 1
      const isStreaming = message._streaming === true
      const isFinalAssistant = messageIndex === finalAssistantIndex
      const blocks = isFinalAssistant
        ? splitFinalAssistantBlocks(message, { isStreaming }).processBlocks
        : getDisplayableAssistantBlocks(message, { isStreaming })
      if (blocks.length === 0) continue

      const entryId = message.entryId || message.id || null
      rememberEntryId(entryId)
      messageCount += 1
      stepCount += blocks.length
      toolCallCount += countToolCallBlocks(blocks)

      const durationSeconds = isStreaming
        ? undefined
        : computeThinkingDurationSeconds({
          durationMs: message.durationMs,
          timestamp: message.timestamp,
          prevTimestamp: previousTimestamp,
        })
      const steps = pairToolCalls([message], toolResultsMap)
      let stepCursor = 0
      const stepsById = new Map()
      for (const step of steps) {
        if (step.toolCallId) stepsById.set(step.toolCallId, step)
      }

      blocks.forEach((block, blockIndex) => {
        if (!isObject(block)) return
        const sourceIndex = Array.isArray(message.content)
          ? message.content.indexOf(block)
          : -1
        const resolvedBlockIndex = sourceIndex >= 0 ? sourceIndex : blockIndex

        if (block.type === 'thinking') {
          const text = block.thinking || ''
          if (!text.trim() && !block.deferred && !isStreaming) return
          items.push({
            kind: 'thinking',
            id: `think-${assistantIndex}-${resolvedBlockIndex}`,
            text,
            preview: getThinkingPreview(text),
            deferred: block.deferred === true,
            entryId,
            blockIndex: resolvedBlockIndex,
            url: typeof block.url === 'string' ? block.url : null,
            block,
            durationSeconds,
            isStreaming,
          })
        } else if (block.type === 'toolCall') {
          const id = block.toolCallId || block.id || ''
          let step = id ? stepsById.get(id) : null
          if (!step) {
            step = steps[stepCursor]
            stepCursor += 1
          }
          if (!step) return
          const enrichedStep = enrichToolStep(step, {
            toolResultsMap,
            runningIds,
            activePhase,
            isStreaming,
            isThreadRunning,
          })
          items.push({
            kind: 'tool',
            id: `tool-${step.toolCallId || step.anonymousKey || step.index}`,
            step: enrichedStep,
            entryId,
            blockIndex: resolvedBlockIndex,
          })
        } else if (block.type === 'text') {
          const text = typeof block.text === 'string' ? block.text : ''
          if (text.trim()) {
            items.push({
              kind: 'text',
              id: `text-${assistantIndex}-${resolvedBlockIndex}`,
              text,
              entryId,
              blockIndex: resolvedBlockIndex,
              isStreaming,
            })
          }
        } else if (block.type === 'image') {
          items.push({
            kind: 'image',
            id: `image-${assistantIndex}-${resolvedBlockIndex}`,
            block,
            entryId,
            blockIndex: resolvedBlockIndex,
          })
        }
      })
      continue
    }

    if (message.role === 'custom') {
      if (isHiddenCustomMessage(message) || isSubagentNotificationMessage(message)) continue
      const entryId = message.entryId || message.id || null
      if (message.customType === 'actforce:process') {
        const details = isObject(message.details) ? message.details : {}
        rememberEntryId(entryId)
        messageCount += 1
        stepCount += 1
        items.push({
          kind: 'process',
          id: details.id || `process-${items.length}`,
          process: {
            ...details,
            content: message.content || details.content || '',
          },
          entryId,
        })
      } else if (message.customType === 'compaction') {
        const text = typeof message.content === 'string' ? message.content.trim() : ''
        rememberEntryId(entryId)
        messageCount += 1
        stepCount += 1
        items.push({
          kind: 'compaction',
          id: `compaction-${items.length}`,
          text,
          details: isObject(message.details) ? message.details : null,
          entryId,
        })
      } else if (message.display !== false) {
        const text = typeof message.content === 'string' ? message.content : ''
        if (text.trim()) {
          rememberEntryId(entryId)
          messageCount += 1
          stepCount += 1
          items.push({
            kind: 'text',
            id: `custom-${items.length}`,
            text,
            entryId,
          })
        }
      }
      continue
    }

    if (message.role === 'bashExecution') {
      const entryId = message.entryId || message.id || null
      rememberEntryId(entryId)
      messageCount += 1
      stepCount += 1
      items.push({
        kind: 'bash',
        id: `bash-${items.length}`,
        bash: message,
        entryId,
      })
    }
  }

  return { items, messageCount, toolCallCount, stepCount, processEntryIds }
}
