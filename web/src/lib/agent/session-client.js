/**
 * Pure helpers for the single-user session client: list mapping, snapshot
 * revision comparison, optimistic prompt construction and per-turn file lists.
 * Framework-free so node --test can cover the data-layer logic.
 */

import {
  collectCheckpointArtifacts,
  extractWrittenFileEvents,
  getFileName,
  getRelativeFilePath,
  resolveLocalFilePath,
  summarizeArtifactEvents,
} from './artifacts.js'
import { mergeSessionArtifacts } from './artifacts.js'
import {
  normalizeContextUsage,
  normalizeToolSelection,
} from './vitals.js'

export const DRAFT_THREAD_KEY = '__draft__'

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** Normalize a session/agent model descriptor across backend field names. */
export function normalizeSessionModel(model) {
  if (!isObject(model)) return null
  const provider = model.provider || model.providerId || model.provider_id || null
  const modelId = model.modelId || model.model_id || model.id || null
  if (!provider && !modelId) return null
  const fallback = model.fallback === true
    || model.modelFallback === true
    || model.fallback === 'true'
  const contextWindow = Number(model.contextWindow ?? model.context_window)
  return {
    provider,
    modelId,
    ...(model.name ? { name: model.name } : {}),
    ...(fallback ? { fallback: true } : {}),
    ...(Number.isFinite(contextWindow) && contextWindow > 0 ? { contextWindow } : {}),
  }
}

function hasQueueFields(source) {
  return isObject(source) && (
    source.queuedMessages !== undefined
    || source.parkedMessages !== undefined
    || source.queued !== undefined
    || source.steering !== undefined
    || source.followUp !== undefined
    || source.parked !== undefined
  )
}

function queueItemText(item) {
  if (typeof item === 'string') return item
  if (!isObject(item)) return ''
  if (typeof item.text === 'string') return item.text
  if (typeof item.content === 'string') return item.content
  if (Array.isArray(item.content)) {
    return item.content
      .map((block) => (isObject(block) && typeof block.text === 'string' ? block.text : ''))
      .filter(Boolean)
      .join('\n')
  }
  return ''
}

/** Normalize one queue bucket to a string array; ignores empty/unsupported values. */
export function normalizeQueueTexts(value) {
  if (typeof value === 'string') return value ? [value] : []
  if (!Array.isArray(value)) return []
  return value
    .map(queueItemText)
    .filter((text) => typeof text === 'string' && text.length > 0)
}

/** Normalize legacy `{count}` / string-array / `{steering,followUp,parked}` shapes. */
export function normalizeQueueState(value) {
  if (Array.isArray(value) || typeof value === 'string') {
    return {
      steering: [],
      followUp: normalizeQueueTexts(value),
      parked: [],
    }
  }
  if (!isObject(value)) {
    return { steering: [], followUp: [], parked: [] }
  }
  return {
    steering: normalizeQueueTexts(value.steering),
    followUp: normalizeQueueTexts(value.followUp),
    parked: normalizeQueueTexts(value.parked),
  }
}

function queueBucketSource(value) {
  if (Array.isArray(value) || typeof value === 'string') {
    return { steering: [], followUp: normalizeQueueTexts(value) }
  }
  if (!isObject(value)) return null
  const hasSteering = value.steering !== undefined
  const hasFollowUp = value.followUp !== undefined
  const hasParked = value.parked !== undefined
  if (!hasSteering && !hasFollowUp && !hasParked) return null
  return {
    steering: hasSteering ? normalizeQueueTexts(value.steering) : undefined,
    followUp: hasFollowUp ? normalizeQueueTexts(value.followUp) : undefined,
    parked: hasParked ? normalizeQueueTexts(value.parked) : undefined,
  }
}

/**
 * Merge explicit steering/followUp/parked queue arrays while staying
 * compatible with older `{count}` / string-array queue payloads.
 */
export function mergeQueueState(previous, source = {}) {
  const prev = normalizeQueueState(previous)
  const next = {
    steering: [...prev.steering],
    followUp: [...prev.followUp],
    parked: [...prev.parked],
  }
  if (!isObject(source)) return next

  const nestedRaw = source.queuedMessages !== undefined
    ? source.queuedMessages
    : source.queued
  const nested = queueBucketSource(nestedRaw)
  const direct = {
    steering: source.steering !== undefined ? normalizeQueueTexts(source.steering) : undefined,
    followUp: source.followUp !== undefined ? normalizeQueueTexts(source.followUp) : undefined,
    parked: source.parked !== undefined ? normalizeQueueTexts(source.parked) : undefined,
  }
  const legacyCount = isObject(nestedRaw) && !nested && Number.isFinite(nestedRaw.count)
    ? Math.max(0, Math.floor(nestedRaw.count))
    : null

  if (direct.steering !== undefined) next.steering = [...direct.steering]
  else if (nested?.steering !== undefined) next.steering = [...nested.steering]
  else if (legacyCount === 0) next.steering = []

  if (direct.followUp !== undefined) next.followUp = [...direct.followUp]
  else if (nested?.followUp !== undefined) next.followUp = [...nested.followUp]
  else if (legacyCount === 0) next.followUp = []

  if (direct.parked !== undefined) next.parked = [...direct.parked]
  else if (nested?.parked !== undefined) next.parked = [...nested.parked]
  // Explicit `parkedMessages` wins over nested/direct `parked` aliases.
  if (source.parkedMessages !== undefined) {
    next.parked = normalizeQueueTexts(source.parkedMessages)
  }

  return next
}

/** Normalize the `clearQueue` response into recall lists plus joinable text. */
export function normalizeClearQueueResponse(response) {
  const data = isObject(response?.data) ? response.data : (isObject(response) ? response : {})
  const nested = isObject(data.queuedMessages) ? data.queuedMessages : {}
  const steering = normalizeQueueTexts(
    data.steering !== undefined ? data.steering : nested.steering,
  )
  const followUp = normalizeQueueTexts(
    data.followUp !== undefined ? data.followUp : nested.followUp,
  )
  const parked = normalizeQueueTexts(
    data.parked !== undefined
      ? data.parked
      : (data.parkedMessages !== undefined ? data.parkedMessages : data.queued?.parked),
  )
  const texts = [...steering, ...followUp, ...parked]
  const cleared = Number.isFinite(data.cleared)
    ? Math.max(0, Math.floor(data.cleared))
    : texts.length
  return {
    steering,
    followUp,
    parked,
    cleared,
    texts,
    text: texts.join('\n\n'),
  }
}

/** Merge recalled queue text after whatever the composer already contains. */
export function mergeRecallText(current, recalled) {
  const prefix = String(current ?? '').trimEnd()
  const suffix = String(recalled ?? '').trim()
  if (!suffix) return String(current ?? '')
  if (!prefix) return suffix
  return `${prefix}\n\n${suffix}`
}

/**
 * Resolve the `streamingBehavior` sent with a prompt. Explicit valid modes win;
 * otherwise a running session defaults to `followUp`, matching the backend.
 */
export function resolveStreamingBehavior({ requested, isRunning = false } = {}) {
  if (requested === 'steer' || requested === 'followUp') return requested
  return isRunning ? 'followUp' : undefined
}

/**
 * Convert `GET /api/agent/{id}/state` or a `connected`/`queue_update` wire
 * snapshot into a thread patch. Missing fields are left untouched so older
 * backends remain compatible.
 */
export function runtimeStateToThreadPatch(state, existing = {}) {
  if (!isObject(state)) return null
  const patch = {}
  if (state.running !== undefined) patch.isRunning = Boolean(state.running)
  else if (state.isStreaming !== undefined) patch.isRunning = Boolean(state.isStreaming)
  if (state.isCompacting !== undefined) patch.isCompacting = Boolean(state.isCompacting)
  if (typeof state.autoCompaction === 'boolean') patch.autoCompaction = state.autoCompaction
  const model = normalizeSessionModel(state.model)
  if (model) {
    patch.sessionModel = model
    patch.effectiveModelId = model.modelId || existing.effectiveModelId || null
    patch.effectiveModelName = model.name || existing.effectiveModelName || null
  }
  const modelFallback = state.modelFallback === true
    || state.model?.fallback === true
    || model?.fallback === true
  if (modelFallback) patch.modelFallback = true
  else if (typeof state.modelFallback === 'boolean') patch.modelFallback = false
  const contextUsage = normalizeContextUsage(state.contextUsage)
  if (contextUsage) patch.contextUsage = contextUsage
  if (isObject(state.toolSelection)) {
    const selection = normalizeToolSelection(state.toolSelection)
    if (selection) patch.toolSelection = selection
  }
  if (typeof state.thinkingLevel === 'string') patch.thinkingLevel = state.thinkingLevel
  if (typeof state.backend === 'string' && state.backend.trim()) {
    patch.backend = state.backend.trim()
  }
  if (Array.isArray(state.activeTools)) patch.activeTools = [...state.activeTools]
  if (hasQueueFields(state)) patch.queued = mergeQueueState(existing.queued, state)
  return patch
}

/** Build the metadata patch retained from `GET /api/sessions/{id}` snapshots. */
export function snapshotToThreadPatch(snapshot, existing = {}) {
  if (!isObject(snapshot)) return null
  const prev = isObject(existing) ? existing : {}
  const context = isObject(snapshot.context) ? snapshot.context : {}
  const info = isObject(snapshot.info) ? snapshot.info : {}
  const model = normalizeSessionModel(info.model || context.model || prev.sessionModel || null)
  const contextModel = normalizeSessionModel(context.model) || model || prev.contextModel || null
  const sameModel = prev.sessionModel
    && model
    && prev.sessionModel.provider === model.provider
    && prev.sessionModel.modelId === model.modelId
  const running = info.running !== undefined ? Boolean(info.running) : prev.isRunning
  const modelFallback = model?.fallback === true
    || info.model?.fallback === true
    || info.modelFallback === true
    || prev.modelFallback === true && (!model || sameModel)
  const contextUsage = normalizeContextUsage(
    snapshot.contextUsage
      ?? snapshot.stats?.contextUsage
      ?? info.contextUsage
      ?? prev.contextUsage
      ?? null,
  )
  const toolSelectionRaw = info.toolSelection ?? prev.toolSelection ?? null
  const toolSelection = isObject(toolSelectionRaw)
    ? normalizeToolSelection(toolSelectionRaw)
    : null
  return {
    info,
    title: info.name || prev.title || info.firstMessage || '',
    cwd: info.cwd || prev.cwd || null,
    projectId: info.projectId ?? prev.projectId ?? null,
    projectName: info.projectName ?? prev.projectName ?? null,
    backend: info.backend || prev.backend || 'quickpi',
    sessionModel: model,
    modelFallback,
    effectiveModelId: model?.modelId || prev.effectiveModelId || null,
    effectiveModelName: model?.name || prev.effectiveModelName || null,
    llmModelId: sameModel || !model ? prev.llmModelId ?? null : null,
    thinkingLevel: info.thinkingLevel ?? context.thinkingLevel ?? prev.thinkingLevel ?? null,
    toolSelection,
    tree: Array.isArray(snapshot.tree) ? snapshot.tree : (Array.isArray(prev.tree) ? prev.tree : []),
    leafId: snapshot.leafId ?? prev.leafId ?? null,
    stats: isObject(snapshot.stats) ? snapshot.stats : (isObject(prev.stats) ? prev.stats : null),
    contextUsage,
    contextModel,
    contextThinkingLevel: context.thinkingLevel ?? prev.contextThinkingLevel ?? null,
    autoCompaction: typeof snapshot.autoCompaction === 'boolean'
      ? snapshot.autoCompaction
      : (typeof info.autoCompaction === 'boolean' ? info.autoCompaction : (prev.autoCompaction ?? null)),
    isCompacting: typeof snapshot.isCompacting === 'boolean'
      ? snapshot.isCompacting
      : (typeof info.isCompacting === 'boolean' ? info.isCompacting : Boolean(prev.isCompacting)),
    snapshotRevision: snapshot.snapshotRevision || prev.snapshotRevision || null,
    isRunning: running,
    ...(hasQueueFields(snapshot) ? { queued: mergeQueueState(prev.queued, snapshot) } : {}),
  }
}

function shortText(text, max = 60) {
  const value = String(text ?? '').trim().replace(/\s+/g, ' ')
  if (value.length <= max) return value
  return `${value.slice(0, max - 1)}…`
}

/** Map one `GET /api/sessions?details=1` row to the sidebar thread shape. */
export function sessionInfoToThread(session, runningIds = []) {
  if (!isObject(session)) return null
  const id = session.id !== undefined && session.id !== null ? String(session.id) : ''
  if (!id) return null
  const running = session.running === true || runningIds.includes(id)
  const title = session.name || shortText(session.firstMessage, 80) || ''
  return {
    id,
    title,
    createdAt: session.created || null,
    updatedAt: session.modified || session.created || null,
    projectId: session.projectId || null,
    projectName: session.projectName || null,
    projectRoot: session.projectRoot || null,
    cwd: session.cwd || null,
    backend: session.backend || 'quickpi',
    running,
    relation: session.relation || null,
    parentSessionId: session.parentSessionId || null,
    subagentStatus: session.subagentStatus || null,
    messageCount: session.messageCount ?? 0,
    model: session.model || null,
    thinkingLevel: session.thinkingLevel || null,
    toolSelection: session.toolSelection || null,
  }
}

export function sessionsResponseToThreads(response) {
  if (!isObject(response)) return []
  const runningIds = Array.isArray(response.runningSessionIds)
    ? response.runningSessionIds.map(String)
    : []
  const sessions = Array.isArray(response.sessions) ? response.sessions : []
  return sessions.map((session) => sessionInfoToThread(session, runningIds)).filter(Boolean)
}

/** Parse `<mtime_ms>:<entries_len>:<last_id>` snapshot revisions. */
export function parseSnapshotRevision(revision) {
  if (typeof revision !== 'string' || !revision) return null
  const first = revision.indexOf(':')
  const second = first >= 0 ? revision.indexOf(':', first + 1) : -1
  if (first < 0 || second < 0) return null
  const mtime = Number(revision.slice(0, first))
  const length = Number(revision.slice(first + 1, second))
  if (!Number.isFinite(mtime) || !Number.isFinite(length)) return null
  return { mtime, length, lastId: revision.slice(second + 1), raw: revision }
}

/**
 * True when `next` should replace `previous`. A missing local revision always
 * accepts; equal revisions do not churn the transcript; older revisions are
 * rejected (contracts §3.2).
 */
export function isNewerSnapshotRevision(previous, next) {
  if (!next) return false
  if (!previous) return true
  if (previous === next) return false
  const a = parseSnapshotRevision(previous)
  const b = parseSnapshotRevision(next)
  if (!a || !b) return next !== previous
  if (b.mtime !== a.mtime) return b.mtime > a.mtime
  if (b.length !== a.length) return b.length > a.length
  return b.lastId !== a.lastId
}

export const MAX_IMAGE_ATTACHMENTS = 10
export const MAX_IMAGE_BYTES = 10 * 1024 * 1024

function isImageFile(file) {
  return String(file?.type || file?.mime || '').toLowerCase().startsWith('image/')
}

/** Validate incoming composer files against the image count/size limits. */
export function filterIncomingFiles(existingFiles, incomingFiles, limits = {}) {
  const maxImages = Number.isFinite(limits.maxImages) ? limits.maxImages : MAX_IMAGE_ATTACHMENTS
  const maxImageBytes = Number.isFinite(limits.maxImageBytes) ? limits.maxImageBytes : MAX_IMAGE_BYTES
  const existing = Array.isArray(existingFiles) ? existingFiles : []
  const incoming = Array.isArray(incomingFiles) ? incomingFiles : []
  let imageCount = existing.filter(isImageFile).length
  const accepted = []
  const rejected = []
  for (const file of incoming) {
    if (!file) continue
    if (isImageFile(file)) {
      if (imageCount >= maxImages) {
        rejected.push({ file, reason: 'image_count', maxImages })
        continue
      }
      if (Number(file.size || 0) > maxImageBytes) {
        rejected.push({ file, reason: 'image_too_large', maxBytes: maxImageBytes })
        continue
      }
      imageCount += 1
    }
    accepted.push(file)
  }
  return { accepted, rejected }
}

/** True/false when the model declares input modalities, null when unknown. */
export function modelSupportsImageInput(model) {
  if (!isObject(model)) return null
  const rawInput = Array.isArray(model.input)
    ? model.input
    : (Array.isArray(model.input_modalities) ? model.input_modalities : null)
  if (!rawInput || rawInput.length === 0) return null
  return rawInput.some((item) => String(item || '').toLowerCase() === 'image')
}

/** Normalize composer attachments for an optimistic user message. */
export function optimisticAttachments(attachments) {
  if (!Array.isArray(attachments)) return []
  return attachments
    .map((attachment) => {
      if (!isObject(attachment)) return null
      const mime = attachment.type || attachment.mime || attachment.mimeType || null
      const name = attachment.name || attachment.file?.name || 'attachment'
      const url = attachment.url || attachment.previewUrl || null
      const kind = attachment.kind || (mime && mime.startsWith('image/') ? 'image' : 'document')
      return {
        kind,
        name,
        mime,
        type: mime,
        url,
        size: attachment.size ?? attachment.file?.size ?? null,
      }
    })
    .filter(Boolean)
}

export function buildOptimisticUserMessage({ text, attachments, timestamp = Date.now() }) {
  const normalizedAttachments = optimisticAttachments(attachments)
  return {
    role: 'user',
    content: String(text ?? ''),
    ...(normalizedAttachments.length > 0 ? { attachments: normalizedAttachments } : {}),
    timestamp,
  }
}

export function uploadedToPromptAttachments(uploaded) {
  if (!Array.isArray(uploaded)) return []
  return uploaded
    .map((item) => {
      if (!isObject(item)) return null
      const path = item.path || item.filePath || ''
      const name = item.file_name || item.fileName || item.name || getFileName(path)
      if (!path && !name) return null
      return {
        path,
        name,
        type: item.content_type || item.mime || item.type || 'application/octet-stream',
        size: item.file_size ?? item.size ?? 0,
      }
    })
    .filter(Boolean)
}

export function uploadedToMessageAttachments(sessionId, uploaded) {
  if (!Array.isArray(uploaded)) return []
  return uploaded
    .map((item) => {
      if (!isObject(item)) return null
      const path = item.path || ''
      const name = item.file_name || item.fileName || item.name || getFileName(path)
      const mime = item.content_type || item.mime || item.type || null
      const explicitUrl = item.url
      const session = item.session_id || sessionId
      const url = explicitUrl
        || (session && path ? `/api/sessions/${encodeURIComponent(session)}/files/${encodeURIComponent(path.split('/').pop())}` : null)
      if (!url && !name) return null
      return {
        kind: mime && mime.startsWith('image/') ? 'image' : 'document',
        name,
        mime,
        type: mime,
        url,
        size: item.file_size ?? item.size ?? null,
        path,
      }
    })
    .filter(Boolean)
}

export function buildPromptCommand({
  text,
  images = [],
  attachments = [],
  streamingBehavior,
}) {
  return {
    type: 'prompt',
    message: String(text ?? ''),
    ...(Array.isArray(images) && images.length > 0 ? { images } : {}),
    ...(Array.isArray(attachments) && attachments.length > 0 ? { attachments } : {}),
    ...(streamingBehavior ? { streamingBehavior } : {}),
  }
}

export function buildCreateSessionPayload({
  cwd,
  modelId,
  backend,
  thinkingLevel,
  toolNames,
  name,
  type = 'ensure_session',
}) {
  return {
    ...(cwd ? { cwd } : {}),
    ...(modelId ? { llm_model_id: modelId } : {}),
    ...(backend ? { backend } : {}),
    ...(thinkingLevel ? { thinking_level: thinkingLevel } : {}),
    ...(Array.isArray(toolNames) ? { tool_names: toolNames } : {}),
    ...(name ? { name } : {}),
    ...(type ? { type } : {}),
  }
}

/** Map the `POST /api/agent/new` response into a thread-list entry. */
export function createResultToThread(result, { text, cwd, projectId, projectName } = {}) {
  if (!isObject(result)) return null
  const id = result.sessionId || result.session_id
  if (!id) return null
  const now = new Date().toISOString()
  const model = isObject(result.model) ? result.model : null
  return {
    id: String(id),
    title: shortText(text, 60) || '',
    createdAt: now,
    updatedAt: now,
    projectId: projectId || null,
    projectName: projectName || null,
    cwd: result.cwd || cwd || null,
    backend: result.backend || 'quickpi',
    running: false,
    model,
    thinkingLevel: result.thinkingLevel || result.thinking_level || null,
  }
}

function messageText(message) {
  if (!isObject(message)) return ''
  if (typeof message.content === 'string') return message.content
  if (!Array.isArray(message.content)) return ''
  return message.content
    .map((block) => (isObject(block) && block.type === 'text' ? block.text : ''))
    .filter(Boolean)
    .join('\n')
}

/** Convert a turn checkpoint into local tool/checkpoint artifacts for a turn. */
export function collectTurnFiles(assistantMessages, checkpoint, cwd) {
  const messages = Array.isArray(assistantMessages) ? assistantMessages : []
  const toolResults = new Map()
  for (const message of messages) {
    // Caller may pass all transcript messages in assistantMessages; tool
    // results are collected from the same list when present.
    if (isObject(message) && message.role === 'toolResult' && message.toolCallId) {
      toolResults.set(message.toolCallId, message)
    }
  }
  const events = []
  const afterEntryId = checkpoint?.afterEntryId
    ?? messages.find((message) => message?.entryId)?.entryId
  for (const message of messages) {
    if (!isObject(message) || message.role !== 'assistant') continue
    for (const event of extractWrittenFileEvents(message.content, toolResults, cwd)) {
      events.push({
        filePath: event.filePath,
        timestamp: event.timestamp ?? message.timestamp,
        ...(afterEntryId !== undefined ? { afterEntryId } : {}),
        sources: ['tool'],
      })
    }
  }
  const local = summarizeArtifactEvents(events, cwd)
  const checkpointArtifacts = checkpoint
    ? collectCheckpointArtifacts([checkpoint], cwd)
    : []
  return mergeSessionArtifacts(checkpointArtifacts, local)
}

/** Build a clickable artifact descriptor for a turn file. */
export function turnFileToArtifact(file, cwd) {
  if (!isObject(file)) return null
  const rawPath = file.filePath || file.path
  if (!rawPath) return null
  const filePath = resolveLocalFilePath(rawPath, cwd) || rawPath
  const name = file.name || getFileName(filePath)
  const relativePath = file.relativePath || getRelativeFilePath(filePath, cwd)
  const kind = file.kind || 'file'
  const url = file.url || (kind === 'file'
    ? `/api/fs/file?path=${encodeURIComponent(filePath)}`
    : undefined)
  return {
    id: file.id || (kind === 'file' ? `file:${filePath}` : `${kind}:${url || name}`),
    kind,
    filePath,
    relativePath,
    ...(url ? { url } : {}),
    name,
    mime: file.mime ?? null,
    preview: file.preview ?? null,
    ...(file.afterEntryId !== undefined ? { afterEntryId: file.afterEntryId } : {}),
    ...(file.turn !== undefined ? { turn: file.turn } : {}),
    ...(file.lastWriteAt !== undefined ? { lastWriteAt: file.lastWriteAt } : {}),
    writes: Number.isFinite(file.writes) ? file.writes : 1,
    ...(file.status !== undefined ? { status: file.status } : {}),
    ...(file.originalPath !== undefined ? { originalPath: file.originalPath } : {}),
    sources: Array.isArray(file.sources) && file.sources.length ? file.sources : ['checkpoint'],
    missing: file.missing === true,
  }
}

/** True when an optimistic user bubble represents the given queued text. */
export function matchesQueuedText(message, text) {
  if (!isObject(message) || message.role !== 'user') return false
  const content = messageText(message).trim()
  const target = String(text ?? '').trim()
  if (!content || !target) return content === target
  if (content === target) return true
  return target.startsWith(content)
    && target.slice(content.length).startsWith('\n\n## Attachments')
}

/**
 * Drop optimistic user bubbles for messages recalled from the queue. Returns
 * the original array reference when nothing matched.
 */
export function removeOptimisticQueueMessages(messages, texts) {
  if (!Array.isArray(messages) || !Array.isArray(texts) || texts.length === 0) return messages
  const next = [...messages]
  let changed = false
  for (let targetIndex = texts.length - 1; targetIndex >= 0; targetIndex -= 1) {
    const target = texts[targetIndex]
    for (let index = next.length - 1; index >= 0; index -= 1) {
      const message = next[index]
      if (
        isObject(message)
        && !message.entryId
        && matchesQueuedText(message, target)
      ) {
        next.splice(index, 1)
        changed = true
        break
      }
    }
  }
  return changed ? next : messages
}

export { messageText }
