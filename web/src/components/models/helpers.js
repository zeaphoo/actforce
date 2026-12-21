export const API_OPTIONS = [
  { value: 'openai-completions', label: 'OpenAI Completions' },
  { value: 'openai-responses', label: 'OpenAI Responses' },
  { value: 'anthropic-messages', label: 'Anthropic Messages' },
]

export const THINKING_LEVELS = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']
export const UNSUPPORTED = '__unsupported__'

export const emptyProvider = {
  name: '',
  api: 'openai-completions',
  base_url: '',
  api_key: '',
  headers: [],
  compat: '{}',
  is_enabled: true,
}

export const emptyModel = {
  model_id: '',
  name: '',
  api: '',
  base_url: '',
  context_window: '',
  max_tokens: '',
  reasoning: false,
  image: false,
  is_enabled: true,
  headers: [],
  compat: '{}',
  cost_input: '',
  cost_output: '',
  cost_cache_read: '',
  cost_cache_write: '',
  thinking_map: {},
  image_max_bytes: '',
  cost_tiers: '{}',
}

export function parseJson(text, label) {
  const value = (text || '').trim()
  if (!value) return {}
  try {
    const parsed = JSON.parse(value)
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) return parsed
  } catch {}
  throw new Error(`${label} JSON invalid`)
}

export function parseJsonValue(text, label) {
  const value = (text || '').trim()
  if (!value) return {}
  try {
    return JSON.parse(value)
  } catch {}
  throw new Error(`${label} JSON invalid`)
}

export function headersToRows(headers) {
  if (!headers || typeof headers !== 'object' || Array.isArray(headers)) return []
  return Object.entries(headers).map(([key, value]) => ({
    key,
    value: typeof value === 'string' ? value : JSON.stringify(value),
  }))
}

export function rowsToHeaders(rows) {
  const out = {}
  for (const row of rows || []) {
    const key = (row.key || '').trim()
    if (key) out[key] = row.value ?? ''
  }
  return out
}

export function thinkingMapToForm(value) {
  const source = value && typeof value === 'object' && !Array.isArray(value) ? value : {}
  const out = {}
  for (const level of THINKING_LEVELS) {
    if (!Object.prototype.hasOwnProperty.call(source, level)) out[level] = ''
    else if (source[level] === null) out[level] = UNSUPPORTED
    else out[level] = String(source[level])
  }
  return out
}

export function thinkingMapFromForm(form) {
  const out = {}
  for (const level of THINKING_LEVELS) {
    const value = form?.[level]
    if (value === UNSUPPORTED) out[level] = null
    else if (typeof value === 'string' && value.trim()) out[level] = value.trim()
  }
  return out
}

export function imageMaxBytesFromModel(model) {
  const value = model?.input_limits?.images?.resize?.maxBytes
  return typeof value === 'number' ? String(value) : ''
}

export function formatTokens(value) {
  if (!value) return ''
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(value % 1_000_000 === 0 ? 0 : 1)}M`
  if (value >= 1_000) return `${Math.round(value / 1_000)}K`
  return String(value)
}

export function normalizedUrl(value) {
  return (value || '').trim().replace(/\/+$/, '').toLowerCase()
}

export function catalogModelToImport(model, provider, matchedPreset) {
  const payload = {
    model_id: model.model_id,
    name: model.name || undefined,
    reasoning: Boolean(model.reasoning),
    input: model.input?.length ? model.input : ['text'],
  }
  if (model.context_window) payload.context_window = model.context_window
  if (model.max_tokens) payload.max_tokens = model.max_tokens
  if (model.cost) payload.cost = model.cost
  if (model.cost_tiers) payload.cost_tiers = model.cost_tiers
  if (model.thinking_level_map) payload.thinking_level_map = model.thinking_level_map
  if (model.compat) payload.compat = model.compat
  if (model.api && model.api !== provider.api) payload.api = model.api
  if (model.base_url) {
    const providerUrl = normalizedUrl(provider.base_url)
    const catalogDefaultUrl = normalizedUrl(matchedPreset?.base_url)
    const keepCatalogBase = !catalogDefaultUrl || providerUrl === catalogDefaultUrl
    if (
      normalizedUrl(model.base_url) !== providerUrl
      && (keepCatalogBase || (model.api && model.api !== provider.api))
    ) {
      payload.base_url = model.base_url
    }
  }
  return payload
}

export function providerToForm(provider) {
  return {
    name: provider.name || '',
    api: provider.api || 'openai-completions',
    base_url: provider.base_url || '',
    api_key: '',
    headers: headersToRows(provider.headers),
    compat: JSON.stringify(provider.compat || {}, null, 2),
    is_enabled: Boolean(provider.is_enabled),
  }
}

export function modelToForm(model) {
  return {
    model_id: model.model_id || '',
    name: model.name || '',
    api: model.api || '',
    base_url: model.base_url || '',
    context_window: model.context_window ?? '',
    max_tokens: model.max_tokens ?? '',
    reasoning: Boolean(model.reasoning),
    image: Boolean(model.input?.includes('image')),
    is_enabled: Boolean(model.is_enabled),
    headers: headersToRows(model.headers),
    compat: JSON.stringify(model.compat || {}, null, 2),
    cost_input: model.cost?.input ?? '',
    cost_output: model.cost?.output ?? '',
    cost_cache_read: model.cost?.cacheRead ?? '',
    cost_cache_write: model.cost?.cacheWrite ?? '',
    thinking_map: thinkingMapToForm(model.thinking_level_map),
    image_max_bytes: imageMaxBytesFromModel(model),
    cost_tiers: model.cost?.tiers ? JSON.stringify(model.cost.tiers, null, 2) : '{}',
  }
}

export function providerModelStats(provider) {
  const models = provider?.models || []
  const enabled = models.filter((model) => model.is_enabled).length
  return { enabled, total: models.length }
}

export function modelAdvancedSummary(form) {
  const parts = []
  if (form.thinking_map && THINKING_LEVELS.some((level) => form.thinking_map[level])) parts.push('thinking')
  if (form.headers?.some((row) => (row.key || '').trim())) parts.push('headers')
  if (form.compat && form.compat.trim() !== '{}') parts.push('compat')
  if (form.image_max_bytes) parts.push('image')
  if (form.cost_tiers && form.cost_tiers.trim() !== '{}') parts.push('tiers')
  if (form.api || form.base_url) parts.push('override')
  return parts
}
