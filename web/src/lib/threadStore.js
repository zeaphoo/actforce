import { create } from 'zustand'
import {
  createSession,
  deleteSession,
  forkSession,
  getAgentState,
  getInferenceHealth,
  getSession,
  getSessionArtifacts,
  renameSession,
  sendAgentCommand,
  setSessionLeaf,
  uploadSessionFiles,
} from './api'
import {
  INITIAL_SESSION_STATE,
  createInitialSessionState,
  sessionStateReducer,
  userMessageKey,
} from './agent/session-state.js'
import { INITIAL_STREAMING_STATE, streamReducer } from './agent/streaming-message.js'
import { sessionViewCache } from './agent/session-view-cache.js'
import { streamingCache } from './agent/streaming-cache.js'
import { toClientAgentEvent } from './agent/wire.js'
import { carryMessageKeys } from './agent/message-keys.js'
import { subscribeAgentChannel, waitForSubscription } from './agent/connection.js'
import {
  DRAFT_THREAD_KEY,
  buildCreateSessionPayload,
  buildOptimisticUserMessage,
  buildPromptCommand,
  createResultToThread,
  isNewerSnapshotRevision,
  mergeQueueState,
  normalizeClearQueueResponse,
  normalizeSessionModel,
  removeOptimisticQueueMessages,
  resolveStreamingBehavior,
  runtimeStateToThreadPatch,
  snapshotToThreadPatch,
  uploadedToMessageAttachments,
  uploadedToPromptAttachments,
} from './agent/session-client.js'
import { translate } from './i18n'
import {
  classifyPromptError,
  classifyPromptResponse,
  countMatchingUserMessages,
  findLastMatchingUserMessage,
  recoverPromptConfirmation,
  withTimeout,
} from './prompt-recovery.js'

function emptyQueuedState() {
  return { steering: [], followUp: [], parked: [] }
}

function createDefaultThread(id = null) {
  return {
    id: id === DRAFT_THREAD_KEY ? null : id,
    info: null,
    title: '',
    cwd: null,
    projectId: null,
    projectName: null,
    llmModelId: null,
    effectiveModelId: null,
    effectiveModelName: null,
    modelFallback: false,
    sessionModel: null,
    contextModel: null,
    contextThinkingLevel: null,
    backend: 'quickpi',
    thinkingLevel: null,
    toolSelection: null,
    tree: [],
    stats: null,
    contextUsage: null,
    autoCompaction: null,
    isCompacting: false,
    sessionState: createInitialSessionState(),
    streamingState: INITIAL_STREAMING_STATE,
    aliases: new Map(),
    isLoading: false,
    initialized: false,
    isRunning: false,
    isSending: false,
    startedAt: null,
    lastFinishedAt: null,
    lastAbortAt: null,
    lastRunAborted: false,
    hasMore: false,
    oldestEntryId: null,
    loadingMore: false,
    snapshotRevision: null,
    leafId: null,
    turnCheckpoints: [],
    queued: emptyQueuedState(),
    retry: null,
    error: null,
    pendingPromptKey: null,
    artifacts: [],
    artifactsLoading: false,
    artifactsError: '',
    artifactsRevision: null,
    connectionStatus: 'idle',
  }
}

const initControllers = new Map()
const agentSubscriptions = new Map()
const artifactTimers = new Map()

const _store = () => useThreadStore.getState()

function isCacheableThreadId(threadId) {
  return Boolean(threadId) && threadId !== DRAFT_THREAD_KEY
}

function invalidateSessionView(threadId) {
  if (isCacheableThreadId(threadId)) sessionViewCache.delete(threadId)
}

function rememberSessionSnapshot(threadId, snapshot) {
  if (!isCacheableThreadId(threadId)) return
  if (!snapshot || typeof snapshot !== 'object') return
  const cached = sessionViewCache.getEntry(threadId)
  if (
    cached
    && cached.revision
    && snapshot.snapshotRevision
    && cached.revision === String(snapshot.snapshotRevision)
  ) {
    const cachedCount = Array.isArray(cached.snapshot?.context?.messages)
      ? cached.snapshot.context.messages.length
      : 0
    const nextCount = Array.isArray(snapshot.context?.messages)
      ? snapshot.context.messages.length
      : 0
    // Keep a larger already-loaded window at the same revision.
    if (cachedCount > nextCount) return
  }
  sessionViewCache.set(threadId, snapshot)
}

function rememberMergedThreadSnapshot(threadId, baseSnapshot) {
  if (!isCacheableThreadId(threadId)) return
  const thread = _store().threads[threadId]
  if (!thread) return
  const base = baseSnapshot && typeof baseSnapshot === 'object' ? baseSnapshot : {}
  const context = base.context && typeof base.context === 'object' ? base.context : {}
  sessionViewCache.set(threadId, {
    ...base,
    context: {
      ...context,
      messages: thread.sessionState.messages,
      entryIds: thread.sessionState.entryIds,
      hasMore: thread.hasMore,
      oldestEntryId: thread.oldestEntryId,
    },
    snapshotRevision: base.snapshotRevision ?? thread.snapshotRevision ?? null,
  })
}

function rememberStreamingState(threadId) {
  if (!threadId) return
  const thread = _store().threads[threadId]
  if (!thread) return
  const streamingState = thread.streamingState || INITIAL_STREAMING_STATE
  const active = Boolean(
    streamingState.isStreaming
    || streamingState.streamingMessage
    || thread.sessionState?.agentPhase
    || thread.isRunning,
  )
  if (!active) {
    streamingCache.delete(threadId)
    return
  }
  streamingCache.set(threadId, {
    isStreaming: Boolean(streamingState.isStreaming || thread.isRunning),
    streamingMessage: streamingState.streamingMessage ?? null,
    agentPhase: thread.sessionState?.agentPhase ?? null,
  })
}

function restoreStreamingState(threadId) {
  if (!threadId) return
  const cached = streamingCache.get(threadId)
  if (!cached) return
  updateThread(threadId, (thread) => {
    let sessionState = thread.sessionState
    if (cached.agentPhase) {
      sessionState = sessionStateReducer(sessionState, {
        type: 'phase/set',
        phase: cached.agentPhase,
      })
    }
    if (cached.isStreaming && !sessionState.agentRunning) {
      sessionState = sessionStateReducer(sessionState, {
        type: 'run/started',
        phase: cached.agentPhase || sessionState.agentPhase || { kind: 'waiting_model' },
      })
    }
    let streamingState = thread.streamingState
    if (cached.streamingMessage && !streamingState.streamingMessage) {
      streamingState = {
        isStreaming: true,
        streamingMessage: cached.streamingMessage,
      }
    } else if (cached.isStreaming && !streamingState.isStreaming) {
      streamingState = { ...streamingState, isStreaming: true }
    }
    if (sessionState === thread.sessionState && streamingState === thread.streamingState) {
      return thread
    }
    return {
      ...thread,
      sessionState,
      streamingState,
      ...(cached.isStreaming ? { isRunning: true, startedAt: thread.startedAt || Date.now() } : {}),
    }
  })
}

function updateThread(threadId, updater) {
  useThreadStore.setState((state) => {
    const current = state.threads[threadId] || createDefaultThread(threadId)
    const next = typeof updater === 'function' ? updater(current) : { ...current, ...updater }
    if (!next || next === current) return state
    return { threads: { ...state.threads, [threadId]: next } }
  })
}

function dispatchSession(threadId, action) {
  updateThread(threadId, (thread) => {
    const next = sessionStateReducer(thread.sessionState, action)
    return next === thread.sessionState ? thread : { ...thread, sessionState: next }
  })
}

function dispatchStream(threadId, action) {
  updateThread(threadId, (thread) => {
    const next = streamReducer(thread.streamingState, action)
    return next === thread.streamingState ? thread : { ...thread, streamingState: next }
  })
}

function enrichMessages(messages, entryIds) {
  if (!Array.isArray(messages)) return []
  const ids = Array.isArray(entryIds) ? entryIds : []
  return messages.map((message, index) => {
    if (!message || typeof message !== 'object' || Array.isArray(message)) return message
    if (message.entryId === undefined && ids[index]) return { ...message, entryId: ids[index] }
    return message
  })
}

function applySnapshot(threadId, snapshot, options = {}) {
  if (!snapshot || typeof snapshot !== 'object') return
  const context = snapshot.context || {}
  const messages = Array.isArray(context.messages) ? context.messages : []
  const entryIds = Array.isArray(context.entryIds) ? context.entryIds : []
  const enriched = enrichMessages(messages, entryIds)
  const info = snapshot.info || {}

  if (options.prepend) {
    updateThread(threadId, (thread) => {
      const nextState = sessionStateReducer(thread.sessionState, {
        type: 'messages/context',
        mode: 'prepend',
        messages: enriched,
        entryIds,
      })
      return {
        ...thread,
        sessionState: nextState,
        hasMore: Boolean(context.hasMore),
        oldestEntryId: context.oldestEntryId ?? thread.oldestEntryId ?? null,
        loadingMore: false,
        error: null,
      }
    })
    rememberMergedThreadSnapshot(threadId, snapshot)
    return
  }

  const serverIdle = info.running === false
  updateThread(threadId, (thread) => {
    const shouldReplace = options.force
      || !thread.snapshotRevision
      || isNewerSnapshotRevision(thread.snapshotRevision, snapshot.snapshotRevision)
    let sessionState = thread.sessionState
    let aliases = thread.aliases
    let streamingState = thread.streamingState
    if (shouldReplace) {
      const previous = {
        messages: thread.sessionState.messages,
        entryIds: thread.sessionState.entryIds,
        aliases: thread.aliases,
      }
      const nextWindow = { messages: enriched, entryIds }
      aliases = carryMessageKeys(previous, nextWindow)
      sessionState = sessionStateReducer(thread.sessionState, {
        type: 'messages/replace',
        messages: enriched,
        entryIds,
      })
      const keepStreaming = Boolean(info.running) && thread.streamingState.isStreaming
      streamingState = keepStreaming ? thread.streamingState : INITIAL_STREAMING_STATE
    } else if (serverIdle && thread.streamingState.isStreaming) {
      streamingState = INITIAL_STREAMING_STATE
    }
    const metadata = snapshotToThreadPatch(snapshot, thread) || {}
    const running = metadata.isRunning
    return {
      ...thread,
      ...metadata,
      sessionState,
      streamingState,
      aliases,
      hasMore: Boolean(context.hasMore),
      oldestEntryId: context.oldestEntryId ?? thread.oldestEntryId ?? null,
      turnCheckpoints: Array.isArray(snapshot.turnCheckpoints)
        ? snapshot.turnCheckpoints
        : thread.turnCheckpoints,
      isRunning: running,
      isLoading: false,
      initialized: true,
      startedAt: running ? (thread.startedAt || Date.now()) : null,
      pendingPromptKey: running ? thread.pendingPromptKey : null,
      error: null,
      connectionStatus: thread.connectionStatus,
    }
  })
  if (!options.fromCache) {
    if (serverIdle) streamingCache.delete(threadId)
    rememberSessionSnapshot(threadId, snapshot)
  }
}

async function refreshRuntimeState(threadId) {
  if (!threadId || threadId === DRAFT_THREAD_KEY) return null
  try {
    const state = await getAgentState(threadId)
    if (state) applyRuntimeState(threadId, state)
    return state
  } catch {
    return null
  }
}

function applyRuntimeState(threadId, state) {
  if (!state || typeof state !== 'object') return
  const runtimePatch = runtimeStateToThreadPatch(state, _store().threads[threadId] || {})
  if (runtimePatch?.isRunning === false) streamingCache.delete(threadId)
  updateThread(threadId, (thread) => {
    const patch = runtimeStateToThreadPatch(state, thread)
    if (!patch || Object.keys(patch).length === 0) return thread
    const { activeTools, ...rest } = patch
    let sessionState = thread.sessionState
    let streamingState = thread.streamingState
    if (typeof rest.isCompacting === 'boolean') {
      sessionState = sessionStateReducer(sessionState, {
        type: 'compaction/setActive',
        active: rest.isCompacting,
      })
    }
    if (rest.isRunning === false) {
      sessionState = sessionStateReducer(sessionState, { type: 'run/idle' })
      if (streamingState.isStreaming || streamingState.streamingMessage) {
        streamingState = INITIAL_STREAMING_STATE
      }
    } else if (rest.isRunning === true && !sessionState.agentRunning) {
      sessionState = sessionStateReducer(sessionState, {
        type: 'run/started',
        phase: sessionState.agentPhase || { kind: 'waiting_model' },
      })
    }
    const next = {
      ...thread,
      ...rest,
      ...(Array.isArray(activeTools)
        ? {
          toolSelection: {
            ...(thread.toolSelection || {}),
            tools: activeTools,
          },
        }
        : {}),
      sessionState,
      streamingState,
    }
    if (rest.isRunning === true) {
      next.startedAt = thread.startedAt || Date.now()
      next.lastAbortAt = null
      next.lastRunAborted = false
    } else if (rest.isRunning === false) {
      next.startedAt = null
    }
    return next
  })
}

function scheduleArtifactsRefresh(threadId, delay = 500) {
  if (!threadId) return
  const existing = artifactTimers.get(threadId)
  if (existing) clearTimeout(existing)
  artifactTimers.set(
    threadId,
    setTimeout(() => {
      artifactTimers.delete(threadId)
      void loadArtifactsForThread(threadId)
    }, delay),
  )
}

async function loadArtifactsForThread(threadId, options = {}) {
  if (!threadId) return
  const thread = _store().threads[threadId]
  if (thread?.artifactsLoading && !options.force) return
  updateThread(threadId, (current) => ({
    ...current,
    artifactsLoading: true,
    artifactsError: '',
  }))
  try {
    const data = await getSessionArtifacts(threadId, options.leafId ?? thread?.leafId ?? null)
    updateThread(threadId, (current) => ({
      ...current,
      artifacts: Array.isArray(data?.artifacts) ? data.artifacts : [],
      artifactsRevision: data?.revision || null,
      artifactsLoading: false,
      artifactsError: '',
    }))
  } catch (error) {
    updateThread(threadId, (current) => ({
      ...current,
      artifactsLoading: false,
      artifactsError: error?.message || translate('chat.artifact.loadFailed'),
    }))
  }
}

async function refreshSnapshotIntoThread(threadId, options = {}) {
  const [snapshot, state] = await Promise.all([
    getSession(threadId, {
      tail: 50,
      deferThinking: true,
      deferMedia: true,
    }),
    getAgentState(threadId).catch(() => null),
  ])
  applySnapshot(threadId, snapshot, { force: Boolean(options.force) })
  if (state) applyRuntimeState(threadId, state)
  return snapshot
}

function ensureSubscription(threadId) {
  if (!threadId || agentSubscriptions.has(threadId)) return
  const unsubscribe = subscribeAgentChannel(threadId, {
    onEvent: (data) => handleAgentEvent(threadId, data),
    onGap: async () => {
      try {
        await refreshSnapshotIntoThread(threadId, { force: false })
        void loadArtifactsForThread(threadId, { force: true })
      } catch (error) {
        updateThread(threadId, (thread) => ({
          ...thread,
          error: { code: error?.code || 'snapshot_failed', message: error?.message || '' },
        }))
      }
    },
    onResync: async () => {
      try {
        await refreshSnapshotIntoThread(threadId, { force: false })
        void loadArtifactsForThread(threadId, { force: true })
      } catch (error) {
        updateThread(threadId, (thread) => ({
          ...thread,
          error: { code: error?.code || 'snapshot_failed', message: error?.message || '' },
        }))
      }
    },
    onStatus: (status) => {
      updateThread(threadId, (thread) => ({ ...thread, connectionStatus: status }))
    },
  })
  agentSubscriptions.set(threadId, unsubscribe)
}

function removeSubscription(threadId) {
  const unsubscribe = agentSubscriptions.get(threadId)
  if (unsubscribe) {
    agentSubscriptions.delete(threadId)
    try {
      unsubscribe()
    } catch {
      // ignore
    }
  }
}

function removeOptimisticMessage(threadId, optimisticKey) {
  updateThread(threadId, (thread) => {
    const messages = thread.sessionState.messages
    let index = -1
    for (let i = messages.length - 1; i >= 0; i -= 1) {
      const message = messages[i]
      if (message?.role === 'user' && userMessageKey(message) === optimisticKey) {
        index = i
        break
      }
    }
    if (index < 0) {
      return { ...thread, pendingPromptKey: null, isSending: false }
    }
    const nextMessages = [...messages.slice(0, index), ...messages.slice(index + 1)]
    const sessionState = sessionStateReducer(thread.sessionState, {
      type: 'messages/update',
      update: nextMessages,
    })
    return { ...thread, sessionState, pendingPromptKey: null, isSending: false }
  })
}

function clearThreadQueue(threadId, recall) {
  updateThread(threadId, (thread) => {
    const messages = removeOptimisticQueueMessages(
      thread.sessionState.messages,
      recall?.texts || [],
    )
    let sessionState = thread.sessionState
    if (messages !== thread.sessionState.messages) {
      sessionState = sessionStateReducer(thread.sessionState, {
        type: 'messages/update',
        update: messages,
      })
    }
    const pendingStillPresent = Boolean(
      thread.pendingPromptKey
      && messages.some((message) => (
        message?.role === 'user'
        && userMessageKey(message) === thread.pendingPromptKey
      )),
    )
    return {
      ...thread,
      queued: emptyQueuedState(),
      sessionState,
      pendingPromptKey: pendingStillPresent ? thread.pendingPromptKey : null,
    }
  })
}

function setOptimisticAttachments(threadId, optimisticKey, attachments) {
  if (!Array.isArray(attachments) || attachments.length === 0) return
  updateThread(threadId, (thread) => {
    const messages = thread.sessionState.messages
    for (let i = messages.length - 1; i >= 0; i -= 1) {
      const message = messages[i]
      if (message?.role !== 'user' || userMessageKey(message) !== optimisticKey) continue
      if (message.attachments?.length === attachments.length) return thread
      const nextMessages = [...messages]
      nextMessages[i] = { ...message, attachments }
      const sessionState = sessionStateReducer(thread.sessionState, {
        type: 'messages/update',
        update: nextMessages,
      })
      return { ...thread, sessionState }
    }
    return thread
  })
}

function fileToBase64(file) {
  return new Promise((resolve, reject) => {
    if (typeof FileReader === 'undefined') {
      reject(new Error('FileReader is not available'))
      return
    }
    const reader = new FileReader()
    reader.onload = () => {
      const result = String(reader.result || '')
      const comma = result.indexOf(',')
      resolve(comma >= 0 ? result.slice(comma + 1) : result)
    }
    reader.onerror = () => reject(reader.error || new Error('Failed to read file'))
    reader.readAsDataURL(file)
  })
}

async function readPromptImages(attachments) {
  if (!Array.isArray(attachments)) return []
  const images = []
  for (const attachment of attachments) {
    const file = attachment?.file
    if (!file || !String(file.type || '').startsWith('image/')) continue
    const data = await fileToBase64(file)
    images.push({ data, mimeType: file.type || 'image/png' })
  }
  return images
}

function handleAgentEvent(threadId, rawEvent) {
  const event = toClientAgentEvent(rawEvent)
  if (!event) return
  invalidateSessionView(threadId)
  switch (event.type) {
    case 'connected':
      applyRuntimeState(threadId, event)
      updateThread(threadId, (thread) => ({
        ...thread,
        connectionStatus: 'open',
      }))
      break

    case 'snapshot_required':
      void refreshSnapshotIntoThread(threadId, { force: false }).catch(() => {})
      break

    case 'agent_start':
      updateThread(threadId, (thread) => ({
        ...thread,
        isRunning: true,
        startedAt: thread.startedAt || Date.now(),
        lastAbortAt: null,
        lastRunAborted: false,
        error: null,
        retry: null,
      }))
      dispatchSession(threadId, {
        type: 'run/started',
        phase: { kind: 'waiting_model' },
      })
      rememberStreamingState(threadId)
      break

    case 'message_start': {
      const role = event.message?.role
      if (role === 'assistant') {
        if (event.message && typeof event.message === 'object') {
          dispatchStream(threadId, { type: 'snapshot', message: event.message })
        } else {
          dispatchStream(threadId, { type: 'start' })
        }
        updateThread(threadId, (thread) => ({
          ...thread,
          isRunning: true,
          startedAt: thread.startedAt || Date.now(),
          retry: null,
        }))
        rememberStreamingState(threadId)
      }
      break
    }

    case 'message_update': {
      const assistantEvent = event.assistantMessageEvent
      if (!assistantEvent) break
      dispatchStream(threadId, { type: 'delta', event: assistantEvent })
      updateThread(threadId, (thread) => ({
        ...thread,
        isRunning: true,
        startedAt: thread.startedAt || Date.now(),
      }))
      rememberStreamingState(threadId)
      break
    }

    case 'message_end': {
      const message = event.message
      if (!message || typeof message !== 'object') break
      if (message.role === 'assistant') {
        dispatchSession(threadId, { type: 'messages/append', message })
        dispatchStream(threadId, { type: 'reset' })
        streamingCache.delete(threadId)
        updateThread(threadId, (thread) => (
          thread.retry ? { ...thread, retry: null } : thread
        ))
        void refreshRuntimeState(threadId)
      } else if (message.role === 'toolResult' || message.toolCallId) {
        dispatchSession(threadId, { type: 'messages/append', message })
      } else if (message.role === 'user') {
        const hasContent = typeof message.content === 'string'
          ? message.content.trim().length > 0
          : Array.isArray(message.content) && message.content.length > 0
        if (hasContent) {
          const delivered = {
            ...message,
            timestamp: message.timestamp ?? Date.now(),
          }
          const deliveredKey = userMessageKey(delivered)
          updateThread(threadId, (thread) => {
            const pendingMatches = Boolean(
              thread.pendingPromptKey && thread.pendingPromptKey === deliveredKey,
            )
            const sessionState = sessionStateReducer(thread.sessionState, {
              type: 'messages/deliverUser',
              optimisticKey: thread.pendingPromptKey,
              delivered,
            })
            return {
              ...thread,
              sessionState,
              pendingPromptKey: pendingMatches ? null : thread.pendingPromptKey,
            }
          })
        }
      } else if (message.role === 'custom') {
        if (message.display !== false) {
          dispatchSession(threadId, { type: 'messages/append', message })
        }
      } else if (message.role === 'bashExecution') {
        dispatchSession(threadId, { type: 'messages/append', message })
      } else if (message.role && message.role !== 'system') {
        dispatchSession(threadId, { type: 'messages/append', message })
      }
      break
    }

    case 'tool_execution_start':
      dispatchSession(threadId, {
        type: 'toolExecution/start',
        id: event.toolCallId,
        name: event.toolName,
      })
      updateThread(threadId, (thread) => ({
        ...thread,
        isRunning: true,
        startedAt: thread.startedAt || Date.now(),
      }))
      rememberStreamingState(threadId)
      break

    case 'tool_execution_update':
      dispatchSession(threadId, {
        type: 'toolExecution/update',
        id: event.toolCallId,
        name: event.toolName,
        result: event.partialResult,
        progress: event.partialResult?.details?.progress,
      })
      rememberStreamingState(threadId)
      break

    case 'tool_execution_end':
      dispatchSession(threadId, {
        type: 'toolExecution/end',
        id: event.toolCallId,
        name: event.toolName,
        isError: event.isError,
        durationMs: event.durationMs,
      })
      rememberStreamingState(threadId)
      break

    case 'queue_update':
      updateThread(threadId, (thread) => ({
        ...thread,
        queued: mergeQueueState(thread.queued, event),
      }))
      break

    case 'process_update':
    case 'process_end':
      dispatchSession(threadId, {
        type: event.type === 'process_end' ? 'process/end' : 'process/update',
        process: event.process,
        timestamp: Date.now(),
      })
      break

    case 'session_info_changed':
      if (typeof event.name === 'string' && event.name.trim()) {
        updateThread(threadId, (thread) => ({ ...thread, title: event.name.trim() }))
      }
      break

    case 'compaction_start':
      dispatchSession(threadId, { type: 'compaction/start' })
      break

    case 'compaction_end':
      dispatchSession(threadId, {
        type: 'compaction/finish',
        aborted: event.aborted === true,
        error: event.errorMessage || null,
        result: event.result ?? null,
      })
      void refreshRuntimeState(threadId)
      break

    case 'retry_scheduled':
      updateThread(threadId, (thread) => ({
        ...thread,
        retry: {
          attempt: event.attempt ?? 1,
          maxRetries: event.maxRetries ?? null,
          delayMs: event.delayMs ?? null,
          errorMessage: event.errorMessage || '',
        },
      }))
      break

    case 'turn_checkpoint': {
      updateThread(threadId, (thread) => {
        const checkpoint = {
          afterEntryId: event.afterEntryId,
          oid: event.oid,
          parent: event.parent,
          turn: event.turn,
          message: event.message,
          createdAt: event.createdAt,
          ...(Array.isArray(event.files) ? { files: event.files } : {}),
        }
        const nextCheckpoints = [
          ...thread.turnCheckpoints.filter((item) => (
            item.oid !== checkpoint.oid
            && !(checkpoint.afterEntryId && item.afterEntryId === checkpoint.afterEntryId)
          )),
          checkpoint,
        ].sort((a, b) => (a.turn ?? 0) - (b.turn ?? 0) || String(a.createdAt || '').localeCompare(String(b.createdAt || '')))
        let sessionState = thread.sessionState
        const messages = sessionState.messages
        for (let i = messages.length - 1; i >= 0; i -= 1) {
          if (messages[i]?.role !== 'assistant') continue
          if (messages[i].entryId) break
          const updated = [...messages]
          updated[i] = { ...messages[i], entryId: checkpoint.afterEntryId }
          sessionState = sessionStateReducer(sessionState, {
            type: 'messages/update',
            update: updated,
          })
          break
        }
        return {
          ...thread,
          turnCheckpoints: nextCheckpoints,
          sessionState,
        }
      })
      scheduleArtifactsRefresh(threadId, 300)
      break
    }

    case 'error':
      updateThread(threadId, (thread) => ({
        ...thread,
        error: {
          code: event.code || 'agent_error',
          message: event.message || translate('chat.errorStream'),
          retryable: Boolean(event.retryable),
          source: event.source || null,
        },
      }))
      break

    case 'agent_end':
      dispatchSession(threadId, { type: 'run/settled' })
      streamingCache.delete(threadId)
      updateThread(threadId, (thread) => ({
        ...thread,
        isRunning: false,
        isSending: false,
        startedAt: null,
        lastFinishedAt: Date.now(),
        lastRunAborted: event.aborted === true || Boolean(thread.lastAbortAt),
        retry: null,
        queued: emptyQueuedState(),
        streamingState: INITIAL_STREAMING_STATE,
      }))
      void refreshRuntimeState(threadId)
      scheduleArtifactsRefresh(threadId, 800)
      break

    default:
      break
  }
}

export const useThreadStore = create((set, get) => ({
  threads: {},

  getThread: (threadId) => get().threads[threadId] || null,

  initThread: (threadId) => {
    if (!threadId) return
    const existing = get().threads[threadId]
    const prevController = initControllers.get(threadId)
    if (prevController) prevController.abort()
    const controller = new AbortController()
    initControllers.set(threadId, controller)
    const hasLoadedContent = Boolean(
      existing?.initialized && existing.sessionState?.messages?.length > 0,
    )
    if (!hasLoadedContent) {
      const cached = sessionViewCache.get(threadId)
      if (cached) {
        applySnapshot(threadId, cached, { force: true, fromCache: true })
      }
    }
    restoreStreamingState(threadId)
    const isFirstLoad = !get().threads[threadId]?.initialized
    if (isFirstLoad) {
      updateThread(threadId, (thread) => ({ ...thread, isLoading: true }))
    }
    ;(async () => {
      try {
        const [snapshot, state] = await Promise.all([
          getSession(threadId, {
            tail: 50,
            deferThinking: true,
            deferMedia: true,
          }),
          getAgentState(threadId).catch(() => null),
        ])
        if (controller.signal.aborted) return
        const latestThread = get().threads[threadId]
        applySnapshot(threadId, snapshot, {
          force: !latestThread?.snapshotRevision,
        })
        if (state) applyRuntimeState(threadId, state)
        ensureSubscription(threadId)
        void loadArtifactsForThread(threadId)
      } catch (error) {
        if (controller.signal.aborted) return
        if (error?.status === 404 || error?.code === 'session_not_found') {
          updateThread(threadId, (thread) => ({
            ...thread,
            isLoading: false,
            initialized: true,
            error: { code: 'session_not_found', message: error.message || translate('chat.errorSessionNotFound') },
          }))
          return
        }
        updateThread(threadId, (thread) => ({
          ...thread,
          isLoading: false,
          initialized: true,
          error: { code: error?.code || 'load_failed', message: error?.message || translate('chat.errorStream') },
        }))
      } finally {
        if (initControllers.get(threadId) === controller) initControllers.delete(threadId)
      }
    })()
  },

  abortThread: (threadId) => {
    const controller = initControllers.get(threadId)
    if (controller) controller.abort()
    initControllers.delete(threadId)
    removeSubscription(threadId)
  },

  clearThread: (threadId) => {
    const controller = initControllers.get(threadId)
    if (controller) controller.abort()
    initControllers.delete(threadId)
    removeSubscription(threadId)
    invalidateSessionView(threadId)
    streamingCache.delete(threadId)
    const timer = artifactTimers.get(threadId)
    if (timer) {
      clearTimeout(timer)
      artifactTimers.delete(threadId)
    }
    set((state) => {
      if (!(threadId in state.threads)) return state
      const { [threadId]: _removed, ...rest } = state.threads
      return { threads: rest }
    })
  },

  clearDraft: () => {
    get().clearThread(DRAFT_THREAD_KEY)
  },

  setThreadMessages: (threadId, messages) => {
    dispatchSession(threadId, { type: 'messages/update', update: messages })
  },

  setThreadPatch: (threadId, patch) => {
    updateThread(threadId, (thread) => ({
      ...thread,
      ...(typeof patch === 'function' ? patch(thread) : patch),
    }))
  },

  loadEarlier: async (threadId) => {
    const thread = get().threads[threadId]
    if (!thread || thread.loadingMore || !thread.hasMore || !thread.oldestEntryId) return null
    updateThread(threadId, (current) => ({ ...current, loadingMore: true }))
    try {
      const snapshot = await getSession(threadId, {
        tail: 50,
        before: thread.oldestEntryId,
        deferThinking: true,
        deferMedia: true,
      })
      applySnapshot(threadId, snapshot, { prepend: true })
      return snapshot
    } catch (error) {
      updateThread(threadId, (current) => ({
        ...current,
        loadingMore: false,
        error: { code: error?.code || 'load_more_failed', message: error?.message || translate('chat.errorStream') },
      }))
      throw error
    }
  },

  loadArtifacts: async (threadId, options = {}) => {
    return loadArtifactsForThread(threadId, options)
  },

  renameThread: async (threadId, name) => {
    const result = await renameSession(threadId, name)
    updateThread(threadId, (thread) => ({ ...thread, title: result?.name || name }))
    return result
  },

  forkThread: async (threadId, options = {}) => {
    if (!threadId) throw new Error('sessionId is required')
    return forkSession(threadId, {
      mode: options.mode || 'branch',
      ...(options.entryId ? { entryId: options.entryId } : {}),
      ...(options.title ? { title: options.title } : {}),
      ...(options.cwd ? { cwd: options.cwd } : {}),
    })
  },

  switchLeaf: async (threadId, leafId) => {
    if (!threadId) throw new Error('sessionId is required')
    if (!leafId) throw new Error('leafId is required')
    const thread = get().threads[threadId]
    if (thread?.isRunning) {
      const error = new Error(translate('chat.branch.busy'))
      error.code = 'session_busy'
      error.status = 409
      throw error
    }
    const result = await setSessionLeaf(threadId, leafId)
    await refreshSnapshotIntoThread(threadId, { force: true })
    void loadArtifactsForThread(threadId, { force: true })
    return result
  },

  setSessionName: async (threadId, name) => {
    const title = String(name ?? '').trim()
    if (!title) throw new Error('name is required')
    const result = await sendAgentCommand(threadId, {
      type: 'setSessionName',
      name: title,
    })
    updateThread(threadId, (thread) => ({
      ...thread,
      title: result?.data?.name || title,
      error: null,
    }))
    return result
  },

  deleteThreadSession: async (threadId) => {
    const result = await deleteSession(threadId)
    get().clearThread(threadId)
    return result
  },

  setModel: async (threadId, llmModelId) => {
    const result = await sendAgentCommand(threadId, {
      type: 'setModel',
      llm_model_id: llmModelId,
    })
    const model = normalizeSessionModel(result?.data?.model)
    const fallback = result?.data?.modelFallback === true || model?.fallback === true
    updateThread(threadId, (thread) => ({
      ...thread,
      llmModelId,
      sessionModel: model || thread.sessionModel,
      modelFallback: fallback,
      effectiveModelId: model?.modelId || thread.effectiveModelId,
      effectiveModelName: model?.name || thread.effectiveModelName,
      error: null,
    }))
    void refreshRuntimeState(threadId)
    return result
  },

  setThinkingLevel: async (threadId, thinkingLevel) => {
    const result = await sendAgentCommand(threadId, {
      type: 'setThinkingLevel',
      thinking_level: thinkingLevel,
    })
    updateThread(threadId, (thread) => ({
      ...thread,
      thinkingLevel: result?.data?.thinking_level || thinkingLevel,
      error: null,
    }))
    return result
  },

  setTools: async (threadId, toolNames, preset) => {
    const result = await sendAgentCommand(threadId, {
      type: 'setTools',
      tool_names: Array.isArray(toolNames) ? toolNames : [],
      ...(preset ? { preset } : {}),
    })
    const data = result?.data || {}
    const active = Array.isArray(data.active)
      ? data.active
      : (Array.isArray(data.tools) ? data.tools : (Array.isArray(toolNames) ? toolNames : []))
    updateThread(threadId, (thread) => ({
      ...thread,
      toolSelection: {
        preset: data.preset ?? preset ?? thread.toolSelection?.preset ?? null,
        tools: active,
      },
      error: null,
    }))
    void refreshRuntimeState(threadId)
    return result
  },

  abortCompaction: async (threadId) => {
    const result = await sendAgentCommand(threadId, { type: 'abortCompaction' })
    void refreshRuntimeState(threadId)
    return result
  },

  refreshThreadState: async (threadId) => refreshRuntimeState(threadId),

  setBackend: async (threadId, backend) => {
    if (!threadId) throw new Error('sessionId is required')
    const next = String(backend ?? '').trim()
    if (!next) throw new Error('backend is required')
    const current = get().threads[threadId]
    if (current?.isRunning || current?.isCompacting || current?.sessionState?.isCompacting) {
      const error = new Error(translate('chat.backend.busy'))
      error.code = 'session_busy'
      error.status = 409
      throw error
    }
    const result = await sendAgentCommand(threadId, {
      type: 'setBackend',
      backend: next,
    })
    const selected = result?.data?.backend || next
    updateThread(threadId, (thread) => ({
      ...thread,
      backend: selected,
      error: null,
    }))
    try {
      await refreshSnapshotIntoThread(threadId, { force: false })
    } catch {
      await refreshRuntimeState(threadId)
    }
    return result
  },

  abort: async (threadId) => {
    if (threadId) {
      updateThread(threadId, (thread) => ({
        ...thread,
        lastAbortAt: Date.now(),
        lastRunAborted: true,
      }))
    }
    try {
      const response = await sendAgentCommand(threadId, { type: 'abort' })
      const data = response?.data && typeof response.data === 'object'
        ? response.data
        : response
      if (data?.aborted) {
        clearThreadQueue(threadId, normalizeClearQueueResponse(data))
      }
      return response
    } catch (error) {
      if (threadId) {
        updateThread(threadId, (thread) => ({
          ...thread,
          lastAbortAt: null,
          lastRunAborted: false,
        }))
      }
      throw error
    }
  },

  compact: async (threadId, customInstructions) => {
    return sendAgentCommand(threadId, {
      type: 'compact',
      ...(customInstructions ? { customInstructions } : {}),
    })
  },

  setAutoCompaction: async (threadId, enabled) => {
    const result = await sendAgentCommand(threadId, {
      type: 'setAutoCompaction',
      enabled: Boolean(enabled),
    })
    const next = typeof result?.data?.enabled === 'boolean'
      ? result.data.enabled
      : Boolean(enabled)
    updateThread(threadId, (thread) => ({
      ...thread,
      autoCompaction: next,
      error: null,
    }))
    return result
  },

  clearQueue: async (threadId) => {
    const response = await sendAgentCommand(threadId, { type: 'clearQueue' })
    const recall = normalizeClearQueueResponse(response)
    clearThreadQueue(threadId, recall)
    return recall
  },

  recallQueued: async (threadId, options = {}) => {
    const recall = await get().clearQueue(threadId)
    if (recall.text && typeof options.onRecall === 'function') {
      options.onRecall(recall.text, recall)
    }
    return recall
  },

  sendMessage: async (threadKey, options = {}) => {
    const {
      text,
      attachments = [],
      modelId = null,
      cwd = null,
      thinkingLevel = null,
      backend = null,
      projectId = null,
      projectName = null,
      streamingBehavior,
      inferenceReady,
      onThreadCreated,
      onClearAttach,
      onFillToInput,
      reuseUserMessage = false,
    } = options
    const sendCommand = options.sendAgentCommand || options.sendCommand || sendAgentCommand
    const fetchAgentState = options.getAgentState || options.fetchAgentState || getAgentState
    const fetchSessionSnapshot = options.getSession || options.fetchSession || getSession
    const createSessionFn = options.createSession || createSession
    const uploadFiles = options.uploadSessionFiles || uploadSessionFiles
    const deleteSessionFn = options.deleteSession || deleteSession
    const waitForSubscriptionFn = options.waitForSubscription || waitForSubscription
    const sendTimeoutMs = Number.isFinite(options.sendTimeoutMs)
      ? Math.max(0, options.sendTimeoutMs)
      : (Number.isFinite(options.timeoutMs) ? Math.max(0, options.timeoutMs) : 30000)
    const recoveryTimeoutMs = Number.isFinite(options.recoveryTimeoutMs)
      ? Math.max(0, options.recoveryTimeoutMs)
      : 10000
    const recoveryAttempts = Number.isFinite(options.recoveryAttempts)
      ? Math.max(1, options.recoveryAttempts)
      : 2
    const recoveryDelayMs = Number.isFinite(options.recoveryDelayMs)
      ? Math.max(0, options.recoveryDelayMs)
      : 150
    const trimmedText = String(text ?? '')
    if (!trimmedText.trim() && attachments.length === 0) return { ok: false }
    const isDraft = !threadKey || threadKey === DRAFT_THREAD_KEY
    const targetKey = isDraft ? DRAFT_THREAD_KEY : threadKey

    if (!inferenceReady && !modelId) {
      try {
        const health = await getInferenceHealth()
        if (!health?.is_ready && !health?.ready) {
          updateThread(targetKey, (thread) => ({
            ...thread,
            error: { code: 'inference_not_ready', message: translate('chat.errorInference') },
          }))
          return { ok: false }
        }
      } catch {
        // Model catalog may still be reachable; let the prompt surface errors.
      }
    }

    const optimistic = buildOptimisticUserMessage({
      text: trimmedText,
      attachments,
      timestamp: Date.now(),
    })
    const optimisticKey = userMessageKey(optimistic)

    const threadBefore = get().threads[targetKey] || createDefaultThread(targetKey)
    const baselineCount = countMatchingUserMessages(threadBefore.sessionState.messages, {
      key: optimisticKey,
      text: trimmedText,
    })
    const reusedMessage = reuseUserMessage
      ? findLastMatchingUserMessage(threadBefore.sessionState.messages, {
        key: optimisticKey,
        text: trimmedText,
      })
      : null
    const reusedExisting = Boolean(reusedMessage)
    const optimisticState = reusedExisting
      ? threadBefore.sessionState
      : sessionStateReducer(threadBefore.sessionState, {
        type: 'messages/append',
        message: optimistic,
      })
    invalidateSessionView(targetKey)
    updateThread(targetKey, (thread) => ({
      ...thread,
      sessionState: optimisticState,
      pendingPromptKey: optimisticKey,
      isSending: true,
      error: null,
      ...(isDraft ? { cwd: cwd || thread.cwd, projectId: projectId ?? thread.projectId, projectName: projectName ?? thread.projectName } : {}),
    }))

    const clearOptimistic = (id) => {
      if (reusedExisting) {
        updateThread(id, (thread) => ({
          ...thread,
          pendingPromptKey: thread.pendingPromptKey === optimisticKey ? null : thread.pendingPromptKey,
          isSending: false,
        }))
        return
      }
      removeOptimisticMessage(id, optimisticKey)
      updateThread(id, (thread) => ({
        ...thread,
        pendingPromptKey: thread.pendingPromptKey === optimisticKey ? null : thread.pendingPromptKey,
        isSending: false,
      }))
    }

    const rollbackDraft = (error) => {
      clearOptimistic(DRAFT_THREAD_KEY)
      updateThread(DRAFT_THREAD_KEY, (thread) => ({
        ...thread,
        isSending: false,
        pendingPromptKey: thread.pendingPromptKey === optimisticKey ? null : thread.pendingPromptKey,
        error: {
          code: error?.code || 'prompt_rejected',
          message: error?.message || translate('chat.errorSend'),
        },
      }))
      onFillToInput?.(trimmedText)
    }

    let sessionId = isDraft ? null : targetKey
    let createdNew = false
    let created = null

    try {
      if (isDraft) {
        const payload = buildCreateSessionPayload({
          cwd,
          modelId,
          backend,
          thinkingLevel,
          type: 'ensure_session',
        })
        created = await createSessionFn(payload)
        sessionId = created?.sessionId || created?.session_id
        if (!sessionId) throw new Error(translate('chat.errorCreateThread'))
        createdNew = true
      }

      let uploaded = []
      if (attachments.length > 0) {
        try {
          uploaded = await uploadFiles(sessionId, attachments)
        } catch (error) {
          if (createdNew) {
            try {
              await deleteSessionFn(sessionId)
            } catch {
              // best-effort cleanup
            }
          }
          if (isDraft) rollbackDraft(error)
          else {
            clearOptimistic(sessionId)
            updateThread(sessionId, (thread) => ({
              ...thread,
              error: { code: error?.code || 'upload_failed', message: error?.message || translate('chat.errorUpload', { name: attachments.map((item) => item.name || item.file?.name).filter(Boolean).join(', ') }) },
            }))
            onFillToInput?.(trimmedText)
          }
          return { ok: false, error }
        }
      }

      const uploadedMessageAttachments = uploadedToMessageAttachments(sessionId, uploaded)
      if (uploadedMessageAttachments.length > 0) {
        setOptimisticAttachments(targetKey, optimisticKey, uploadedMessageAttachments)
      }

      let images = []
      try {
        images = await readPromptImages(attachments)
      } catch (error) {
        if (createdNew) {
          try {
            await deleteSessionFn(sessionId)
          } catch {
            // ignore
          }
        }
        if (isDraft) rollbackDraft(error)
        else {
          clearOptimistic(sessionId)
          updateThread(sessionId, (thread) => ({
            ...thread,
            error: { code: 'attachment_read_failed', message: error?.message || translate('chat.errorUpload', { name: '' }) },
          }))
          onFillToInput?.(trimmedText)
        }
        return { ok: false, error }
      }

      let createdThread = null
      if (isDraft) {
        const draftNow = get().threads[DRAFT_THREAD_KEY] || threadBefore
        const base = createDefaultThread(sessionId)
        const model = normalizeSessionModel(created?.model)
        createdThread = {
          ...base,
          title: trimmedText.trim().replace(/\s+/g, ' ').slice(0, 60),
          cwd: created?.cwd || cwd || null,
          projectId: projectId ?? base.projectId,
          projectName: projectName ?? base.projectName,
          backend: created?.backend || backend || 'quickpi',
          sessionModel: model,
          llmModelId: modelId || null,
          effectiveModelId: model?.modelId || null,
          effectiveModelName: model?.name || null,
          thinkingLevel: created?.thinkingLevel || thinkingLevel || null,
          sessionState: draftNow.sessionState,
          aliases: draftNow.aliases,
          pendingPromptKey: optimisticKey,
          isSending: true,
          initialized: true,
        }
        set((state) => {
          const { [DRAFT_THREAD_KEY]: _draft, ...rest } = state.threads
          return { threads: { ...rest, [sessionId]: createdThread } }
        })
        ensureSubscription(sessionId)
      }

      ensureSubscription(sessionId)
      await waitForSubscriptionFn(`agent:${sessionId}`, 3000).catch(() => false)
      const currentThread = get().threads[sessionId] || createDefaultThread(sessionId)
      const command = buildPromptCommand({
        text: trimmedText,
        images,
        attachments: uploadedToPromptAttachments(uploaded),
        streamingBehavior: resolveStreamingBehavior({
          requested: streamingBehavior,
          isRunning: currentThread.isRunning,
        }),
      })
      const sentAt = Date.now()

      const notifyCreated = () => {
        if (!createdNew) return
        const resultThread = createResultToThread(created, {
          text: trimmedText,
          cwd,
          projectId,
          projectName,
        })
        const threadForList = resultThread
          ? {
            ...resultThread,
            title: resultThread.title || get().threads[sessionId]?.title || '',
            cwd: get().threads[sessionId]?.cwd || resultThread.cwd,
          }
          : null
        if (threadForList) onThreadCreated?.(threadForList)
      }

      const rollbackRejected = async (error) => {
        if (isDraft) {
          if (createdNew && sessionId) {
            try {
              await deleteSessionFn(sessionId)
            } catch {
              // ignore
            }
            get().clearThread(sessionId)
            rollbackDraft(error)
          } else {
            rollbackDraft(error)
          }
        } else {
          clearOptimistic(sessionId)
          updateThread(sessionId, (thread) => ({
            ...thread,
            isSending: false,
            pendingPromptKey: thread.pendingPromptKey === optimisticKey ? null : thread.pendingPromptKey,
            error: {
              code: error?.code || (error?.status === 409 ? 'session_busy' : 'prompt_rejected'),
              message: error?.message || translate('chat.errorSend'),
            },
          }))
          onFillToInput?.(trimmedText)
        }
        return { ok: false, error, restoredText: trimmedText }
      }

      let response = null
      let failure = null
      let outcome = 'accepted'
      try {
        response = await withTimeout(
          Promise.resolve().then(() => sendCommand(sessionId, command)),
          sendTimeoutMs,
        )
        outcome = classifyPromptResponse(response)
      } catch (error) {
        failure = error
        outcome = classifyPromptError(error) === 'rejected' ? 'rejected' : 'uncertain'
      }

      if (outcome !== 'accepted') {
        const recovery = await recoverPromptConfirmation({
          sessionId,
          text: trimmedText,
          optimisticKey,
          baselineCount,
          sentAt,
          getState: typeof fetchAgentState === 'function' ? fetchAgentState : undefined,
          getSession: typeof fetchSessionSnapshot === 'function' ? fetchSessionSnapshot : undefined,
          timeoutMs: recoveryTimeoutMs,
          attempts: outcome === 'rejected' ? 1 : recoveryAttempts,
          delayMs: recoveryDelayMs,
        })
        if (recovery.confirmed) {
          updateThread(sessionId, (thread) => {
            const endedDuringSend = Boolean(thread.lastFinishedAt && thread.lastFinishedAt >= sentAt)
            return {
              ...thread,
              isSending: false,
              error: null,
              isRunning: endedDuringSend ? thread.isRunning : true,
              startedAt: endedDuringSend ? thread.startedAt : (thread.startedAt || sentAt),
            }
          })
          onClearAttach?.()
          notifyCreated()
          return { ok: true, sessionId, recovered: true }
        }
        let rollbackError = failure
        if (!rollbackError || rollbackError.code === 'prompt_timeout') {
          rollbackError = Object.assign(
            new Error(translate('chat.errorPromptNotConfirmed')),
            { code: outcome === 'rejected' ? 'prompt_rejected' : 'prompt_timeout' },
          )
          if (failure) rollbackError.cause = failure
        }
        return await rollbackRejected(rollbackError)
      }

      updateThread(sessionId, (thread) => {
        const endedDuringSend = Boolean(thread.lastFinishedAt && thread.lastFinishedAt >= sentAt)
        return {
          ...thread,
          isSending: false,
          error: null,
          isRunning: endedDuringSend ? thread.isRunning : true,
          startedAt: endedDuringSend ? thread.startedAt : (thread.startedAt || sentAt),
        }
      })
      onClearAttach?.()
      notifyCreated()
      void response
      return { ok: true, sessionId }
    } catch (error) {
      if (isDraft) {
        if (createdNew && sessionId) {
          try {
            await deleteSessionFn(sessionId)
          } catch {
            // ignore
          }
          get().clearThread(sessionId)
          rollbackDraft(error)
        } else {
          rollbackDraft(error)
        }
      } else {
        clearOptimistic(sessionId)
        updateThread(sessionId, (thread) => ({
          ...thread,
          isSending: false,
          pendingPromptKey: thread.pendingPromptKey === optimisticKey ? null : thread.pendingPromptKey,
          error: {
            code: error?.code || (error?.status === 409 ? 'session_busy' : 'prompt_rejected'),
            message: error?.message || translate('chat.errorSend'),
          },
        }))
        onFillToInput?.(trimmedText)
      }
      return { ok: false, error, restoredText: trimmedText }
    }
  },
}))

/** 只订阅 isRunning 状态的便捷 hook */
export const useThreadIsRunning = (threadId) =>
  useThreadStore((s) => s.threads[threadId]?.isRunning ?? false)

/** 只订阅 isLoading 状态的便捷 hook */
export const useThreadIsLoading = (threadId) =>
  useThreadStore((s) => s.threads[threadId]?.isLoading ?? false)

export { createDefaultThread }
