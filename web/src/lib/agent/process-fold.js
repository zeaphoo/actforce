/**
 * How a turn's process details were opened by the reader, remembered across
 * mounts and page reloads. Ported from Pi Star's `process-fold.ts` for the
 * ActForce transcript.
 *
 * The states are `collapsed` (one summary line), `expanded` (every step) and
 * `peek` (the tail of the steps under a bounded height). The header chevron
 * toggles collapsed against the open family, so each entry keeps the last open
 * form beside the current state.
 *
 * The store is an LRU of recent turns, persisted to `localStorage` when it is
 * available; corrupt or blocked storage falls back to the in-memory map.
 */
export const PROCESS_FOLD_STORAGE_KEY = 'actforce:process-fold:v1'
export const MAX_PROCESS_FOLDS = 2000

/**
 * Scope a turn's fold key by its session. Temporary keys a live turn starts
 * under (`live::0`) are not unique across sessions, so an unscoped key could
 * restore another chat's fold.
 */
export function processFoldKey(sessionId, turnId) {
  return `${sessionId && sessionId.length > 0 ? sessionId : 'pending'}:${turnId}`
}

const OPEN_FORMS = new Set(['expanded', 'peek'])
const FOLD_STATES = new Set(['collapsed', 'expanded', 'peek'])

const folds = new Map()
let loaded = false

function getStorage() {
  try {
    const storage = globalThis.localStorage
    return storage && typeof storage.getItem === 'function' ? storage : null
  } catch {
    // Storage access can throw (disabled cookies, sandboxed frames).
    return null
  }
}

function isFoldState(value) {
  return FOLD_STATES.has(value)
}

function isOpenForm(value) {
  return OPEN_FORMS.has(value)
}

function trimToLimit() {
  while (folds.size > MAX_PROCESS_FOLDS) {
    const oldest = folds.keys().next().value
    if (oldest === undefined) break
    folds.delete(oldest)
  }
}

function loadFolds() {
  if (loaded) return
  loaded = true
  const storage = getStorage()
  if (!storage) return
  try {
    const raw = storage.getItem(PROCESS_FOLD_STORAGE_KEY)
    if (!raw) return
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return
    for (const item of parsed) {
      if (!Array.isArray(item) || item.length !== 2) continue
      const [key, entry] = item
      if (typeof key !== 'string' || !key || !entry || typeof entry !== 'object') continue
      const { fold, lastOpen } = entry
      if (!isFoldState(fold)) continue
      folds.set(key, {
        fold,
        lastOpen: fold === 'collapsed'
          ? (isOpenForm(lastOpen) ? lastOpen : 'expanded')
          : fold,
      })
    }
    trimToLimit()
  } catch {
    // Malformed JSON or blocked storage: start with no remembered folds.
  }
}

function saveFolds() {
  const storage = getStorage()
  if (!storage) return
  try {
    storage.setItem(PROCESS_FOLD_STORAGE_KEY, JSON.stringify([...folds]))
  } catch {
    // Private mode or a full quota should never break folding the chat.
  }
}

function touch(turnKey, entry) {
  folds.delete(turnKey)
  folds.set(turnKey, entry)
  trimToLimit()
}

export function recallProcessFold(turnKey) {
  loadFolds()
  const entry = folds.get(turnKey)
  if (entry === undefined) return undefined
  // Touch: the turn in view is the one least likely to be dropped next.
  touch(turnKey, entry)
  return entry.fold
}

/** The open form the header chevron returns to when a collapsed turn reopens. */
export function recallProcessFoldOpenForm(turnKey) {
  loadFolds()
  const entry = folds.get(turnKey)
  if (entry === undefined) return 'expanded'
  touch(turnKey, entry)
  return entry.lastOpen
}

export function rememberProcessFold(turnKey, fold) {
  loadFolds()
  const existing = folds.get(turnKey)
  folds.delete(turnKey)
  if (!turnKey) return
  const lastOpen = fold === 'collapsed'
    ? (existing?.lastOpen ?? 'expanded')
    : fold
  touch(turnKey, { fold, lastOpen })
  saveFolds()
}

/**
 * Move a remembered choice to the turn's canonical key when a live turn gains
 * its entry id (or a legacy unscoped key is upgraded). The current choice wins
 * when both exist, because it is the one the reader just made.
 */
export function migrateProcessFold(fromKey, toKey) {
  if (!fromKey || !toKey || fromKey === toKey) return
  loadFolds()
  const entry = folds.get(fromKey)
  if (!entry) return
  folds.delete(fromKey)
  touch(toKey, entry)
  saveFolds()
}
