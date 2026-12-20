/**
 * Local artifact aggregation/merge helpers for the frontend (contracts §3.6).
 *
 * Combines explicit write/edit/apply_patch tool calls with toolResult success,
 * fodelta turn-checkpoint files and engine/attachment outputs. All functions
 * are pure (except `loadSessionArtifacts`, which fetches the server endpoint)
 * and framework-agnostic.
 */

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

// ── Path helpers ────────────────────────────────────────────────────────────

export function normalizeFilePathSlashes(filePath) {
  if (/^[a-zA-Z]:[\\/]/.test(filePath) || filePath.startsWith('\\\\')) {
    return filePath.replace(/\\/g, '/')
  }
  return filePath
}

function normalizeLocalPath(filePath) {
  const normalized = normalizeFilePathSlashes(filePath)
  const isWindowsDrive = /^[a-zA-Z]:\//.test(normalized)
  const isUnc = normalized.startsWith('//')
  const leadingSlash = normalized.startsWith('/') && !isWindowsDrive && !isUnc
  const parts = []
  for (const part of normalized.split('/')) {
    if (!part || part === '.') continue
    if (part === '..') {
      if (parts.length > 0 && parts[parts.length - 1] !== '..') parts.pop()
      else if (!leadingSlash && !isWindowsDrive && !isUnc) parts.push(part)
      continue
    }
    parts.push(part)
  }
  const joined = parts.join('/')
  if (isWindowsDrive) return joined
  if (isUnc) return `//${joined}`
  return leadingSlash ? `/${joined}` : joined
}

/** Resolve a tool-supplied path against cwd and normalize it. */
export function resolveLocalFilePath(rawPath, cwd) {
  if (typeof rawPath !== 'string') return null
  const trimmed = rawPath.trim()
  if (!trimmed) return null
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(trimmed) && !/^[a-zA-Z]:[\\/]/.test(trimmed)) {
    return null
  }
  const normalized = normalizeFilePathSlashes(trimmed)
  const isAbsolute = normalized.startsWith('/')
    || normalized.startsWith('//')
    || /^[a-zA-Z]:\//.test(normalized)
  if (isAbsolute) return normalizeLocalPath(normalized)
  if (!cwd) return normalizeLocalPath(normalized)
  const normalizedCwd = normalizeFilePathSlashes(cwd).replace(/\/+$/, '')
  return normalizeLocalPath(`${normalizedCwd}/${normalized}`)
}

export function getFileName(filePath) {
  if (typeof filePath !== 'string') return ''
  const normalized = normalizeFilePathSlashes(filePath).replace(/\/+$/, '')
  return normalized.split('/').pop() ?? normalized
}

export function getRelativeFilePath(filePath, cwd) {
  if (!cwd || typeof filePath !== 'string') return filePath
  const normalizedFile = normalizeFilePathSlashes(filePath)
  const normalizedCwd = normalizeFilePathSlashes(cwd).replace(/\/+$/, '')
  if (normalizedFile.startsWith(`${normalizedCwd}/`)) {
    return normalizedFile.slice(normalizedCwd.length + 1)
  }
  return filePath
}

/** Preview URL for a local file path under the single-user file route. */
export function fileUrlForPath(filePath) {
  const normalized = normalizeFilePathSlashes(filePath)
  return `/api/fs/file?path=${encodeURIComponent(normalized)}`
}

// ── Tool-name predicates ────────────────────────────────────────────────────

export function isWriteToolName(toolName) {
  if (typeof toolName !== 'string') return false
  const name = toolName.toLowerCase()
  return name === 'write'
    || name.startsWith('write_')
    || name.endsWith('.write')
    || name.endsWith('_write')
}

export function isEditToolName(toolName) {
  if (typeof toolName !== 'string') return false
  const name = toolName.toLowerCase()
  return name === 'edit'
    || name.startsWith('edit_')
    || name.endsWith('.edit')
    || name.endsWith('_edit')
    || name.includes('str_replace')
    || name.includes('replace_editor')
}

export function isApplyPatchToolName(toolName) {
  if (typeof toolName !== 'string') return false
  const name = toolName.toLowerCase()
  return name === 'apply_patch'
    || name.startsWith('apply_patch_')
    || name.endsWith('.apply_patch')
    || name.endsWith('_apply_patch')
}

function isFileWritingToolName(toolName) {
  return isWriteToolName(toolName) || isEditToolName(toolName)
}

// ── apply_patch helpers ─────────────────────────────────────────────────────

function getApplyPatchInputText(input) {
  if (isObject(input)) {
    if (typeof input.input === 'string' && input.input.length > 0) return input.input
    if (typeof input.patch === 'string' && input.patch.length > 0) return input.patch
  }
  return ''
}

function getApplyPatchAppliedFiles(details) {
  if (!isObject(details) || !isObject(details.result)) return null
  const applied = details.result.appliedFiles
  if (!Array.isArray(applied)) return null
  return applied.filter((filePath) => typeof filePath === 'string' && filePath.length > 0)
}

function applyPatchResultHasFailures(details) {
  if (!isObject(details) || !isObject(details.result)) return false
  const failures = details.result.failures
  return Array.isArray(failures) && failures.length > 0
}

function collectApplyPatchDeletePaths(input, details) {
  const deleted = new Set()
  if (isObject(details) && isObject(details.preview) && Array.isArray(details.preview.files)) {
    for (const entry of details.preview.files) {
      if (!isObject(entry)) continue
      if (entry.operation === 'delete' && typeof entry.filePath === 'string' && entry.filePath) {
        deleted.add(entry.filePath)
      }
    }
  }
  for (const match of getApplyPatchInputText(input).matchAll(/^\*\*\* Delete File: (.+)$/gm)) {
    const filePath = (match[1] ?? '').trim()
    if (filePath) deleted.add(filePath)
  }
  return deleted
}

function applyPatchPreviewPaths(details) {
  if (!isObject(details) || !isObject(details.preview) || !Array.isArray(details.preview.files)) {
    return []
  }
  const paths = []
  for (const entry of details.preview.files) {
    if (!isObject(entry) || entry.operation === 'delete') continue
    if (typeof entry.newPath === 'string' && entry.newPath) {
      paths.push(entry.newPath)
      continue
    }
    const movePath = typeof entry.movePath === 'string' && entry.movePath ? entry.movePath : null
    const filePath = typeof entry.filePath === 'string' && entry.filePath ? entry.filePath : null
    if (movePath) paths.push(movePath)
    else if (filePath) paths.push(filePath)
  }
  return paths
}

function parseApplyPatchDocumentPaths(patchText) {
  if (typeof patchText !== 'string' || !patchText) return []
  const paths = []
  let current = null
  let operation = null
  for (const rawLine of patchText.split(/\r?\n/)) {
    const header = rawLine.match(/^\*\*\* (Add|Delete|Update) File: (.+)$/)
    if (header) {
      operation = (header[1] ?? '').toLowerCase()
      const filePath = (header[2] ?? '').trim()
      current = operation === 'delete' ? null : { path: filePath }
      if (current && filePath) paths.push(filePath)
      continue
    }
    if (/^\*\*\* Move to: /.test(rawLine) && current && operation === 'update') {
      const movePath = rawLine.replace(/^\*\*\* Move to: /, '').trim()
      if (movePath) {
        if (current.path) {
          const index = paths.lastIndexOf(current.path)
          if (index >= 0) paths[index] = movePath
        } else {
          paths.push(movePath)
        }
        current.path = movePath
      }
    }
  }
  return paths
}

function readApplyPatchPaths(input, result) {
  const details = result?.details
  const deleted = collectApplyPatchDeletePaths(input, details)
  const applied = getApplyPatchAppliedFiles(details)
  if (applied) {
    const isDeleted = (filePath) => {
      const normalized = normalizeFilePathSlashes(filePath)
      for (const deletePath of deleted) {
        const candidate = normalizeFilePathSlashes(deletePath)
        if (
          normalized === candidate
          || normalized.endsWith(`/${candidate}`)
          || candidate.endsWith(`/${normalized}`)
        ) {
          return true
        }
      }
      return false
    }
    return applied.filter((filePath) => !isDeleted(filePath))
  }
  if (applyPatchResultHasFailures(details)) return []

  const fromPreview = applyPatchPreviewPaths(details)
  if (fromPreview.length > 0) return fromPreview
  return parseApplyPatchDocumentPaths(getApplyPatchInputText(input))
}

function readToolPath(input) {
  if (!isObject(input)) return null
  const value = input.file_path ?? input.path ?? input.filePath
  return typeof value === 'string' && value.length > 0 ? value : null
}

function lookupToolResult(toolResults, toolCallId) {
  if (!toolResults || !toolCallId) return undefined
  if (toolResults instanceof Map) return toolResults.get(toolCallId)
  if (typeof toolResults.get === 'function') return toolResults.get(toolCallId)
  if (typeof toolResults === 'object') return toolResults[toolCallId]
  return undefined
}

function collectToolResultMap(messages) {
  const map = new Map()
  for (const message of messages) {
    if (!isObject(message) || message.role !== 'toolResult') continue
    if (typeof message.toolCallId !== 'string' || !message.toolCallId) continue
    map.set(message.toolCallId, message)
  }
  return map
}

/**
 * Successful write/edit/apply_patch events from one assistant message's
 * content blocks. Failed results and path deletions are ignored.
 */
export function extractWrittenFileEvents(content, toolResults, cwd) {
  if (!Array.isArray(content)) return []
  const results = toolResults ?? new Map()
  const events = []
  for (const block of content) {
    if (!isObject(block) || block.type !== 'toolCall') continue
    if (!isFileWritingToolName(block.toolName) && !isApplyPatchToolName(block.toolName)) continue
    const toolCallId = typeof block.toolCallId === 'string'
      ? block.toolCallId
      : (typeof block.id === 'string' ? block.id : '')
    const result = lookupToolResult(results, toolCallId)
    if (!isObject(result) || result.isError || result.actforceInterrupted === true || result.piStarInterrupted === true) {
      continue
    }
    const rawPaths = isApplyPatchToolName(block.toolName)
      ? readApplyPatchPaths(block.input, result)
      : [readToolPath(block.input)]
    for (const rawPath of rawPaths) {
      if (!rawPath) continue
      const filePath = resolveLocalFilePath(rawPath, cwd)
      if (!filePath) continue
      events.push({
        filePath,
        timestamp: typeof result.timestamp === 'number' ? result.timestamp : undefined,
      })
    }
  }
  return events
}

/** Distinct files written by one assistant turn in first-seen order. */
export function extractTurnWrittenFiles(content, toolResults, cwd) {
  const seen = new Set()
  const files = []
  for (const event of extractWrittenFileEvents(content, toolResults, cwd)) {
    if (seen.has(event.filePath)) continue
    seen.add(event.filePath)
    files.push({ filePath: event.filePath })
  }
  return files
}

// ── Artifact shaping / merging ──────────────────────────────────────────────

/** Stable merge key: normalized path for files, id/url/name otherwise. */
export function artifactMergeKey(artifact) {
  if (!isObject(artifact)) return ''
  if (typeof artifact.filePath === 'string' && artifact.filePath) {
    return `file:${normalizeLocalPath(artifact.filePath)}`
  }
  if (typeof artifact.id === 'string' && artifact.id) return artifact.id
  return `${artifact.kind ?? 'custom'}:${artifact.url ?? artifact.name ?? ''}`
}

function artifactSortKey(artifact) {
  const path = artifact.relativePath ?? artifact.filePath ?? artifact.name ?? ''
  return path
}

function compareArtifacts(a, b) {
  const aTime = a.lastWriteAt ?? 0
  const bTime = b.lastWriteAt ?? 0
  if (aTime !== bTime) return bTime - aTime
  if (a.lastWriteAt === undefined && b.lastWriteAt === undefined) return 0
  return artifactSortKey(a).localeCompare(artifactSortKey(b))
}

function normalizeSources(sources) {
  if (!Array.isArray(sources)) return []
  return [...new Set(sources.filter((source) => typeof source === 'string' && source))].sort()
}

function normalizeArtifact(event, cwd) {
  const filePath = typeof event.filePath === 'string' && event.filePath
    ? normalizeLocalPath(event.filePath)
    : undefined
  const kind = event.kind ?? (filePath ? 'file' : 'custom')
  const id = event.id ?? (filePath ? `file:${filePath}` : `${kind}:${event.url ?? event.name ?? ''}`)
  const name = event.name ?? (filePath ? getFileName(filePath) : (event.url ? getFileName(event.url) : ''))
  const artifact = {
    id,
    kind,
    ...(filePath ? { filePath, relativePath: event.relativePath ?? getRelativeFilePath(filePath, cwd) } : {}),
    ...(event.relativePath !== undefined ? { relativePath: event.relativePath } : {}),
    ...(event.url !== undefined ? { url: event.url } : (filePath ? { url: fileUrlForPath(filePath) } : {})),
    name: name || 'artifact',
    ...(event.mime !== undefined ? { mime: event.mime } : {}),
    ...(event.preview !== undefined ? { preview: event.preview } : {}),
    ...(event.afterEntryId !== undefined ? { afterEntryId: event.afterEntryId } : {}),
    ...(event.turn !== undefined ? { turn: event.turn } : {}),
    ...(typeof event.lastWriteAt === 'number' ? { lastWriteAt: event.lastWriteAt } : {}),
    ...(typeof event.timestamp === 'number' ? { lastWriteAt: event.timestamp } : {}),
    writes: Number.isFinite(event.writes) ? event.writes : 1,
    ...(event.status !== undefined ? { status: event.status } : {}),
    ...(event.originalPath !== undefined
      ? { originalPath: typeof event.originalPath === 'string' ? normalizeLocalPath(event.originalPath) : event.originalPath }
      : {}),
    sources: normalizeSources(event.sources?.length ? event.sources : ['tool']),
    missing: event.missing === true,
  }
  return artifact
}

/**
 * Fold write events into one row per file. `writes` takes the max when events
 * already carry a count, otherwise each event counts as one write; latest
 * status/originalPath wins.
 */
export function summarizeArtifactEvents(events, cwd) {
  const byPath = new Map()
  if (!Array.isArray(events)) return []
  for (const event of events) {
    if (!isObject(event) || typeof event.filePath !== 'string' || !event.filePath) continue
    const filePath = normalizeLocalPath(event.filePath)
    const timestamp = typeof event.timestamp === 'number'
      ? event.timestamp
      : (typeof event.lastWriteAt === 'number' ? event.lastWriteAt : undefined)
    const eventWrites = Number.isFinite(event.writes) ? event.writes : 1
    const existing = byPath.get(filePath)
    if (!existing) {
      byPath.set(filePath, normalizeArtifact({
        ...event,
        filePath,
        lastWriteAt: timestamp,
        timestamp: undefined,
        writes: eventWrites,
        sources: event.sources?.length ? event.sources : ['tool'],
      }, cwd))
      continue
    }
    existing.writes += eventWrites
    if (timestamp !== undefined) {
      const newer = timestamp >= (existing.lastWriteAt ?? -Infinity)
      existing.lastWriteAt = Math.max(existing.lastWriteAt ?? 0, timestamp)
      if (newer) {
        if (event.status !== undefined) {
          existing.status = event.status
          existing.originalPath = event.originalPath !== undefined
            ? normalizeLocalPath(event.originalPath)
            : undefined
        }
        if (event.afterEntryId !== undefined) existing.afterEntryId = event.afterEntryId
        if (event.turn !== undefined) existing.turn = event.turn
      }
    } else {
      if (existing.status === undefined && event.status !== undefined) {
        existing.status = event.status
        existing.originalPath = event.originalPath !== undefined
          ? normalizeLocalPath(event.originalPath)
          : undefined
      }
      if (existing.afterEntryId === undefined && event.afterEntryId !== undefined) {
        existing.afterEntryId = event.afterEntryId
      }
      if (existing.turn === undefined && event.turn !== undefined) existing.turn = event.turn
    }
    if (event.sources?.length) {
      existing.sources = normalizeSources([...existing.sources, ...event.sources])
    }
    if (event.url !== undefined) existing.url = event.url
    if (event.mime !== undefined && existing.mime === undefined) existing.mime = event.mime
    if (event.preview !== undefined && existing.preview === undefined) existing.preview = event.preview
    if (event.name && !existing.name) existing.name = event.name
    if (event.missing === true) existing.missing = true
  }
  return [...byPath.values()].sort(compareArtifacts)
}

/**
 * Artifacts derived from the loaded transcript's assistant tool calls. If
 * `toolResults` is omitted the canonical toolResult messages in `messages` are
 * used. Engine/attachment outputs from the messages are included as well.
 */
export function collectSessionArtifacts(messages, toolResults, cwd) {
  if (!Array.isArray(messages)) return []
  const results = toolResults ?? collectToolResultMap(messages)
  const toolEvents = []
  for (const message of messages) {
    if (!isObject(message) || message.role !== 'assistant') continue
    const afterEntryId = message.entryId ?? message.id
    for (const event of extractWrittenFileEvents(message.content, results, cwd)) {
      toolEvents.push({
        filePath: event.filePath,
        timestamp: event.timestamp ?? message.timestamp,
        ...(afterEntryId !== undefined ? { afterEntryId } : {}),
        sources: ['tool'],
      })
    }
  }
  const toolArtifacts = summarizeArtifactEvents(toolEvents, cwd)
  const engineArtifacts = collectEngineArtifacts(messages, { cwd })
  return mergeSessionArtifacts(toolArtifacts, engineArtifacts)
}

/** Artifacts from turn checkpoint files (deleted files do not create rows). */
export function collectCheckpointArtifacts(turnCheckpoints, cwd) {
  const turns = Array.isArray(turnCheckpoints)
    ? turnCheckpoints
    : (Array.isArray(turnCheckpoints?.turnCheckpoints)
      ? turnCheckpoints.turnCheckpoints
      : (Array.isArray(turnCheckpoints?.turns) ? turnCheckpoints.turns : []))
  const events = []
  for (const record of turns) {
    if (!isObject(record)) continue
    if (record.kind && record.kind !== 'turn') continue
    const createdAt = record.createdAt ?? record.timestamp
    const timestamp = typeof createdAt === 'number'
      ? createdAt
      : (typeof createdAt === 'string' ? Date.parse(createdAt) : undefined)
    const lastWriteAt = Number.isFinite(timestamp) ? timestamp : undefined
    if (!Array.isArray(record.files)) continue
    for (const file of record.files) {
      if (!isObject(file) || typeof file.filePath !== 'string' || !file.filePath) continue
      if (file.status === 'deleted') continue
      const filePath = resolveLocalFilePath(file.filePath, cwd) ?? file.filePath
      events.push({
        filePath,
        timestamp: lastWriteAt,
        writes: 0,
        status: file.status,
        ...(file.originalPath !== undefined
          ? { originalPath: resolveLocalFilePath(file.originalPath, cwd) ?? file.originalPath }
          : {}),
        ...(record.afterEntryId !== undefined ? { afterEntryId: record.afterEntryId } : {}),
        ...(record.turn !== undefined ? { turn: record.turn } : {}),
        sources: ['checkpoint'],
      })
    }
  }
  return summarizeArtifactEvents(events, cwd)
}

function normalizeEngineCandidate(candidate, fallback, cwd) {
  if (!isObject(candidate)) return null
  const rawPath = candidate.filePath ?? candidate.file_path ?? candidate.path
  const explicitPath = candidate.filePath !== undefined || candidate.file_path !== undefined
  let filePath
  if (typeof rawPath === 'string' && rawPath) {
    const isAbsolute = rawPath.startsWith('/')
      || rawPath.startsWith('//')
      || /^[a-zA-Z]:[\\/]/.test(rawPath)
    if (isAbsolute) {
      filePath = normalizeLocalPath(resolveLocalFilePath(rawPath, cwd) ?? rawPath)
    } else if (explicitPath && cwd) {
      filePath = resolveLocalFilePath(rawPath, cwd)
    }
  }
  const mime = candidate.mime
    ?? candidate.mimeType
    ?? candidate.mediaType
    ?? candidate.media_type
    ?? candidate.content_type
    ?? candidate.contentType
    ?? null
  const url = typeof candidate.url === 'string' ? candidate.url : undefined
  let kind = candidate.kind
  if (!kind) {
    if (filePath) kind = 'file'
    else if (mime && mime.startsWith('image/')) kind = 'image'
    else if (candidate.attachment === true) kind = 'document'
    else if (url) kind = 'url'
    else kind = 'custom'
  }
  const name = candidate.name
    ?? candidate.file_name
    ?? candidate.fileName
    ?? (filePath ? getFileName(filePath) : undefined)
    ?? (url ? getFileName(url) : undefined)
    ?? 'artifact'
  const timestamp = typeof candidate.timestamp === 'number'
    ? candidate.timestamp
    : (typeof fallback.timestamp === 'number' ? fallback.timestamp : undefined)
  const afterEntryId = candidate.afterEntryId ?? fallback.afterEntryId
  const artifact = {
    ...(typeof candidate.id === 'string' && candidate.id ? { id: candidate.id } : {}),
    kind,
    ...(filePath ? { filePath, relativePath: getRelativeFilePath(filePath, cwd) } : {}),
    ...(url ? { url } : (filePath ? { url: fileUrlForPath(filePath) } : {})),
    name,
    ...(mime ? { mime } : {}),
    ...(candidate.preview !== undefined ? { preview: candidate.preview } : {}),
    ...(afterEntryId !== undefined ? { afterEntryId } : {}),
    ...(candidate.turn !== undefined ? { turn: candidate.turn } : {}),
    ...(timestamp !== undefined ? { lastWriteAt: timestamp } : {}),
    writes: Number.isFinite(candidate.writes) ? candidate.writes : 0,
    ...(candidate.status !== undefined ? { status: candidate.status } : {}),
    ...(candidate.originalPath !== undefined ? { originalPath: candidate.originalPath } : {}),
    sources: normalizeSources(candidate.sources?.length ? candidate.sources : ['engine']),
    missing: candidate.missing === true,
  }
  return artifact
}

/** Engine/attachment artifacts projected from messages and custom entries. */
export function collectEngineArtifacts(messages, options = {}) {
  if (!Array.isArray(messages)) return []
  const cwd = options.cwd
  const candidates = []

  for (const message of messages) {
    if (!isObject(message)) continue
    const fallback = {
      timestamp: message.timestamp,
      afterEntryId: message.entryId ?? message.id,
    }
    if (Array.isArray(message.attachments)) {
      for (const attachment of message.attachments) {
        candidates.push(normalizeEngineCandidate({ ...attachment, attachment: true }, fallback, cwd))
      }
    }
    if (Array.isArray(message.artifacts)) {
      for (const artifact of message.artifacts) {
        candidates.push(normalizeEngineCandidate(artifact, fallback, cwd))
      }
    }
    if (Array.isArray(message.content)) {
      for (const block of message.content) {
        if (!isObject(block)) continue
        if (block.type === 'image') {
          const source = isObject(block.source) ? block.source : null
          const url = source?.url ?? block.url
          if (typeof url !== 'string' || !url) continue
          candidates.push(normalizeEngineCandidate({
            kind: 'image',
            url,
            name: block.name ?? getFileName(url.split('?')[0].split('#')[0]) ?? 'image',
            mime: source?.media_type ?? source?.mediaType ?? block.mediaType ?? block.mimeType ?? block.mime,
            preview: { type: 'image' },
            sources: ['engine'],
          }, fallback, cwd))
        } else if (block.type === 'attachment' || block.type === 'file') {
          candidates.push(normalizeEngineCandidate({ ...block, attachment: true }, fallback, cwd))
        }
      }
    }
    if (message.role === 'custom') {
      const details = isObject(message.details) ? message.details : {}
      const list = []
      if (Array.isArray(message.artifacts)) list.push(...message.artifacts)
      if (Array.isArray(details.artifacts)) list.push(...details.artifacts)
      if (isObject(details.artifact)) list.push(details.artifact)
      if (Array.isArray(details.attachments)) {
        for (const attachment of details.attachments) {
          list.push({ ...attachment, attachment: true })
        }
      }
      for (const candidate of list) {
        candidates.push(normalizeEngineCandidate(candidate, fallback, cwd))
      }
    }
  }

  return mergeSessionArtifacts(candidates.filter(Boolean))
}

/**
 * Union artifact lists and snapshots per contracts §3.6:
 * - `writes` takes max (never double counts overlapping sources),
 * - `lastWriteAt` takes max,
 * - `sources` is a sorted union,
 * - newer status/originalPath/afterEntryId/turn wins,
 * - `missing` stays true unless explicitly cleared by a newer record.
 */
export function mergeSessionArtifacts(...lists) {
  const byKey = new Map()
  const flat = []
  for (const list of lists) {
    if (!Array.isArray(list)) continue
    for (const item of list) flat.push(item)
  }
  for (const artifact of flat) {
    if (!isObject(artifact)) continue
    const key = artifactMergeKey(artifact)
    if (!key) continue
    const existing = byKey.get(key)
    if (!existing) {
      const copy = { ...artifact }
      if (artifact.filePath) copy.filePath = normalizeLocalPath(artifact.filePath)
      if (Array.isArray(artifact.sources)) copy.sources = normalizeSources(artifact.sources)
      if (copy.missing === undefined) copy.missing = false
      if (copy.writes === undefined) copy.writes = 0
      if (!copy.id) {
        copy.id = artifact.filePath
          ? `file:${copy.filePath}`
          : `${copy.kind ?? 'custom'}:${copy.url ?? copy.name ?? ''}`
      }
      if (copy.kind === undefined) copy.kind = copy.filePath ? 'file' : 'custom'
      if (!copy.name) copy.name = copy.filePath ? getFileName(copy.filePath) : 'artifact'
      byKey.set(key, copy)
      continue
    }

    existing.writes = Math.max(existing.writes ?? 0, artifact.writes ?? 0)
    if (artifact.sources?.length) {
      existing.sources = normalizeSources([...(existing.sources ?? []), ...artifact.sources])
    }
    if (artifact.lastWriteAt !== undefined) {
      const newer = artifact.lastWriteAt >= (existing.lastWriteAt ?? -Infinity)
      existing.lastWriteAt = Math.max(existing.lastWriteAt ?? 0, artifact.lastWriteAt)
      if (newer) {
        if (artifact.status !== undefined) {
          existing.status = artifact.status
          existing.originalPath = artifact.originalPath
        }
        if (artifact.afterEntryId !== undefined) existing.afterEntryId = artifact.afterEntryId
        if (artifact.turn !== undefined) existing.turn = artifact.turn
        if (artifact.missing !== undefined) existing.missing = artifact.missing
        for (const field of ['id', 'kind', 'url', 'mime', 'preview', 'relativePath', 'name']) {
          if (artifact[field] !== undefined) existing[field] = artifact[field]
        }
      }
    } else {
      if (existing.status === undefined && artifact.status !== undefined) {
        existing.status = artifact.status
        existing.originalPath = artifact.originalPath
      }
      if (existing.afterEntryId === undefined && artifact.afterEntryId !== undefined) {
        existing.afterEntryId = artifact.afterEntryId
      }
      if (existing.turn === undefined && artifact.turn !== undefined) existing.turn = artifact.turn
      if (artifact.missing !== undefined && existing.missing === undefined) {
        existing.missing = artifact.missing
      }
    }
    for (const field of ['id', 'kind', 'filePath', 'relativePath', 'url', 'name', 'mime', 'preview']) {
      if ((existing[field] === undefined || existing[field] === null) && artifact[field] !== undefined) {
        existing[field] = artifact[field]
      }
    }
    if (existing.relativePath === undefined && existing.filePath) {
      existing.relativePath = artifact.relativePath ?? existing.filePath
    }
    if (artifact.missing === true) existing.missing = true
  }
  return [...byKey.values()].sort(compareArtifacts)
}

export const mergeArtifacts = mergeSessionArtifacts

/**
 * Fetch the server's unified artifact list (`GET /api/sessions/{id}/artifacts`).
 * Accepts either `(sessionId, leafId, options)` or `({ sessionId, leafId, signal, fetchImpl })`.
 */
export async function loadSessionArtifacts(sessionIdOrOptions, leafId, options = {}) {
  let sessionId
  let leaf
  let signal
  let fetchImpl

  if (isObject(sessionIdOrOptions)) {
    sessionId = sessionIdOrOptions.sessionId
    leaf = sessionIdOrOptions.leafId
    signal = sessionIdOrOptions.signal
    fetchImpl = sessionIdOrOptions.fetchImpl
  } else {
    sessionId = sessionIdOrOptions
    leaf = leafId
    signal = options.signal
    fetchImpl = options.fetchImpl
  }

  if (typeof sessionId !== 'string' || !sessionId) {
    throw new Error('loadSessionArtifacts requires a sessionId')
  }
  const fetchFn = fetchImpl ?? globalThis.fetch
  if (typeof fetchFn !== 'function') {
    throw new Error('fetch is not available')
  }
  const params = new URLSearchParams()
  if (leaf) params.set('leafId', leaf)
  const query = params.toString()
  const url = `/api/sessions/${encodeURIComponent(sessionId)}/artifacts${query ? `?${query}` : ''}`
  const response = await fetchFn(url, { signal })
  if (!response.ok) {
    const error = new Error(`HTTP ${response.status}`)
    error.status = response.status
    throw error
  }
  const data = await response.json()
  return Array.isArray(data?.artifacts) ? data.artifacts : []
}
