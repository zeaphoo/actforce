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

export const DRAFT_THREAD_KEY = '__draft__'

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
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

export { messageText }
