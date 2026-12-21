/**
 * Prompt send confirmation / recovery helpers (P1-8).
 *
 * Pure, dependency-light helpers used by threadStore so rejection, request
 * timeouts and ambiguous network failures can be verified against
 * `GET /api/agent/{id}/state` and the session snapshot without leaving ghost
 * optimistic bubbles behind.
 */

import { userMessageKey } from './agent/session-state.js'

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function extractMessageText(message) {
  if (!isObject(message)) return ''
  if (typeof message.content === 'string') return message.content
  if (!Array.isArray(message.content)) return ''
  return message.content
    .map((block) => (
      isObject(block) && block.type === 'text' && typeof block.text === 'string'
        ? block.text
        : ''
    ))
    .filter(Boolean)
    .join('\n')
}

function collectMessageArrays(source) {
  const arrays = []
  if (!isObject(source)) return arrays
  const add = (value) => {
    if (Array.isArray(value)) arrays.push(value)
  }
  add(source.messages)
  add(source.context?.messages)
  add(source.session?.messages)
  add(source.session?.context?.messages)
  add(source.snapshot?.messages)
  add(source.snapshot?.context?.messages)
  return arrays
}

function matchesPrompt(message, { key, text }) {
  if (!isObject(message) || message.role !== 'user') return false
  if (key && userMessageKey(message) === key) return true
  if (text !== undefined && text !== null && extractMessageText(message) === String(text)) {
    return true
  }
  return false
}

export function countMatchingUserMessages(messages, options = {}) {
  if (!Array.isArray(messages)) return 0
  let count = 0
  for (const message of messages) {
    if (matchesPrompt(message, options)) count += 1
  }
  return count
}

export function findLastMatchingUserMessage(messages, options = {}) {
  if (!Array.isArray(messages)) return null
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    if (matchesPrompt(messages[index], options)) return messages[index]
  }
  return null
}

function matchesNewPrompt(messages, options = {}) {
  if (!Array.isArray(messages)) return false
  const baseline = Number.isFinite(options.baselineCount) ? options.baselineCount : 0
  const matches = messages.filter((message) => matchesPrompt(message, options))
  if (matches.length > baseline) return true
  // A message persisted around/after the send timestamp also confirms even if
  // the local baseline came from a truncated window.
  if (Number.isFinite(options.sentAt) && options.sentAt > 0) {
    return matches.some((message) => {
      const timestamp = Number(message?.timestamp)
      return Number.isFinite(timestamp) && timestamp >= options.sentAt
    })
  }
  return false
}

function collectQueuedTexts(state) {
  const texts = []
  const pushList = (list) => {
    if (!Array.isArray(list)) return
    for (const item of list) {
      if (typeof item === 'string') {
        texts.push(item)
      } else if (isObject(item)) {
        if (typeof item.text === 'string') texts.push(item.text)
        else if (typeof item.message === 'string') texts.push(item.message)
        else if (typeof item.content === 'string') texts.push(item.content)
        else {
          const extracted = extractMessageText(item.message || item)
          if (extracted) texts.push(extracted)
        }
      }
    }
  }
  if (!isObject(state)) return texts
  pushList(state.queuedMessages?.steering)
  pushList(state.queuedMessages?.followUp)
  pushList(state.queued?.steering)
  pushList(state.queued?.followUp)
  pushList(state.parkedMessages)
  pushList(state.parked)
  return texts
}

export function promptExistsInRuntimeState(state, options = {}) {
  if (!isObject(state)) return false
  const text = options.text !== undefined && options.text !== null
    ? String(options.text)
    : null
  if (text !== null && text.trim()) {
    const queued = collectQueuedTexts(state)
    if (queued.some((item) => item.trim() === text.trim())) return true
  }
  for (const messages of collectMessageArrays(state)) {
    if (matchesNewPrompt(messages, options)) return true
  }
  return false
}

export function snapshotUserMessages(snapshot) {
  const messages = []
  for (const list of collectMessageArrays(snapshot)) {
    messages.push(...list)
  }
  return messages
}

export function promptExistsInSnapshot(snapshot, options = {}) {
  if (!isObject(snapshot)) return false
  for (const messages of collectMessageArrays(snapshot)) {
    if (matchesNewPrompt(messages, options)) return true
  }
  return false
}

export function isExplicitPromptRejection(value) {
  if (!isObject(value)) return false
  const data = isObject(value.data) ? value.data : null
  if (value.accepted === false || value.success === false || value.ok === false) return true
  if (value.prompt_rejected === true || value.code === 'prompt_rejected') return true
  if (isObject(value.error)) {
    if (value.error.code === 'prompt_rejected' || value.error.rejected === true) return true
  }
  if (data) {
    if (data.accepted === false || data.success === false || data.ok === false) return true
    if (data.rejected === true || data.prompt_rejected === true) return true
    if (data.code === 'prompt_rejected') return true
    if (isObject(data.error)) {
      if (data.error.code === 'prompt_rejected' || data.error.rejected === true) return true
    }
  }
  return false
}

export function isPromptAcceptedResponse(response) {
  if (!isObject(response)) return false
  if (isExplicitPromptRejection(response)) return false
  const data = isObject(response.data) ? response.data : null
  if (response.accepted === true || response.delivered === 'run' || response.delivered === 'queued') {
    return true
  }
  if (response.queued === true || response.success === true || response.ok === true) return true
  if (data) {
    if (data.accepted === true || data.delivered === 'run' || data.delivered === 'queued') {
      return true
    }
    if (data.queued === true || data.success === true || data.ok === true) return true
  }
  return false
}

/** @returns {'accepted'|'rejected'|'uncertain'} */
export function classifyPromptResponse(response) {
  if (isExplicitPromptRejection(response)) return 'rejected'
  if (isPromptAcceptedResponse(response)) return 'accepted'
  return 'uncertain'
}

/** @returns {'rejected'|'timeout'|'uncertain'} */
export function classifyPromptError(error) {
  if (!isObject(error)) return 'uncertain'
  if (
    error.code === 'prompt_rejected'
    || error.code === 'session_busy'
    || error.code === 'invalid_command'
    || error.code === 'invalid_argument'
  ) {
    return 'rejected'
  }
  if (
    error.code === 'prompt_timeout'
    || error.timeout === true
    || error.name === 'TimeoutError'
    || Number(error.status) === 408
  ) {
    return 'timeout'
  }
  const status = Number(error.status)
  if (Number.isFinite(status) && status >= 400 && status < 500) return 'rejected'
  return 'uncertain'
}

export function createPromptTimeoutError(timeoutMs) {
  const error = new Error(`prompt confirmation timed out after ${timeoutMs}ms`)
  error.code = 'prompt_timeout'
  error.timeout = true
  return error
}

export function withTimeout(promise, timeoutMs, options = {}) {
  if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) return Promise.resolve(promise)
  const setTimeoutFn = options.setTimeoutFn || ((fn, ms) => setTimeout(fn, ms))
  const clearTimeoutFn = options.clearTimeoutFn || ((id) => clearTimeout(id))
  return new Promise((resolve, reject) => {
    let settled = false
    const timer = setTimeoutFn(() => {
      if (settled) return
      settled = true
      reject(createPromptTimeoutError(timeoutMs))
    }, timeoutMs)
    Promise.resolve(promise).then(
      (value) => {
        if (settled) return
        settled = true
        clearTimeoutFn(timer)
        resolve(value)
      },
      (error) => {
        if (settled) return
        settled = true
        clearTimeoutFn(timer)
        reject(error)
      },
    )
  })
}

function defaultSleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

/**
 * Query runtime state + session snapshot to determine whether the prompt was
 * persisted. Returns `{ confirmed, source, state, snapshot }`.
 */
export async function recoverPromptConfirmation(options = {}) {
  const {
    sessionId,
    text,
    key,
    optimisticKey,
    baselineCount = 0,
    sentAt = null,
    getState,
    getSession,
    timeoutMs = 10000,
    attempts = 1,
    delayMs = 150,
    sleepFn = defaultSleep,
  } = options
  const promptKey = key ?? optimisticKey ?? null
  const matchOptions = {
    key: promptKey,
    text,
    baselineCount,
    sentAt,
  }
  const maxAttempts = Math.max(1, Number.isFinite(attempts) ? attempts : 1)
  let lastState = null
  let lastSnapshot = null

  for (let attempt = 0; attempt < maxAttempts; attempt += 1) {
    const tasks = []
    if (typeof getState === 'function') {
      tasks.push(
        withTimeout(
          Promise.resolve().then(() => getState(sessionId)),
          timeoutMs,
        )
          .then((value) => ({ kind: 'state', value }))
          .catch(() => null),
      )
    }
    if (typeof getSession === 'function') {
      tasks.push(
        withTimeout(
          Promise.resolve().then(() => getSession(sessionId, {
            tail: 50,
            deferThinking: true,
            deferMedia: true,
          })),
          timeoutMs,
        )
          .then((value) => ({ kind: 'snapshot', value }))
          .catch(() => null),
      )
    }
    const results = (await Promise.all(tasks)).filter(Boolean)
    const stateResult = results.find((item) => item.kind === 'state') || null
    const snapshotResult = results.find((item) => item.kind === 'snapshot') || null
    lastState = stateResult?.value ?? lastState
    lastSnapshot = snapshotResult?.value ?? lastSnapshot

    if (lastState && promptExistsInRuntimeState(lastState, matchOptions)) {
      return {
        confirmed: true,
        source: 'state',
        state: lastState,
        snapshot: lastSnapshot,
      }
    }
    if (lastSnapshot && promptExistsInSnapshot(lastSnapshot, matchOptions)) {
      return {
        confirmed: true,
        source: 'snapshot',
        state: lastState,
        snapshot: lastSnapshot,
      }
    }
    if (attempt < maxAttempts - 1) {
      await sleepFn(delayMs)
    }
  }

  return {
    confirmed: false,
    source: null,
    state: lastState,
    snapshot: lastSnapshot,
  }
}
