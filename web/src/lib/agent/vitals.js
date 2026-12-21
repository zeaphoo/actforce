/**
 * Pure helpers for context usage, model fallback, session vitals and tool
 * presets. Framework-free so node --test covers the UI data transforms.
 */

function isObject(value) {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export function toFiniteNumber(value) {
  if (typeof value === 'number' && Number.isFinite(value)) return value
  if (typeof value === 'string' && value.trim()) {
    const parsed = Number(value)
    if (Number.isFinite(parsed)) return parsed
  }
  return null
}

/** Normalize backend/model context usage into { tokens, contextWindow, percent }. */
export function normalizeContextUsage(value) {
  if (!isObject(value)) return null
  const tokens = toFiniteNumber(
    value.tokens ?? value.contextTokens ?? value.context_tokens ?? value.usedTokens,
  )
  const contextWindow = toFiniteNumber(
    value.contextWindow ?? value.context_window ?? value.window,
  )
  if (tokens === null && contextWindow === null) return null
  const used = tokens !== null && tokens >= 0 ? Math.round(tokens) : 0
  const window = contextWindow !== null && contextWindow > 0
    ? Math.round(contextWindow)
    : 0
  let percent = toFiniteNumber(value.percent)
  if (percent === null && window > 0) percent = (used / window) * 100
  if (percent !== null && percent < 0) percent = 0
  return {
    tokens: used,
    contextWindow: window,
    percent: percent === null ? null : percent,
  }
}

/** Compact token count for dense composer labels (1234 -> 1.2k). */
export function formatTokenCount(value) {
  const number = toFiniteNumber(value)
  if (number === null) return '0'
  const abs = Math.abs(number)
  if (abs < 1000) return String(Math.round(number))
  if (abs < 1_000_000) {
    const scaled = number / 1000
    return `${scaled >= 100 || Number.isInteger(scaled) ? scaled.toFixed(0) : scaled.toFixed(1)}k`
  }
  const scaled = number / 1_000_000
  return `${scaled >= 100 || Number.isInteger(scaled) ? scaled.toFixed(0) : scaled.toFixed(1)}M`
}

/** Format context usage as a compact `percent · tokens / contextWindow` label. */
export function formatContextUsage(contextUsage) {
  const usage = normalizeContextUsage(contextUsage)
  if (!usage) return ''
  const percent = usage.percent === null ? '?' : `${usage.percent.toFixed(0)}%`
  if (!usage.contextWindow) return `${percent} · ${formatTokenCount(usage.tokens)}`
  return `${percent} · ${formatTokenCount(usage.tokens)} / ${formatTokenCount(usage.contextWindow)}`
}

export function contextUsageTone(percent, { warning = 80, danger = 95 } = {}) {
  const value = toFiniteNumber(percent)
  if (value === null) return 'normal'
  if (value >= danger) return 'danger'
  if (value >= warning) return 'warning'
  return 'normal'
}

/** Cache hit rate = cacheRead / (input + cacheWrite + cacheRead). */
export function cacheHitRate(tokens) {
  if (!isObject(tokens)) return null
  const input = toFiniteNumber(tokens.input) || 0
  const cacheRead = toFiniteNumber(tokens.cacheRead ?? tokens.cache_read) || 0
  const cacheWrite = toFiniteNumber(tokens.cacheWrite ?? tokens.cache_write) || 0
  const total = input + cacheRead + cacheWrite
  if (total <= 0 || cacheRead <= 0) return null
  return (cacheRead / total) * 100
}

export function formatCacheHitRate(tokens) {
  const rate = cacheHitRate(tokens)
  return rate === null ? '—' : `${rate.toFixed(1)}%`
}

export function formatCost(cost) {
  const value = toFiniteNumber(cost)
  if (value === null || value <= 0) return '$0.00'
  return `$${value.toFixed(4)}`
}

export function formatDurationMs(value) {
  const ms = toFiniteNumber(value)
  if (ms === null || ms <= 0) return ''
  const seconds = Math.floor(ms / 1000)
  if (seconds < 60) return `${seconds}s`
  const minutes = Math.floor(seconds / 60)
  const restSeconds = seconds % 60
  if (minutes < 60) return `${minutes}m ${restSeconds}s`
  const hours = Math.floor(minutes / 60)
  return `${hours}h ${minutes % 60}m`
}

/** Backend tool presets understood by `setTools` / ToolFilter. */
export const TOOL_PRESET_VALUES = Object.freeze([
  'configured',
  'default',
  'full',
  'all',
  'readonly',
  'none',
])

export function normalizeToolPreset(value) {
  if (typeof value !== 'string') return null
  const raw = value.trim().toLowerCase()
  if (!raw) return null
  if (raw === 'read-only' || raw === 'readonly') return 'readonly'
  if (raw === 'config' || raw === 'configured') return 'configured'
  if (raw === 'default' || raw === 'full' || raw === 'all' || raw === 'none') return raw
  return raw
}

/**
 * Collapse backend-compatible preset aliases into the three choices shown in
 * the composer UI. `configured` / `default` / `full` / `all` all expose the
 * full available tool set in the current ToolFilter, so they are duplicates
 * from a user's perspective.
 */
export function canonicalToolPreset(value) {
  const normalized = normalizeToolPreset(value)
  if (normalized === 'readonly' || normalized === 'none') return normalized
  return 'all'
}

/** Normalize a persisted `{preset, tools}` selection. */
export function normalizeToolSelection(selection) {
  if (!isObject(selection)) return null
  const tools = Array.isArray(selection.tools)
    ? [...new Set(selection.tools.filter((name) => typeof name === 'string' && name))]
    : []
  const preset = normalizeToolPreset(selection.preset)
  return { preset, tools }
}

/** Normalize one getTools tool entry. */
export function normalizeToolEntry(tool, activeNames = null) {
  if (!isObject(tool)) return null
  const name = typeof tool.name === 'string' ? tool.name : ''
  if (!name) return null
  const active = typeof tool.active === 'boolean'
    ? tool.active
    : (activeNames ? activeNames.includes(name) : false)
  return {
    name,
    description: typeof tool.description === 'string' ? tool.description : '',
    active,
    ...(isObject(tool.parameters) ? { parameters: tool.parameters } : {}),
  }
}

/**
 * Normalize `getTools` responses across the current `{all, active, preset}`
 * shape and the legacy array shape.
 */
export function normalizeToolsResponse(response) {
  const source = isObject(response) && isObject(response.data) ? response.data : response
  if (Array.isArray(source)) {
    const all = source.map((tool) => normalizeToolEntry(tool)).filter(Boolean)
    return {
      all,
      active: all.filter((tool) => tool.active).map((tool) => tool.name),
      preset: null,
    }
  }
  if (!isObject(source)) return { all: [], active: [], preset: null }
  const rawAll = Array.isArray(source.all)
    ? source.all
    : (Array.isArray(source.tools) ? source.tools : [])
  const active = Array.isArray(source.active)
    ? source.active.filter((name) => typeof name === 'string' && name)
    : rawAll.filter((tool) => tool?.active === true).map((tool) => tool.name).filter(Boolean)
  const activeSet = new Set(active)
  const all = rawAll
    .map((tool) => normalizeToolEntry(tool, activeSet))
    .filter(Boolean)
    .map((tool) => ({ ...tool, active: activeSet.has(tool.name) || tool.active }))
  return {
    all,
    active: [...new Set(active)],
    preset: normalizeToolPreset(source.preset),
  }
}

/**
 * Merge a `setTools` response into an existing getTools snapshot without
 * losing the `all` definitions (the command only returns active/preset).
 */
export function mergeToolsResult(previous, response) {
  const base = normalizeToolsResponse(previous)
  const source = isObject(response) && isObject(response.data) ? response.data : response
  if (!isObject(source)) return base
  const nextActive = Array.isArray(source.active)
    ? source.active.filter((name) => typeof name === 'string' && name)
    : (Array.isArray(source.tools)
      ? source.tools.filter((name) => typeof name === 'string' && name)
      : base.active)
  const activeSet = new Set(nextActive)
  const preset = normalizeToolPreset(source.preset ?? base.preset)
  return {
    all: base.all.map((tool) => ({ ...tool, active: activeSet.has(tool.name) })),
    active: [...activeSet],
    preset,
  }
}
