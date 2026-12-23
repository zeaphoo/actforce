/**
 * Pure thread-state transitions for live agent events.
 *
 * Keeps the run lifecycle and late-event guards framework-free so node tests
 * can exercise the same reducer the store uses. Side effects (network
 * refreshes, caches, artifact timers) are returned as effect tags and applied
 * by `threadStore.js`.
 */

import { sessionStateReducer, userMessageKey } from './session-state.js'
import { INITIAL_STREAMING_STATE, streamReducer } from './streaming-message.js'

export const THREAD_EVENT_EFFECTS = Object.freeze({
  REMEMBER_STREAMING: 'remember_streaming',
  DELETE_STREAMING_CACHE: 'delete_streaming_cache',
  REFRESH_RUNTIME: 'refresh_runtime',
  REFRESH_SNAPSHOT: 'refresh_snapshot',
  SCHEDULE_ARTIFACTS: 'schedule_artifacts',
})

export const HANDLED_THREAD_EVENT_TYPES = Object.freeze([
  'agent_start',
  'agent_end',
  'agent_settled',
  'prompt_done',
  'prompt_error',
  'message_start',
  'message_update',
  'message_end',
  'tool_execution_start',
  'tool_execution_update',
  'tool_execution_end',
  'retry_scheduled',
  'error',
])

function emptyQueuedState() {
  return { steering: [], followUp: [], parked: [] }
}

/**
 * True while a run may still emit live transcript events. Snapshot-loaded
 * running sessions carry `isRunning`; optimistic sends carry `isSending`
 * before the command response updates `isRunning`; restored agents can carry
 * `sessionState.agentRunning`. After settlement all three are false, so late
 * message/tool events are ignored.
 */
export function isThreadRunActive(thread) {
  return Boolean(
    thread?.isRunning
    || thread?.isSending
    || thread?.sessionState?.agentRunning,
  )
}

function withSessionState(thread, action) {
  const sessionState = sessionStateReducer(thread.sessionState, action)
  return sessionState === thread.sessionState ? thread : { ...thread, sessionState }
}

function withStreamingState(thread, action) {
  const streamingState = streamReducer(thread.streamingState, action)
  return streamingState === thread.streamingState
    ? thread
    : { ...thread, streamingState }
}

function settledThread(thread, aborted, now) {
  let next = withSessionState(thread, { type: 'run/settled' })
  if (next.sessionState.isCompacting) {
    next = withSessionState(next, { type: 'compaction/setActive', active: false })
  }
  return {
    ...next,
    streamingState: INITIAL_STREAMING_STATE,
    isRunning: false,
    isSending: false,
    startedAt: null,
    lastFinishedAt: now,
    lastRunAborted: aborted === true || Boolean(thread.lastAbortAt),
    retry: null,
    queued: emptyQueuedState(),
    isCompacting: false,
  }
}

/**
 * Apply one projected client wire event to a thread. Returns `{ thread, effects }`
 * where `thread` may be the input object when the event is ignored.
 */
export function reduceThreadEvent(thread, event, options = {}) {
  const now = options.now ?? Date.now()
  const translate = typeof options.translate === 'function'
    ? options.translate
    : (key) => key
  if (!thread || !event || typeof event.type !== 'string') {
    return { thread, effects: [] }
  }

  switch (event.type) {
    case 'agent_start': {
      let next = withSessionState(thread, {
        type: 'run/started',
        phase: { kind: 'waiting_model' },
      })
      next = withStreamingState(next, { type: 'start' })
      next = {
        ...next,
        isRunning: true,
        startedAt: thread.startedAt || now,
        lastAbortAt: null,
        lastRunAborted: false,
        error: null,
        retry: null,
      }
      return { thread: next, effects: [THREAD_EVENT_EFFECTS.REMEMBER_STREAMING] }
    }

    case 'agent_end': {
      // A run can emit agent_end before retrying/continuing a queued turn;
      // settlement arrives later as agent_settled/prompt_done.
      if (!isThreadRunActive(thread)) return { thread, effects: [] }
      let next = withSessionState(thread, { type: 'phase/set', phase: null })
      next = {
        ...next,
        streamingState: INITIAL_STREAMING_STATE,
        retry: null,
      }
      return {
        thread: next,
        effects: [
          THREAD_EVENT_EFFECTS.DELETE_STREAMING_CACHE,
          THREAD_EVENT_EFFECTS.REFRESH_SNAPSHOT,
        ],
      }
    }

    case 'agent_settled': {
      const next = settledThread(thread, event.aborted === true, now)
      return {
        thread: next,
        effects: [
          THREAD_EVENT_EFFECTS.DELETE_STREAMING_CACHE,
          THREAD_EVENT_EFFECTS.REFRESH_RUNTIME,
          THREAD_EVENT_EFFECTS.SCHEDULE_ARTIFACTS,
        ],
      }
    }

    case 'prompt_done': {
      const hadPending = Boolean(thread.pendingPromptKey || thread.isSending)
      const next = {
        ...thread,
        pendingPromptKey: null,
        isSending: false,
      }
      return {
        thread: next,
        effects: hadPending ? [THREAD_EVENT_EFFECTS.REFRESH_SNAPSHOT] : [],
      }
    }

    case 'prompt_error': {
      const previous = thread.error && typeof thread.error === 'object'
        ? thread.error
        : null
      const message = event.errorMessage
        || event.message
        || previous?.message
        || translate('chat.errorStream')
      return {
        thread: {
          ...thread,
          error: {
            ...(previous || {}),
            code: event.code || previous?.code || 'prompt_error',
            message,
            retryable: event.retryable ?? previous?.retryable ?? false,
            source: event.source || previous?.source || 'prompt',
          },
        },
        effects: [],
      }
    }

    case 'message_start': {
      if (!isThreadRunActive(thread)) return { thread, effects: [] }
      if (event.message?.role !== 'assistant') return { thread, effects: [] }
      const hasMessage = event.message && typeof event.message === 'object'
      let next = withStreamingState(thread, hasMessage
        ? { type: 'snapshot', message: event.message }
        : { type: 'start' })
      if (
        Array.isArray(event.message?.content)
        && event.message.content.length > 0
      ) {
        // Model output started: the live phase now reflects the streaming
        // reply instead of the initial waiting_model state.
        next = withSessionState(next, { type: 'phase/set', phase: null })
      }
      next = {
        ...next,
        isRunning: true,
        startedAt: thread.startedAt || now,
        retry: null,
      }
      return { thread: next, effects: [THREAD_EVENT_EFFECTS.REMEMBER_STREAMING] }
    }

    case 'message_update': {
      if (!isThreadRunActive(thread)) return { thread, effects: [] }
      const assistantEvent = event.assistantMessageEvent
      if (!assistantEvent) return { thread, effects: [] }
      let next = withStreamingState(thread, { type: 'delta', event: assistantEvent })
      if (assistantEvent.type !== 'toolcall_start' && assistantEvent.type !== 'toolcall_delta') {
        next = withSessionState(next, { type: 'phase/set', phase: null })
      }
      next = {
        ...next,
        isRunning: true,
        startedAt: thread.startedAt || now,
      }
      return { thread: next, effects: [THREAD_EVENT_EFFECTS.REMEMBER_STREAMING] }
    }

    case 'message_end': {
      if (!isThreadRunActive(thread)) return { thread, effects: [] }
      const message = event.message
      if (!message || typeof message !== 'object') return { thread, effects: [] }
      if (message.role === 'assistant') {
        let next = withSessionState(thread, { type: 'messages/append', message })
        next = {
          ...next,
          streamingState: INITIAL_STREAMING_STATE,
          ...(thread.retry ? { retry: null } : {}),
        }
        return {
          thread: next,
          effects: [
            THREAD_EVENT_EFFECTS.DELETE_STREAMING_CACHE,
            THREAD_EVENT_EFFECTS.REFRESH_RUNTIME,
          ],
        }
      }
      if (message.role === 'toolResult' || message.toolCallId) {
        return {
          thread: withSessionState(thread, { type: 'messages/append', message }),
          effects: [],
        }
      }
      if (message.role === 'user') {
        const hasContent = typeof message.content === 'string'
          ? message.content.trim().length > 0
          : Array.isArray(message.content) && message.content.length > 0
        if (!hasContent) return { thread, effects: [] }
        const delivered = {
          ...message,
          timestamp: message.timestamp ?? now,
        }
        const deliveredKey = userMessageKey(delivered)
        const pendingMatches = Boolean(
          thread.pendingPromptKey && thread.pendingPromptKey === deliveredKey,
        )
        let next = withSessionState(thread, {
          type: 'messages/deliverUser',
          optimisticKey: thread.pendingPromptKey,
          delivered,
        })
        if (pendingMatches) next = { ...next, pendingPromptKey: null }
        return { thread: next, effects: [] }
      }
      if (message.role === 'custom') {
        if (message.display === false) return { thread, effects: [] }
        return {
          thread: withSessionState(thread, { type: 'messages/append', message }),
          effects: [],
        }
      }
      if (message.role === 'bashExecution') {
        return {
          thread: withSessionState(thread, { type: 'messages/append', message }),
          effects: [],
        }
      }
      if (message.role && message.role !== 'system') {
        return {
          thread: withSessionState(thread, { type: 'messages/append', message }),
          effects: [],
        }
      }
      return { thread, effects: [] }
    }

    case 'tool_execution_start': {
      if (!isThreadRunActive(thread)) return { thread, effects: [] }
      let next = withSessionState(thread, {
        type: 'toolExecution/start',
        id: event.toolCallId,
        name: event.toolName,
      })
      next = {
        ...next,
        isRunning: true,
        startedAt: thread.startedAt || now,
      }
      return { thread: next, effects: [THREAD_EVENT_EFFECTS.REMEMBER_STREAMING] }
    }

    case 'tool_execution_update': {
      if (!isThreadRunActive(thread)) return { thread, effects: [] }
      const next = withSessionState(thread, {
        type: 'toolExecution/update',
        id: event.toolCallId,
        name: event.toolName,
        result: event.partialResult,
        progress: event.partialResult?.details?.progress,
      })
      return { thread: next, effects: [THREAD_EVENT_EFFECTS.REMEMBER_STREAMING] }
    }

    case 'tool_execution_end': {
      if (!isThreadRunActive(thread)) return { thread, effects: [] }
      const next = withSessionState(thread, {
        type: 'toolExecution/end',
        id: event.toolCallId,
        name: event.toolName,
        isError: event.isError,
        durationMs: event.durationMs,
      })
      return { thread: next, effects: [THREAD_EVENT_EFFECTS.REMEMBER_STREAMING] }
    }

    case 'retry_scheduled':
      return {
        thread: {
          ...thread,
          retry: {
            attempt: event.attempt ?? 1,
            maxRetries: event.maxRetries ?? null,
            delayMs: event.delayMs ?? null,
            errorMessage: event.errorMessage || '',
          },
        },
        effects: [],
      }

    case 'error':
      return {
        thread: {
          ...thread,
          error: {
            code: event.code || 'agent_error',
            message: event.message || translate('chat.errorStream'),
            retryable: Boolean(event.retryable),
            source: event.source || null,
          },
        },
        effects: [],
      }

    default:
      return { thread, effects: [] }
  }
}

export function reduceThreadEvents(thread, events, options = {}) {
  let current = thread
  const effects = []
  for (const event of events) {
    const result = reduceThreadEvent(current, event, options)
    current = result.thread
    effects.push(...result.effects)
  }
  return { thread: current, effects }
}
