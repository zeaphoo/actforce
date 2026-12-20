import { create } from 'zustand'
import {
  createSession,
  deleteSession,
  getInferenceHealth,
  getSession,
  getSessionArtifacts,
  renameSession,
  sendAgentCommand,
  uploadSessionFiles,
} from './api'
import {
  INITIAL_SESSION_STATE,
  createInitialSessionState,
  sessionStateReducer,
  userMessageKey,
} from './agent/session-state.js'
import { INITIAL_STREAMING_STATE, streamReducer } from './agent/streaming-message.js'
import { toClientAgentEvent } from './agent/wire.js'
import { carryMessageKeys } from './agent/message-keys.js'
import { subscribeAgentChannel } from './agent/connection.js'
import {
  DRAFT_THREAD_KEY,
  buildCreateSessionPayload,
  buildOptimisticUserMessage,
  buildPromptCommand,
  createResultToThread,
  isNewerSnapshotRevision,
  uploadedToMessageAttachments,
  uploadedToPromptAttachments,
} from './agent/session-client.js'
import { translate } from './i18n'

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
    backend: 'quickpi',
    thinkingLevel: null,
    toolSelection: null,
    sessionState: createInitialSessionState(),
    streamingState: INITIAL_STREAMING_STATE,
    aliases: new Map(),
    isLoading: false,
    initialized: false,
    isRunning: false,
    isSending: false,
    startedAt: null,
    lastFinishedAt: null,
    hasMore: false,
    oldestEntryId: null,
    loadingMore: false,
    snapshotRevision: null,
    leafId: null,
    turnCheckpoints: [],
    queued: { steering: [], followUp: [] },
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
    return
  }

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
    }
    const model = info.model || context.model || thread.sessionModel || null
    const sameModel = thread.sessionModel
      && model
      && thread.sessionModel.provider === model.provider
      && thread.sessionModel.modelId === model.modelId
    const running = info.running !== undefined ? Boolean(info.running) : thread.isRunning
    return {
      ...thread,
      info,
      title: info.name || thread.title || info.firstMessage || '',
      cwd: info.cwd || thread.cwd || null,
      projectId: info.projectId ?? thread.projectId ?? null,
      projectName: info.projectName ?? thread.projectName ?? null,
      backend: info.backend || thread.backend || 'quickpi',
      sessionModel: model,
      effectiveModelId: model?.modelId || thread.effectiveModelId || null,
      effectiveModelName: model?.name || thread.effectiveModelName || null,
      llmModelId: sameModel || !model ? thread.llmModelId : null,
      thinkingLevel: info.thinkingLevel ?? context.thinkingLevel ?? thread.thinkingLevel ?? null,
      toolSelection: info.toolSelection ?? thread.toolSelection ?? null,
      sessionState,
      streamingState,
      aliases,
      snapshotRevision: snapshot.snapshotRevision || thread.snapshotRevision || null,
      leafId: snapshot.leafId ?? thread.leafId ?? null,
      hasMore: Boolean(context.hasMore),
      oldestEntryId: context.oldestEntryId ?? thread.oldestEntryId ?? null,
      turnCheckpoints: Array.isArray(snapshot.turnCheckpoints)
        ? snapshot.turnCheckpoints
        : thread.turnCheckpoints,
      isRunning: running,
      isLoading: false,
      initialized: true,
      startedAt: running ? (thread.startedAt || Date.now()) : (running ? thread.startedAt : null),
      pendingPromptKey: running ? thread.pendingPromptKey : null,
      error: null,
      connectionStatus: thread.connectionStatus,
    }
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
  const snapshot = await getSession(threadId, {
    tail: 50,
    deferThinking: true,
    deferMedia: true,
  })
  applySnapshot(threadId, snapshot, { force: Boolean(options.force) })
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

function normalizeSessionModel(model) {
  if (!model || typeof model !== 'object') return null
  const provider = model.provider || model.providerId || null
  const modelId = model.modelId || model.model_id || model.id || null
  if (!provider && !modelId) return null
  return {
    provider,
    modelId,
    ...(model.name ? { name: model.name } : {}),
  }
}

function handleAgentEvent(threadId, rawEvent) {
  const event = toClientAgentEvent(rawEvent)
  if (!event) return
  switch (event.type) {
    case 'connected':
      updateThread(threadId, (thread) => ({
        ...thread,
        connectionStatus: 'open',
        ...(event.running !== undefined ? { isRunning: Boolean(event.running) } : {}),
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
        error: null,
        retry: null,
      }))
      dispatchSession(threadId, {
        type: 'run/started',
        phase: { kind: 'waiting_model' },
      })
      break

    case 'message_start': {
      const role = event.message?.role
      if (role === 'assistant') {
        dispatchStream(threadId, { type: 'start' })
        updateThread(threadId, (thread) => ({
          ...thread,
          isRunning: true,
          startedAt: thread.startedAt || Date.now(),
          retry: null,
        }))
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
      break
    }

    case 'message_end': {
      const message = event.message
      if (!message || typeof message !== 'object') break
      if (message.role === 'assistant') {
        dispatchSession(threadId, { type: 'messages/append', message })
        dispatchStream(threadId, { type: 'reset' })
      } else if (message.role === 'toolResult' || message.toolCallId) {
        dispatchSession(threadId, { type: 'messages/append', message })
      } else if (message.role === 'user') {
        const hasContent = typeof message.content === 'string'
          ? message.content.trim().length > 0
          : Array.isArray(message.content) && message.content.length > 0
        if (hasContent) {
          updateThread(threadId, (thread) => {
            const sessionState = sessionStateReducer(thread.sessionState, {
              type: 'messages/deliverUser',
              optimisticKey: thread.pendingPromptKey,
              delivered: {
                ...message,
                timestamp: message.timestamp ?? Date.now(),
              },
            })
            return { ...thread, sessionState, pendingPromptKey: null }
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
      break

    case 'tool_execution_update':
      dispatchSession(threadId, {
        type: 'toolExecution/update',
        id: event.toolCallId,
        name: event.toolName,
        result: event.partialResult,
        progress: event.partialResult?.details?.progress,
      })
      break

    case 'tool_execution_end':
      dispatchSession(threadId, {
        type: 'toolExecution/end',
        id: event.toolCallId,
        name: event.toolName,
        isError: event.isError,
        durationMs: event.durationMs,
      })
      break

    case 'queue_update':
      updateThread(threadId, (thread) => ({
        ...thread,
        queued: {
          steering: Array.isArray(event.queuedMessages?.steering)
            ? event.queuedMessages.steering
            : [],
          followUp: Array.isArray(event.queuedMessages?.followUp)
            ? event.queuedMessages.followUp
            : [],
        },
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
          files: Array.isArray(event.files) ? event.files : [],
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
      updateThread(threadId, (thread) => ({
        ...thread,
        isRunning: false,
        isSending: false,
        startedAt: null,
        lastFinishedAt: Date.now(),
        retry: null,
        queued: { steering: [], followUp: [] },
        streamingState: INITIAL_STREAMING_STATE,
      }))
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
    const isFirstLoad = !existing?.initialized
    if (isFirstLoad) {
      updateThread(threadId, (thread) => ({ ...thread, isLoading: true }))
    }
    ;(async () => {
      try {
        const snapshot = await getSession(threadId, {
          tail: 50,
          deferThinking: true,
          deferMedia: true,
        })
        if (controller.signal.aborted) return
        applySnapshot(threadId, snapshot, { force: !existing?.snapshotRevision })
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
    updateThread(threadId, (thread) => ({
      ...thread,
      llmModelId,
      sessionModel: model || thread.sessionModel,
      effectiveModelId: model?.modelId || thread.effectiveModelId,
      effectiveModelName: model?.name || thread.effectiveModelName,
      error: null,
    }))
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
      tool_names: toolNames,
      ...(preset ? { preset } : {}),
    })
    updateThread(threadId, (thread) => ({
      ...thread,
      toolSelection: {
        preset: result?.data?.preset ?? preset ?? thread.toolSelection?.preset,
        tools: result?.data?.tools ?? toolNames,
      },
      error: null,
    }))
    return result
  },

  abort: async (threadId) => {
    return sendAgentCommand(threadId, { type: 'abort' })
  },

  compact: async (threadId, customInstructions) => {
    return sendAgentCommand(threadId, {
      type: 'compact',
      ...(customInstructions ? { customInstructions } : {}),
    })
  },

  clearQueue: async (threadId) => {
    return sendAgentCommand(threadId, { type: 'clearQueue' })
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
    } = options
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
    const optimisticState = sessionStateReducer(threadBefore.sessionState, {
      type: 'messages/append',
      message: optimistic,
    })
    updateThread(targetKey, (thread) => ({
      ...thread,
      sessionState: optimisticState,
      pendingPromptKey: optimisticKey,
      isSending: true,
      error: null,
      ...(isDraft ? { cwd: cwd || thread.cwd, projectId: projectId ?? thread.projectId, projectName: projectName ?? thread.projectName } : {}),
    }))

    const rollbackDraft = (error) => {
      removeOptimisticMessage(DRAFT_THREAD_KEY, optimisticKey)
      updateThread(DRAFT_THREAD_KEY, (thread) => ({
        ...thread,
        isSending: false,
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
        created = await createSession(payload)
        sessionId = created?.sessionId || created?.session_id
        if (!sessionId) throw new Error(translate('chat.errorCreateThread'))
        createdNew = true
      }

      let uploaded = []
      if (attachments.length > 0) {
        try {
          uploaded = await uploadSessionFiles(sessionId, attachments)
        } catch (error) {
          if (createdNew) {
            try {
              await deleteSession(sessionId)
            } catch {
              // best-effort cleanup
            }
          }
          if (isDraft) rollbackDraft(error)
          else {
            removeOptimisticMessage(sessionId, optimisticKey)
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
            await deleteSession(sessionId)
          } catch {
            // ignore
          }
        }
        if (isDraft) rollbackDraft(error)
        else {
          removeOptimisticMessage(sessionId, optimisticKey)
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
      const currentThread = get().threads[sessionId] || createDefaultThread(sessionId)
      const command = buildPromptCommand({
        text: trimmedText,
        images,
        attachments: uploadedToPromptAttachments(uploaded),
        streamingBehavior: streamingBehavior || (currentThread.isRunning ? 'followUp' : undefined),
      })
      const sentAt = Date.now()
      const response = await sendAgentCommand(sessionId, command)

      updateThread(sessionId, (thread) => {
        const endedDuringSend = Boolean(thread.lastFinishedAt && thread.lastFinishedAt >= sentAt)
        return {
          ...thread,
          isSending: false,
          pendingPromptKey: thread.pendingPromptKey === optimisticKey ? null : thread.pendingPromptKey,
          error: null,
          isRunning: endedDuringSend ? thread.isRunning : true,
          startedAt: endedDuringSend ? thread.startedAt : (thread.startedAt || sentAt),
        }
      })
      onClearAttach?.()

      if (createdNew) {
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
      void response
      return { ok: true, sessionId }
    } catch (error) {
      if (isDraft) {
        if (createdNew && sessionId) {
          try {
            await deleteSession(sessionId)
          } catch {
            // ignore
          }
          get().clearThread(sessionId)
          rollbackDraft(error)
        } else {
          rollbackDraft(error)
        }
      } else {
        removeOptimisticMessage(sessionId, optimisticKey)
        updateThread(sessionId, (thread) => ({
          ...thread,
          isSending: false,
          error: {
            code: error?.code || (error?.status === 409 ? 'session_busy' : 'prompt_rejected'),
            message: error?.message || translate('chat.errorSend'),
          },
        }))
        onFillToInput?.(trimmedText)
      }
      return { ok: false, error }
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
