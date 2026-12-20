/**
 * Streaming assistant-message reducer/store (adapted from Pi Star's
 * `streaming-message.ts`). Handles text/thinking/tool-call deltas, full
 * snapshots, done/error replacements, reset and end. Pure JS, no framework
 * imports.
 */

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isPlainObject(value) {
  return isObject(value)
}

function streamingRawInput(block) {
  if (typeof block.rawInput === 'string') return block.rawInput
  if (typeof block.partialJson === 'string') return block.partialJson
  if (typeof block.partialArgs === 'string') return block.partialArgs

  const customInput = isPlainObject(block.customInput) ? block.customInput : null
  const property = customInput && typeof customInput.property === 'string'
    ? customInput.property
    : null
  const args = isPlainObject(block.arguments) ? block.arguments : null
  return property && args && typeof args[property] === 'string'
    ? args[property]
    : undefined
}

function normalizeToolCallBlock(block, options = {}) {
  if (!isObject(block) || block.type !== 'toolCall') return null
  const normalized = {
    type: 'toolCall',
    toolCallId: typeof block.toolCallId === 'string'
      ? block.toolCallId
      : (typeof block.id === 'string' ? block.id : ''),
    toolName: typeof block.toolName === 'string'
      ? block.toolName
      : (typeof block.name === 'string' ? block.name : ''),
    input: isPlainObject(block.input)
      ? block.input
      : (isPlainObject(block.arguments) ? block.arguments : {}),
  }
  const rawInput = options.includeStreamingRawInput ? streamingRawInput(block) : undefined
  return rawInput === undefined ? normalized : { ...normalized, rawInput }
}

function normalizeAssistantToolCalls(msg, options = {}) {
  // Non-assistant roles are returned unchanged: only assistant toolCall blocks
  // need normalization.
  if (!isObject(msg) || msg.role !== 'assistant') return msg
  if (!Array.isArray(msg.content)) return msg
  const normalized = msg.content.map((block) => normalizeToolCallBlock(block, options) ?? block)
  if (normalized.every((block, index) => block === msg.content[index])) return msg
  return { ...msg, content: normalized }
}

export function normalizeToolCalls(msg) {
  return normalizeAssistantToolCalls(msg)
}

export function normalizeStreamingToolCalls(msg) {
  return normalizeAssistantToolCalls(msg, { includeStreamingRawInput: true })
}

export const INITIAL_STREAMING_STATE = Object.freeze({
  isStreaming: false,
  streamingMessage: null,
})

function updateContentBlock(state, contentIndex, update) {
  const message = state.streamingMessage
  if (!message || !Number.isInteger(contentIndex) || contentIndex < 0) return state
  if (!Array.isArray(message.content)) return state
  // Avoid creating sparse arrays when a delta carries an out-of-order index.
  if (contentIndex > message.content.length) return state

  const content = [...message.content]
  const nextBlock = update(content[contentIndex])
  if (!nextBlock) return state
  content[contentIndex] = nextBlock
  return {
    isStreaming: true,
    streamingMessage: { ...message, content },
  }
}

function normalizedAssistantSnapshot(message) {
  if (!isObject(message)) return null
  const normalized = normalizeStreamingToolCalls(message)
  return normalized.role === 'assistant' ? normalized : null
}

function toolCallEndBlock(event) {
  const toolCall = event.toolCall
  if (!isObject(toolCall)) return null
  const toolCallId = typeof toolCall.id === 'string'
    ? toolCall.id
    : (typeof toolCall.toolCallId === 'string' ? toolCall.toolCallId : '')
  const toolName = typeof toolCall.name === 'string'
    ? toolCall.name
    : (typeof toolCall.toolName === 'string' ? toolCall.toolName : '')
  const input = isPlainObject(toolCall.arguments)
    ? toolCall.arguments
    : (isPlainObject(toolCall.input) ? toolCall.input : {})
  return {
    type: 'toolCall',
    toolCallId,
    toolName,
    input,
  }
}

export function applyDelta(state, event) {
  if (!isObject(event) || typeof event.type !== 'string') return state
  const contentIndex = event.contentIndex

  switch (event.type) {
    case 'text_start':
      return updateContentBlock(state, contentIndex, () => ({ type: 'text', text: '' }))
    case 'text_delta': {
      if (typeof event.delta !== 'string') return state
      return updateContentBlock(state, contentIndex, (current) => (
        current?.type === 'text'
          ? { ...current, text: current.text + event.delta }
          : null
      ))
    }
    case 'text_end':
      if (typeof event.content !== 'string') return state
      return updateContentBlock(state, contentIndex, (current) => ({
        ...(current?.type === 'text' ? current : {}),
        type: 'text',
        text: event.content,
      }))
    case 'thinking_start':
      return updateContentBlock(state, contentIndex, () => ({ type: 'thinking', thinking: '' }))
    case 'thinking_delta': {
      if (typeof event.delta !== 'string') return state
      return updateContentBlock(state, contentIndex, (current) => (
        current?.type === 'thinking'
          ? { ...current, thinking: current.thinking + event.delta }
          : null
      ))
    }
    case 'thinking_end':
      if (typeof event.content !== 'string') return state
      return updateContentBlock(state, contentIndex, (current) => ({
        ...(current?.type === 'thinking' ? current : {}),
        type: 'thinking',
        thinking: event.content,
      }))
    case 'toolcall_start':
      return updateContentBlock(state, contentIndex, (current) => {
        if (current?.type === 'toolCall') {
          return {
            ...current,
            toolCallId: event.id ?? current.toolCallId,
            toolName: event.toolName ?? current.toolName,
            rawInput: '',
          }
        }
        if (typeof event.toolName !== 'string') return null
        return {
          type: 'toolCall',
          toolCallId: event.id ?? '',
          toolName: event.toolName,
          input: {},
          rawInput: '',
        }
      })
    case 'toolcall_delta': {
      if (typeof event.delta !== 'string') return state
      return updateContentBlock(state, contentIndex, (current) => (
        current?.type === 'toolCall'
          ? {
            ...current,
            toolCallId: event.id || current.toolCallId,
            toolName: event.toolName || current.toolName,
            rawInput: (current.rawInput ?? '') + event.delta,
          }
          : null
      ))
    }
    case 'toolcall_end': {
      const block = toolCallEndBlock(event)
      if (!block) return state
      return updateContentBlock(state, contentIndex, (current) => (
        current?.type === 'toolCall'
          ? { ...block, toolCallId: block.toolCallId || current.toolCallId, toolName: block.toolName || current.toolName }
          : block
      ))
    }
    case 'done': {
      const message = normalizedAssistantSnapshot(event.message)
      return message ? { isStreaming: true, streamingMessage: message } : state
    }
    case 'error': {
      const message = normalizedAssistantSnapshot(event.error)
      return message ? { isStreaming: true, streamingMessage: message } : state
    }
    default:
      return state
  }
}

/**
 * @typedef {Object} StreamingState
 * @property {boolean} isStreaming
 * @property {import('./types.js').AssistantMessage|null} streamingMessage
 */

export function streamReducer(state, action) {
  if (!isObject(action)) return state
  switch (action.type) {
    case 'start':
      return { isStreaming: true, streamingMessage: null }
    case 'resume':
      return state.isStreaming ? state : { ...state, isStreaming: true }
    case 'snapshot': {
      const message = normalizedAssistantSnapshot(action.message)
      return message ? { isStreaming: true, streamingMessage: message } : state
    }
    case 'delta':
      return applyDelta(state, action.event)
    case 'done': {
      if (action.message === undefined) return state
      return streamReducer(state, { type: 'snapshot', message: action.message })
    }
    case 'error': {
      const candidate = action.error ?? action.message
      if (candidate === undefined) return state
      const message = normalizedAssistantSnapshot(candidate)
      return message ? { isStreaming: true, streamingMessage: message } : state
    }
    case 'reset':
    case 'end':
      return INITIAL_STREAMING_STATE
    default:
      return state
  }
}

/**
 * Minimal external store: listeners observe state synchronously on changes.
 */
export function createStreamingStore() {
  let state = INITIAL_STREAMING_STATE
  const listeners = new Set()
  return {
    getState: () => state,
    dispatch(action) {
      const next = streamReducer(state, action)
      if (next === state) return
      state = next
      for (const listener of [...listeners]) listener()
    },
    subscribe(listener) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
  }
}
