/**
 * Checkpoint status/diff API helpers and a small module-level status cache so
 * multiple turn cards never request the same checkpoint revision twice.
 */

import { getRelativeFilePath, resolveLocalFilePath } from './artifacts.js'

const statusCache = new Map()

const STATUS_ALIASES = {
  a: 'added',
  add: 'added',
  added: 'added',
  new: 'added',
  d: 'deleted',
  del: 'deleted',
  delete: 'deleted',
  deleted: 'deleted',
  r: 'renamed',
  rename: 'renamed',
  renamed: 'renamed',
  copied: 'added',
  m: 'modified',
  modified: 'modified',
  typechanged: 'modified',
}

export function normalizeCheckpointStatusValue(raw) {
  const value = String(raw || 'modified').trim().toLowerCase()
  return STATUS_ALIASES[value] || 'modified'
}

export function normalizeCheckpointFile(file, cwd) {
  if (!file || typeof file !== 'object') return null
  const rawPath = file.filePath || file.path || file.relativePath
  if (typeof rawPath !== 'string' || !rawPath.trim()) return null
  const filePath = resolveLocalFilePath(rawPath, cwd) || rawPath
  const relative = typeof file.relativePath === 'string' && !file.relativePath.startsWith('/')
    ? file.relativePath
    : (typeof file.path === 'string' && !file.path.startsWith('/')
      ? file.path
      : getRelativeFilePath(filePath, cwd))
  const rawOriginal = file.originalPath
  const originalPath = typeof rawOriginal === 'string' && rawOriginal
    ? (resolveLocalFilePath(rawOriginal, cwd) || rawOriginal)
    : undefined
  return {
    filePath,
    relativePath: relative || filePath,
    path: relative || filePath,
    status: normalizeCheckpointStatusValue(file.status),
    ...(originalPath ? { originalPath } : {}),
    ...(file.missing === true ? { missing: true } : {}),
  }
}

export function normalizeCheckpointFiles(files, cwd) {
  if (!Array.isArray(files)) return []
  return files.map((file) => normalizeCheckpointFile(file, cwd)).filter(Boolean)
}

export function normalizeCheckpointStatus(data) {
  const source = data && typeof data === 'object' ? data : {}
  return {
    enabled: source.enabled === true,
    state: typeof source.state === 'string' ? source.state : null,
    rev: typeof source.rev === 'string' ? source.rev : null,
    base: typeof source.base === 'string' ? source.base : null,
    turn: Number.isFinite(source.turn) ? source.turn : null,
    files: Array.isArray(source.files) ? source.files : [],
    truncated: source.truncated === true,
    error: source.error || null,
  }
}

export function clearCheckpointCaches() {
  statusCache.clear()
}

export function loadCheckpointStatus(sessionId, rev, options = {}) {
  if (!sessionId || !rev) {
    return Promise.reject(new Error('loadCheckpointStatus requires sessionId and rev'))
  }
  const key = `${sessionId}\u0000${rev}`
  if (!options.force && statusCache.has(key)) return statusCache.get(key)
  const fetchFn = options.fetchImpl ?? globalThis.fetch
  if (typeof fetchFn !== 'function') {
    return Promise.reject(new Error('fetch is not available'))
  }
  const url = `/api/sessions/${encodeURIComponent(sessionId)}/checkpoints/status?rev=${encodeURIComponent(rev)}`
  const promise = (async () => {
    const response = await fetchFn(url, { signal: options.signal })
    const data = await response.json().catch(() => null)
    if (!response.ok) {
      const error = new Error(data?.message || data?.code || `HTTP ${response.status}`)
      error.status = response.status
      error.code = data?.code
      error.body = data
      throw error
    }
    return normalizeCheckpointStatus(data)
  })()
  statusCache.set(key, promise)
  promise.catch(() => {
    if (statusCache.get(key) === promise) statusCache.delete(key)
  })
  return promise
}

export async function loadCheckpointDiff(sessionId, params = {}, options = {}) {
  if (!sessionId) throw new Error('loadCheckpointDiff requires a sessionId')
  const fetchFn = options.fetchImpl ?? globalThis.fetch
  if (typeof fetchFn !== 'function') throw new Error('fetch is not available')
  const query = new URLSearchParams()
  if (params.from) query.set('from', params.from)
  if (params.to) query.set('to', params.to)
  if (params.path) query.set('path', params.path)
  query.set('mode', params.mode === 'split' ? 'split' : 'unified')
  const url = `/api/sessions/${encodeURIComponent(sessionId)}/checkpoints/diff?${query.toString()}`
  const response = await fetchFn(url, { signal: options.signal })
  const data = await response.json().catch(() => null)
  if (!response.ok) {
    const error = new Error(data?.message || data?.code || `HTTP ${response.status}`)
    error.status = response.status
    error.code = data?.code
    error.body = data
    throw error
  }
  return data || {}
}
