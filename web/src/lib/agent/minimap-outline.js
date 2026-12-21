/**
 * Extract a lightweight conversation outline from loaded transcript messages:
 * user turns plus assistant section headings (h1-h3 markdown/HTML) and a first
 * paragraph fallback when a response has no headings.
 */

const DEFAULT_LABEL_MAX = 120

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function collapseOutlineText(value, max = DEFAULT_LABEL_MAX) {
  const text = String(value ?? '').replace(/\s+/g, ' ').trim()
  if (!text) return ''
  if (!Number.isFinite(max) || max <= 0 || text.length <= max) return text
  return `${text.slice(0, Math.max(1, max - 1))}…`
}

export function messageTextForOutline(message) {
  if (!isObject(message)) return ''
  if (typeof message.content === 'string') return message.content
  if (!Array.isArray(message.content)) return ''
  return message.content
    .map((block) => {
      if (!isObject(block)) return ''
      if (block.type !== 'text' || typeof block.text !== 'string') return ''
      return block.text
    })
    .filter(Boolean)
    .join('\n')
}

function stripMarkdownHeading(text) {
  return String(text ?? '')
    .replace(/\s+#+\s*$/, '')
    .replace(/[*_`~]/g, '')
    .trim()
}

function stripHtml(text) {
  return String(text ?? '')
    .replace(/<[^>]+>/g, '')
    .replace(/&nbsp;/g, ' ')
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .trim()
}

/** Extract headings h1-h3 and a first-paragraph fallback from assistant text. */
export function extractAssistantOutline(text, meta = {}) {
  const source = String(text ?? '')
  if (!source.trim()) return []
  const lines = source.split(/\r?\n/)
  const headings = []
  let inFence = false
  let paragraph = null
  let collectingParagraph = false
  let paragraphLines = []

  const finishParagraph = () => {
    if (!collectingParagraph) return
    collectingParagraph = false
    const value = collapseOutlineText(paragraphLines.join(' '))
    if (value && paragraph === null) paragraph = value
    paragraphLines = []
  }

  for (const rawLine of lines) {
    const line = rawLine.trim()
    if (/^(```|~~~)/.test(line)) {
      finishParagraph()
      inFence = !inFence
      continue
    }
    if (inFence) continue
    if (!line) {
      finishParagraph()
      continue
    }
    const mdHeading = line.match(/^(#{1,3})\s+(.+)$/)
    if (mdHeading) {
      finishParagraph()
      const label = collapseOutlineText(stripMarkdownHeading(mdHeading[2]))
      if (label) headings.push({ level: mdHeading[1].length, label })
      continue
    }
    const htmlHeading = line.match(/<h([1-3])[^>]*>(.*?)<\/h\1>/i)
    if (htmlHeading) {
      finishParagraph()
      const label = collapseOutlineText(stripHtml(htmlHeading[2]))
      if (label) headings.push({ level: Number(htmlHeading[1]), label })
      continue
    }
    if (!collectingParagraph && paragraph === null) {
      collectingParagraph = true
      paragraphLines = [line]
    } else if (collectingParagraph) {
      // Stop a paragraph at list/table/blockquote boundaries, but join wrapped lines.
      if (/^([-*+]|\d+\.)\s/.test(line) || line.startsWith('|') || line.startsWith('>')) {
        finishParagraph()
      } else {
        paragraphLines.push(line)
      }
    }
  }
  finishParagraph()

  const messageIndex = Number.isInteger(meta.messageIndex) ? meta.messageIndex : -1
  const entryId = meta.entryId == null ? null : String(meta.entryId)
  const anchor = entryId ?? `m${messageIndex}`
  const items = []
  headings.forEach((heading, index) => {
    items.push({
      id: `heading:${anchor}:${index}`,
      kind: 'heading',
      level: heading.level,
      label: heading.label,
      entryId,
      messageIndex,
    })
  })
  if (items.length === 0 && paragraph) {
    items.push({
      id: `paragraph:${anchor}:0`,
      kind: 'paragraph',
      label: paragraph,
      entryId,
      messageIndex,
    })
  }
  return items
}

export function countUserTurns(messages = []) {
  if (!Array.isArray(messages)) return 0
  let count = 0
  for (const message of messages) {
    if (isObject(message) && message.role === 'user') count += 1
  }
  return count
}

export function extractMinimapOutline(messages = [], options = {}) {
  const list = Array.isArray(messages) ? messages : []
  const maxItems = Number.isFinite(options.maxItems) && options.maxItems > 0
    ? Math.floor(options.maxItems)
    : 400
  const items = []
  list.forEach((message, messageIndex) => {
    if (!isObject(message)) return
    const entryId = message.entryId != null
      ? String(message.entryId)
      : (message.id != null ? String(message.id) : null)
    const text = messageTextForOutline(message)
    if (message.role === 'user') {
      const label = collapseOutlineText(text)
      if (!label) return
      items.push({
        id: `user:${entryId ?? `m${messageIndex}`}:${messageIndex}`,
        kind: 'user',
        label,
        entryId,
        messageIndex,
      })
      return
    }
    if (message.role === 'assistant') {
      items.push(...extractAssistantOutline(text, { entryId, messageIndex }))
    }
  })
  const trimmed = items.length > maxItems ? items.slice(items.length - maxItems) : items
  return {
    items: trimmed,
    turnCount: countUserTurns(list),
    truncated: items.length > maxItems,
  }
}
