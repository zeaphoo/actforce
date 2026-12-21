/**
 * Simplified transcript display helpers for ActForce's chat UI.
 *
 * Ports the relevant parts of Pi Star's `message-display.ts` (thinking preview,
 * final answer vs process split, error/truncation derivation) and adds the
 * pairing/status/attachment helpers needed by the simplified Process fold.
 */

const THINKING_PREVIEW_SOURCE_CHARS = 4_000
const ANSI_PATTERN = /[\u001B\u009B][[\]()#;?]*(?:(?:(?:(?:;[-a-zA-Z\d/#&.:=?%@~_]+)*|[a-zA-Z\d]+(?:;[-a-zA-Z\d/#&.:=?%@~_]*)*)?\u0007)|(?:(?:\d{1,4}(?:;\d{0,4})*)?[\dA-PR-TZcf-nq-uy=><~]))/g

export function stripAnsi(text) {
  return String(text ?? '').replace(ANSI_PATTERN, '')
}

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** First non-blank line of a thinking block, bounded for a collapsed preview. */
export function getThinkingPreview(thinking) {
  if (typeof thinking !== 'string') return ''
  const head = stripAnsi(thinking.trimStart().slice(0, THINKING_PREVIEW_SOURCE_CHARS)).trimStart()
  return head.match(/^[^\r\n]{0,240}/u)?.[0].trimEnd() ?? ''
}

export const THINKING_PIECE_CHARS = 8_000

/**
 * Cut long thinking at line breaks past each THINKING_PIECE_CHARS characters.
 * Ported from Pi Star so streaming previews never split surrogate pairs.
 */
export function splitThinkingPieces(thinking) {
  if (typeof thinking !== 'string') return [{ text: '', lineBreak: false }]
  const pieces = []
  let start = 0
  while (thinking.length - start > THINKING_PIECE_CHARS) {
    const from = start + THINKING_PIECE_CHARS
    const hardCut = from + THINKING_PIECE_CHARS
    const window = thinking.slice(from, hardCut + 1)
    let found = window.indexOf('\n')
    while (found >= 0 && /\n\r?$/.test(thinking.slice(from + found - 2, from + found))) {
      found = window.indexOf('\n', found + 1)
    }
    if (found >= 0) {
      const lineBreak = from + found
      if (lineBreak === thinking.length - 1) break
      pieces.push({ text: thinking.slice(start, lineBreak), lineBreak: true })
      start = lineBreak + 1
    } else if (thinking.length > hardCut) {
      const last = thinking.charCodeAt(hardCut - 1)
      const cut = last >= 0xd800 && last <= 0xdbff ? hardCut - 1 : hardCut
      pieces.push({ text: thinking.slice(start, cut), lineBreak: false })
      start = cut
    } else {
      break
    }
  }
  pieces.push({ text: thinking.slice(start), lineBreak: false })
  return pieces
}

// ── Deferred thinking loading ───────────────────────────────────────────────

/** Resolve the full-thinking endpoint, preferring the server-provided url. */
export function resolveThinkingUrl(target = {}) {
  if (!isObject(target)) return null
  if (typeof target.url === 'string' && target.url.trim()) return target.url.trim()
  const { sessionId, entryId, blockIndex } = target
  if (!sessionId || !entryId || !Number.isInteger(blockIndex) || blockIndex < 0) return null
  return `/api/sessions/${encodeURIComponent(sessionId)}/entries/${encodeURIComponent(entryId)}/thinking?blockIndex=${blockIndex}`
}

function extractThinkingText(data) {
  if (typeof data === 'string') return data
  if (!isObject(data)) return null
  if (typeof data.thinking === 'string') return data.thinking
  if (isObject(data.block) && typeof data.block.thinking === 'string') return data.block.thinking
  if (typeof data.text === 'string') return data.text
  return null
}

/**
 * Create a Promise-cached thinking loader. Failed requests are evicted from
 * the cache so callers can retry.
 */
export function createThinkingLoader(fetchImpl = (url, options) => fetch(url, options)) {
  const cache = new Map()
  function load(target) {
    const url = resolveThinkingUrl(target)
    if (!url) return Promise.reject(new Error('thinking url unavailable'))
    const cached = cache.get(url)
    if (cached) return cached
    const promise = Promise.resolve()
      .then(() => fetchImpl(url))
      .then(async (response) => {
        if (!response) throw new Error('thinking request failed')
        if (typeof response.ok === 'boolean' && !response.ok) {
          const error = new Error(`HTTP ${response.status}`)
          error.status = response.status
          throw error
        }
        const data = typeof response.json === 'function' ? await response.json() : response
        const text = extractThinkingText(data)
        if (text === null) throw new Error('thinking content unavailable')
        return text
      })
      .catch((error) => {
        cache.delete(url)
        throw error
      })
    cache.set(url, promise)
    return promise
  }
  return {
    load,
    peek(target) {
      const url = resolveThinkingUrl(target)
      return url ? cache.get(url) ?? null : null
    },
    clear(target) {
      if (target === undefined) {
        cache.clear()
        return
      }
      const url = resolveThinkingUrl(target)
      if (url) cache.delete(url)
    },
  }
}

export const defaultThinkingLoader = createThinkingLoader()

const INTERNAL_CUSTOM_MESSAGE_TYPES = new Set([
  'actforce:backend',
  'actforce:tool-selection',
  'actforce:checkpoints',
  'actforce:compaction-settings',
  'actforce:subagent-status',
  'actforce:subagent-result',
  'actforce:subagent-meta',
  'pi-star:subagent-status',
  'pi-star:subagent-result',
  'pi-star:subagent',
  'pi-web:subagent-status',
  'pi-web:subagent-result',
  'pi-web:subagent',
])

export function isHiddenCustomMessage(message) {
  if (!isObject(message) || message.role !== 'custom') return false
  if (!message.display) return true
  return INTERNAL_CUSTOM_MESSAGE_TYPES.has(message.customType)
}

export function isMessageGroupAnchor(message) {
  return isObject(message) && (
    message.role === 'user'
    || (
      message.role === 'custom'
      && !isHiddenCustomMessage(message)
      && (
        message.customType === 'compaction'
        || message.customType === 'actforce:subagent-notification'
        || message.customType === 'pi-star:subagent-notification'
        || message.customType === 'pi-web:subagent-notification'
        || message.customType === 'subagent-notification'
      )
    )
  )
}

export function isEmptyThinkingBlock(block, options = {}) {
  return isObject(block)
    && block.type === 'thinking'
    && !block.deferred
    && !options.isStreaming
    && typeof block.thinking === 'string'
    && block.thinking.trim() === ''
}

export function getDisplayableAssistantBlocks(message, options = {}) {
  if (!isObject(message) || !Array.isArray(message.content)) return []
  return message.content.filter((block) => !isEmptyThinkingBlock(block, options))
}

export function getAssistantErrorMessage(message, options = {}) {
  if (!isObject(message) || options.isStreaming || message.stopReason !== 'error') return null
  return typeof message.errorMessage === 'string' && message.errorMessage.trim()
    ? message.errorMessage.trim()
    : 'Unknown provider error'
}

export function isAssistantTruncated(message, options = {}) {
  return isObject(message) && !options.isStreaming && message.stopReason === 'length'
}

/** Text, an image, or a tool call counts as an answer; thinking alone does not. */
export function hasAssistantAnswer(message) {
  if (!isObject(message) || !Array.isArray(message.content)) return false
  return message.content.some((block) => {
    if (!isObject(block)) return false
    if (block.type === 'text') return typeof block.text === 'string' && block.text.trim().length > 0
    return block.type === 'image' || block.type === 'toolCall'
  })
}

function isFinalAnswerBlock(block) {
  return isObject(block) && (block.type === 'text' || block.type === 'image')
}

export function splitFinalAssistantBlocks(message, options = {}) {
  const blocks = getDisplayableAssistantBlocks(message, options)
  let lastProcessIndex = -1
  for (let index = blocks.length - 1; index >= 0; index -= 1) {
    if (!isFinalAnswerBlock(blocks[index])) {
      lastProcessIndex = index
      break
    }
  }
  if (lastProcessIndex === -1) {
    return { answerBlocks: blocks, processBlocks: [] }
  }
  return {
    answerBlocks: blocks.slice(lastProcessIndex + 1),
    processBlocks: blocks.slice(0, lastProcessIndex + 1),
  }
}

export function countToolCallBlocks(blocks) {
  if (!Array.isArray(blocks)) return 0
  return blocks.filter((block) => isObject(block) && block.type === 'toolCall').length
}

export function collapsesProcessDetails(answer) {
  if (!isObject(answer) || !Array.isArray(answer.content)) return false
  return answer.content.some((block) => {
    if (!isObject(block)) return false
    if (block.type === 'image') return true
    return block.type === 'text' && typeof block.text === 'string' && block.text.trim().length > 0
  })
}

// ── Tool pairing / status ───────────────────────────────────────────────────

export function isInterruptedToolResult(result) {
  return isObject(result) && (
    result.actforceInterrupted === true
    || result.piStarInterrupted === true
  )
}

/** running (no result yet) | success | error | interrupted. */
export function toolResultStatus(result) {
  if (!isObject(result)) return 'running'
  if (isInterruptedToolResult(result)) return 'interrupted'
  if (result.isError) return 'error'
  return 'success'
}

export function getToolResultText(result) {
  if (!isObject(result)) return ''
  if (typeof result.content === 'string') return result.content
  if (!Array.isArray(result.content)) return ''
  return result.content
    .map((block) => {
      if (typeof block === 'string') return block
      if (!isObject(block)) return ''
      if (block.type === 'text' && typeof block.text === 'string') return block.text
      return ''
    })
    .filter(Boolean)
    .join('\n')
}

function toolResultImage(block) {
  if (!isObject(block) || block.type !== 'image') return null
  const source = isObject(block.source) ? block.source : null
  const mime = source?.media_type
    ?? source?.mediaType
    ?? source?.mimeType
    ?? block.mimeType
    ?? block.mediaType
    ?? block.mime_type
    ?? block.media_type
    ?? 'image/png'
  const directUrl = typeof block.url === 'string' ? block.url : null
  const sourceUrl = typeof source?.url === 'string' ? source.url : null
  const data = typeof source?.data === 'string'
    ? source.data
    : (typeof block.data === 'string' ? block.data : null)
  const url = directUrl || sourceUrl || (data ? `data:${mime};base64,${data}` : null)
  if (!url) return null
  return {
    kind: 'image',
    name: typeof block.name === 'string' && block.name
      ? block.name
      : (directUrl || sourceUrl ? (fileNameFromUrl(directUrl || sourceUrl) ?? 'image') : 'image'),
    mime,
    type: mime,
    url,
    deferred: block.deferred === true,
  }
}

/** Image blocks from a tool result, in order, normalized for preview/render. */
export function getToolResultImages(result) {
  if (!isObject(result) || !Array.isArray(result.content)) return []
  return result.content
    .map(toolResultImage)
    .filter(Boolean)
}

/** True when a tool result has at least one renderable content block. */
export function hasToolResultContent(result) {
  if (!isObject(result)) return false
  if (typeof result.content === 'string') return result.content.length > 0
  return Array.isArray(result.content) && result.content.length > 0
}

export function collectToolResultMap(messages) {
  const map = new Map()
  if (!Array.isArray(messages)) return map
  for (const message of messages) {
    if (!isObject(message) || message.role !== 'toolResult') continue
    if (typeof message.toolCallId !== 'string' || !message.toolCallId) continue
    map.set(message.toolCallId, message)
  }
  return map
}

function lookupToolResult(toolResults, toolCallId) {
  if (!toolResults) return undefined
  if (toolResults instanceof Map) return toolResults.get(toolCallId)
  if (typeof toolResults.get === 'function') return toolResults.get(toolCallId)
  if (typeof toolResults === 'object') return toolResults[toolCallId]
  return undefined
}

/**
 * Pair assistant toolCall blocks with their toolResult messages in order.
 * Each step carries a derived `running|success|error|interrupted` status and a
 * plain-text result summary for the simplified Process fold.
 */
export function pairToolCalls(messages, toolResults) {
  if (!Array.isArray(messages)) return []
  const resultMap = toolResults instanceof Map
    ? toolResults
    : (toolResults && typeof toolResults.get === 'function'
      ? toolResults
      : collectToolResultMap(messages))
  const toolResultsArg = toolResults ?? resultMap
  const steps = []
  const seenIds = new Set()
  let anonymousIndex = 0

  for (const message of messages) {
    if (!isObject(message) || message.role !== 'assistant' || !Array.isArray(message.content)) continue
    for (const block of message.content) {
      if (!isObject(block) || block.type !== 'toolCall') continue
      const toolCallId = typeof block.toolCallId === 'string'
        ? block.toolCallId
        : (typeof block.id === 'string' ? block.id : '')
      if (toolCallId) {
        if (seenIds.has(toolCallId)) continue
        seenIds.add(toolCallId)
      } else {
        anonymousIndex += 1
      }
      const result = toolCallId
        ? lookupToolResult(toolResultsArg, toolCallId)
        : undefined
      const status = toolResultStatus(result)
      const explicitDuration = Number.isFinite(result?.durationMs) ? result.durationMs : undefined
      const derivedDuration = Number.isFinite(result?.timestamp) && Number.isFinite(message.timestamp)
        ? result.timestamp - message.timestamp
        : undefined
      const durationMs = explicitDuration
        ?? (derivedDuration !== undefined && derivedDuration >= 0 && derivedDuration < 24 * 60 * 60 * 1000
          ? derivedDuration
          : undefined)
      steps.push({
        kind: 'tool',
        toolCallId,
        toolName: typeof block.toolName === 'string'
          ? block.toolName
          : (typeof block.name === 'string' ? block.name : ''),
        input: isObject(block.input)
          ? block.input
          : (isObject(block.arguments) ? block.arguments : {}),
        rawInput: typeof block.rawInput === 'string' ? block.rawInput : undefined,
        status,
        result,
        resultText: getToolResultText(result),
        resultImages: getToolResultImages(result),
        isError: Boolean(result?.isError),
        interrupted: isInterruptedToolResult(result),
        durationMs,
        timestamp: result?.timestamp ?? message.timestamp,
        assistantTimestamp: message.timestamp,
        index: steps.length,
        anonymousKey: toolCallId ? undefined : `anonymous:${anonymousIndex}`,
      })
    }
  }
  return steps
}

/** Alias used by the Process fold to build its simplified step list. */
export const buildProcessSteps = pairToolCalls

export function summarizeToolSteps(steps) {
  const summary = {
    total: 0,
    running: 0,
    success: 0,
    error: 0,
    interrupted: 0,
    currentToolName: null,
  }
  if (!Array.isArray(steps)) return summary
  for (const step of steps) {
    if (!isObject(step)) continue
    summary.total += 1
    if (step.status === 'running') {
      summary.running += 1
      if (!summary.currentToolName) summary.currentToolName = step.toolName || null
    } else if (step.status === 'error') summary.error += 1
    else if (step.status === 'interrupted') summary.interrupted += 1
    else summary.success += 1
  }
  return summary
}

// ── Attachments ─────────────────────────────────────────────────────────────

function safeDecode(value) {
  try {
    return decodeURIComponent(value)
  } catch {
    return value
  }
}

function fileNameFromUrl(url) {
  if (typeof url !== 'string' || !url) return null
  const clean = url.split('#', 1)[0].split('?', 1)[0]
  const last = clean.split('/').filter(Boolean).pop()
  return last ? safeDecode(last) : null
}

function normalizeAttachment(candidate, fallback = {}) {
  if (!isObject(candidate)) return null
  const mime = candidate.mime
    ?? candidate.mimeType
    ?? candidate.mediaType
    ?? candidate.media_type
    ?? candidate.content_type
    ?? candidate.contentType
    ?? null
  const url = typeof candidate.url === 'string'
    ? candidate.url
    : (typeof candidate.previewUrl === 'string' ? candidate.previewUrl : null)
  const rawPath = candidate.filePath
    ?? candidate.file_path
    ?? candidate.path
    ?? null
  const filePath = typeof rawPath === 'string'
    && (rawPath.startsWith('/') || /^[a-zA-Z]:[\\/]/.test(rawPath) || rawPath.startsWith('\\\\'))
    ? rawPath
    : null
  const name = candidate.name
    ?? candidate.file_name
    ?? candidate.fileName
    ?? (typeof rawPath === 'string' && rawPath ? rawPath.split(/[\\/]/).pop() : null)
    ?? (url ? fileNameFromUrl(url) : null)
    ?? 'attachment'
  const size = candidate.size ?? candidate.file_size ?? candidate.fileSize ?? null
  const kind = candidate.kind
    ?? (mime && mime.startsWith('image/') ? 'image' : null)
    ?? (candidate.attachment ? 'document' : null)
    ?? (filePath ? 'file' : (url ? 'url' : 'custom'))
  const type = candidate.type ?? mime ?? kind
  return {
    kind,
    name,
    mime,
    type,
    url,
    path: typeof rawPath === 'string' ? rawPath : null,
    filePath,
    size,
    deferred: candidate.deferred === true,
    ...(typeof candidate.data === 'string' ? { data: candidate.data } : {}),
    ...(fallback.timestamp !== undefined && candidate.timestamp === undefined
      ? { timestamp: fallback.timestamp }
      : (candidate.timestamp !== undefined ? { timestamp: candidate.timestamp } : {})),
    ...(fallback.afterEntryId !== undefined && candidate.afterEntryId === undefined
      ? { afterEntryId: fallback.afterEntryId }
      : (candidate.afterEntryId !== undefined ? { afterEntryId: candidate.afterEntryId } : {})),
  }
}

function imageBlockAttachment(block) {
  const source = isObject(block.source) ? block.source : null
  const url = typeof source?.url === 'string'
    ? source.url
    : (typeof block.url === 'string' ? block.url : null)
  const mime = source?.media_type
    ?? source?.mediaType
    ?? block.mediaType
    ?? block.mimeType
    ?? block.mime
    ?? null
  const data = typeof source?.data === 'string'
    ? source.data
    : (typeof block.data === 'string' ? block.data : null)
  return {
    kind: 'image',
    name: typeof block.name === 'string' && block.name
      ? block.name
      : (url ? (fileNameFromUrl(url) ?? 'image') : 'image'),
    mime,
    type: mime ?? 'image',
    url,
    path: null,
    filePath: null,
    size: null,
    deferred: block.deferred === true,
    ...(data !== null ? { data } : {}),
  }
}

/**
 * Extract text/image attachment descriptors from a message: legacy
 * `message.attachments`, image content blocks (including deferred media) and
 * attachment blocks.
 */
export function extractMessageAttachments(message) {
  if (!isObject(message)) return []
  const attachments = []
  const fallback = {
    timestamp: message.timestamp,
    afterEntryId: message.entryId ?? message.id,
  }

  if (Array.isArray(message.attachments)) {
    for (const candidate of message.attachments) {
      const normalized = normalizeAttachment({ ...candidate, attachment: true }, fallback)
      if (normalized) attachments.push(normalized)
    }
  }

  if (Array.isArray(message.content)) {
    for (const block of message.content) {
      if (!isObject(block)) continue
      if (block.type === 'image') {
        const candidate = {
          ...imageBlockAttachment(block),
          ...(fallback.afterEntryId !== undefined ? { afterEntryId: fallback.afterEntryId } : {}),
          ...(fallback.timestamp !== undefined ? { timestamp: fallback.timestamp } : {}),
        }
        attachments.push(candidate)
      } else if (block.type === 'attachment' || block.type === 'file') {
        const normalized = normalizeAttachment({ ...block, attachment: true }, fallback)
        if (normalized) attachments.push(normalized)
      }
    }
  }

  return attachments
}

export const extractAttachments = extractMessageAttachments
