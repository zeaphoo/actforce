/**
 * Safety/performance helpers for Markdown rendering: URL protocol filtering,
 * long-message detection and plain-text chunking.
 */

export const MAX_MARKDOWN_CHARS = 100_000
export const LONG_TEXT_CHUNK_CHARS = 40_000

const CONTROL_CHARS = /[\u0000-\u001f\u007f]/
const IMAGE_DATA_URL = /^data:image\/(?:png|jpe?g|gif|webp|bmp);base64,[a-z0-9+/=\s]+$/i

function compactUrlForSchemeCheck(raw) {
  return raw.replace(/[\u0000-\u001f\u007f\s]+/g, '').toLowerCase()
}

export function sanitizeMarkdownUrl(url, kind = 'link') {
  const raw = String(url ?? '').trim()
  if (!raw) return ''
  if (CONTROL_CHARS.test(raw)) return ''
  const compact = compactUrlForSchemeCheck(raw)
  if (compact.startsWith('javascript:') || compact.startsWith('vbscript:')) return ''
  if (compact.startsWith('data:')) {
    if (kind === 'image' && IMAGE_DATA_URL.test(raw)) return raw
    return ''
  }
  const scheme = raw.match(/^([a-zA-Z][a-zA-Z0-9+.-]*):/)
  if (scheme) {
    const name = scheme[1].toLowerCase()
    const allowed = kind === 'image'
      ? ['http', 'https']
      : ['http', 'https', 'mailto', 'tel']
    if (!allowed.includes(name)) return ''
  }
  return raw
}

export function isExternalMarkdownUrl(url) {
  return /^(?:https?:)?\/\//i.test(String(url ?? '').trim())
}

export function shouldUsePlainText(text, maxChars = MAX_MARKDOWN_CHARS) {
  return String(text ?? '').length > maxChars
}

/** Split long text into display chunks, preferring newline boundaries. */
export function splitLongTextChunks(text, chunkChars = LONG_TEXT_CHUNK_CHARS) {
  const source = String(text ?? '')
  const size = Math.max(1, Number.isFinite(chunkChars) ? Math.floor(chunkChars) : LONG_TEXT_CHUNK_CHARS)
  if (!source) return ['']
  if (source.length <= size) return [source]
  const chunks = []
  let start = 0
  while (start < source.length) {
    let end = Math.min(source.length, start + size)
    if (end < source.length) {
      const newline = source.lastIndexOf('\n', end)
      if (newline >= start + Math.floor(size / 2)) {
        end = newline + 1
      } else {
        const code = source.charCodeAt(end - 1)
        if (code >= 0xd800 && code <= 0xdbff) end -= 1
      }
    }
    if (end <= start) end = Math.min(source.length, start + size)
    chunks.push(source.slice(start, end))
    start = end
  }
  return chunks
}
