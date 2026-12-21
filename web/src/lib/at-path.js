/**
 * Pure helpers for `@` file completion: token parsing around the caret,
 * path-based browse splitting, and safe insertion with quoting.
 */

function isBoundaryChar(char) {
  if (!char) return true
  if (/\s/.test(char)) return true
  return '([{<,;:"\''.includes(char)
}

function clampCaret(source, caret) {
  const value = Number.isFinite(Number(caret)) ? Number(caret) : source.length
  return Math.max(0, Math.min(source.length, value))
}

/**
 * Parse the `@token` under the caret. Returns `{ start, end, raw, query,
 * quoted }` or null. Emails like `name@example.com` are ignored because `@`
 * must follow whitespace/start/opening punctuation.
 */
export function parseAtToken(text, caret = String(text ?? '').length) {
  const source = String(text ?? '')
  const position = clampCaret(source, caret)
  const at = source.lastIndexOf('@', Math.max(0, position - 1))
  if (at < 0) return null
  if (at > 0 && !isBoundaryChar(source[at - 1])) return null
  if (position <= at) return null

  if (source[at + 1] === '"') {
    const close = source.indexOf('"', at + 2)
    if (close >= 0) {
      const end = close + 1
      if (position > end) return null
      const query = source.slice(at + 2, close)
      if (query.includes('\n') || query.includes('\r')) return null
      return {
        start: at,
        end,
        raw: source.slice(at, end),
        query,
        quoted: true,
      }
    }
    let lineEnd = source.indexOf('\n', at + 2)
    if (lineEnd < 0) lineEnd = source.length
    if (position > lineEnd) return null
    const query = source.slice(at + 2, position)
    if (query.includes('\r')) return null
    return {
      start: at,
      end: lineEnd,
      raw: source.slice(at, lineEnd),
      query,
      quoted: true,
    }
  }

  let end = at + 1
  while (end < source.length && !/\s/.test(source[end])) end += 1
  if (position > end) return null
  const query = source.slice(at + 1, Math.min(position, end))
  if (!query && position !== at + 1) return null
  return {
    start: at,
    end,
    raw: source.slice(at, end),
    query,
    quoted: false,
  }
}

/** True when a token query should list one directory instead of the index. */
export function isBrowseQuery(query) {
  const value = String(query ?? '')
  if (!value) return false
  return (
    value.includes('/')
    || value.includes('\\')
    || value === '.'
    || value === '..'
    || value === '~'
    || value.startsWith('~/')
    || value.startsWith('~\\')
    || /^[A-Za-z]:($|[\\/])/.test(value)
  )
}

/**
 * Split a browse query into the directory to request and the name prefix
 * being typed. `src/co` -> dir `src`, prefix `co`, baseDir `src/`.
 */
export function splitBrowseQuery(query) {
  const value = String(query ?? '')
  let slash = -1
  for (let index = value.length - 1; index >= 0; index -= 1) {
    if (value[index] === '/' || value[index] === '\\') {
      slash = index
      break
    }
  }
  if (slash < 0) {
    if (value === '.' || value === '..') {
      return { dir: value, prefix: '', baseDir: `${value}/`, sep: '/' }
    }
    if (value === '~') {
      return { dir: '~', prefix: '', baseDir: '~/', sep: '/' }
    }
    if (/^[A-Za-z]:$/.test(value)) {
      return { dir: value, prefix: '', baseDir: `${value}/`, sep: '/' }
    }
    return { dir: '.', prefix: value, baseDir: '', sep: '/' }
  }
  const sep = value[slash] === '\\' ? '\\' : '/'
  const dir = slash === 0 ? value[0] : value.slice(0, slash)
  const prefix = value.slice(slash + 1)
  const baseDir = value.slice(0, slash + 1)
  return { dir, prefix, baseDir, sep }
}

/** Join a typed directory prefix and completed entry name. */
export function joinBrowsePath(baseDir, name, isDir) {
  const base = String(baseDir ?? '').replace(/\\/g, '/')
  const cleanName = String(name ?? '').replace(/\\/g, '/')
  const joined = `${base}${cleanName}`
  return isDir && !joined.endsWith('/') ? `${joined}/` : joined
}

/** Format a completion path as an `@` mention, quoting paths with spaces. */
export function formatAtMention(path) {
  const value = String(path ?? '')
  if (/\s/.test(value)) return `@"${value}"`
  return `@${value}`
}

/**
 * Replace the active `@token` with a completion. Files get a trailing space so
 * the user can keep typing; directories keep the trailing `/` for nesting.
 */
export function insertAtCompletion(text, token, path, options = {}) {
  const source = String(text ?? '')
  if (!token) return { value: source, start: source.length, end: source.length }
  const appendSpace = options.appendSpace === true
  const mention = formatAtMention(path)
  const replacement = `${mention}${appendSpace ? ' ' : ''}`
  const value = source.slice(0, token.start) + replacement + source.slice(token.end)
  const caret = token.start + replacement.length
  return { value, start: caret, end: caret }
}
