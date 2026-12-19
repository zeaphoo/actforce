export const DIRECTORY_SORT_KEY = 'actforce:directory-picker:sort'
export const DIRECTORY_SHOW_HIDDEN_KEY = 'actforce:directory-picker:show-hidden'

const collatorCache = new Map()

function collatorFor(locale) {
  let collator = collatorCache.get(locale)
  if (!collator) {
    collator = new Intl.Collator(locale, { sensitivity: 'base', numeric: true })
    collatorCache.set(locale, collator)
  }
  return collator
}

/** A copy of the entries in display order: names ascending, or newest first. */
export function sortDirectoryEntries(entries, sort, locale) {
  const collator = collatorFor(locale)
  return [...entries].sort((a, b) => {
    if (sort === 'modified') {
      const byModified = (b.modifiedMs ?? 0) - (a.modifiedMs ?? 0)
      if (byModified !== 0) return byModified
    }
    return collator.compare(a.name, b.name)
  })
}

/** Normalize separators and trailing slashes for path comparisons. */
function comparableDirectory(path) {
  const slashes = String(path || '').replace(/\\/g, '/')
  if (slashes === '') return ''
  const trimmed = slashes.replace(/\/+$/, '')
  return trimmed === '' ? '/' : trimmed
}

/**
 * Read the filter term for the folder shown from the path input.
 * Typing `/home/me/pro` while showing `/home/me` filters by `pro`, as does
 * typing `pro`; paths outside the shown folder filter nothing.
 */
export function directoryFilterText(input, currentPath) {
  const typed = String(input || '').trim()
  if (!typed || /[/\\]$/.test(typed)) return ''
  const shown = comparableDirectory(currentPath)
  const typedPath = comparableDirectory(typed)
  let rest
  if (shown === '' || shown === '/') {
    rest = typedPath.startsWith('/') ? typedPath.slice(1) : undefined
  } else if (typedPath === shown) {
    rest = ''
  } else if (typedPath.startsWith(`${shown}/`)) {
    rest = typedPath.slice(shown.length + 1)
  }
  if (rest === undefined) {
    if (
      typedPath.startsWith('/') ||
      typedPath === '~' ||
      typedPath.startsWith('~/') ||
      typedPath.startsWith('~\\') ||
      /^[A-Za-z]:($|\/)/.test(typedPath)
    ) {
      return ''
    }
    rest = typedPath
  }
  const first = (rest.split('/')[0] ?? '')
  return first === '.' || first === '..' ? '' : first
}

/** Entries whose names contain `query`, case-insensitively. */
export function filterDirectoryEntries(entries, query) {
  const needle = String(query || '').trim().toLowerCase()
  if (!needle) return [...entries]
  return entries.filter((entry) => entry.name.toLowerCase().includes(needle))
}

/** Compact modification time: today's clock time, else the date. */
export function formatDirectoryModified(modifiedMs, locale, now = new Date()) {
  if (modifiedMs === null || modifiedMs === undefined || !Number.isFinite(Number(modifiedMs))) {
    return ''
  }
  const date = new Date(Number(modifiedMs))
  if (Number.isNaN(date.getTime())) return ''
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate()
  if (sameDay) {
    return new Intl.DateTimeFormat(locale, { hour: '2-digit', minute: '2-digit' }).format(date)
  }
  if (date.getFullYear() === now.getFullYear()) {
    return new Intl.DateTimeFormat(locale, { month: '2-digit', day: '2-digit' }).format(date)
  }
  return new Intl.DateTimeFormat(locale, {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
  }).format(date)
}

export function loadDirectoryPickerPrefs(storage = typeof window !== 'undefined' ? window.localStorage : null) {
  let showHidden = false
  let sort = 'name'
  try {
    if (storage) {
      showHidden = storage.getItem(DIRECTORY_SHOW_HIDDEN_KEY) === 'true'
      sort = storage.getItem(DIRECTORY_SORT_KEY) === 'modified' ? 'modified' : 'name'
    }
  } catch {
    // best effort
  }
  return { showHidden, sort }
}

export function saveDirectoryPickerPrefs(patch, storage = typeof window !== 'undefined' ? window.localStorage : null) {
  try {
    if (!storage) return
    if (Object.prototype.hasOwnProperty.call(patch, 'showHidden')) {
      storage.setItem(DIRECTORY_SHOW_HIDDEN_KEY, String(Boolean(patch.showHidden)))
    }
    if (Object.prototype.hasOwnProperty.call(patch, 'sort')) {
      storage.setItem(DIRECTORY_SORT_KEY, patch.sort === 'modified' ? 'modified' : 'name')
    }
  } catch {
    // Storage can be blocked; preferences simply fall back to defaults.
  }
}

export function directoryBaseName(path) {
  const trimmed = String(path || '').trim().replace(/[\\/]+$/, '')
  if (!trimmed) return ''
  const parts = trimmed.split(/[\\/]/)
  return parts[parts.length - 1] || trimmed
}
