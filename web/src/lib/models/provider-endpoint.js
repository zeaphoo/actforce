/**
 * Shared pure helpers for connecting a single provider endpoint.
 *
 * Base URL normalization mirrors the ActForce server's
 * `normalize_base_url_strict` / `normalize_provider_base_url` semantics so the
 * browser can validate and reuse an existing provider before submitting. The
 * server remains the source of truth and normalizes again transactionally.
 */

export function isRecord(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function cleanString(value) {
  return typeof value === 'string' && value.trim() ? value.trim() : ''
}

/** Only local/loopback hosts are considered "local" for warnings and overview. */
export function isLoopbackHost(hostname) {
  const host = String(hostname || '').trim().toLowerCase().replace(/^\[|\]$/g, '')
  if (!host) return false
  if (host === 'localhost' || host === '::1') return true
  return /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host)
}

/** Strict base URL normalization matching the backend. */
export function normalizeBaseUrl(raw) {
  const trimmed = String(raw == null ? '' : raw).trim()
  if (!trimmed) return null
  if (/[\s\u0000-\u001f\u007f]/.test(trimmed)) return null
  if (trimmed.includes('?') || trimmed.includes('#') || trimmed.includes('\\')) return null
  const schemeMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*):\/\//.exec(trimmed)
  if (!schemeMatch) return null
  const scheme = schemeMatch[1].toLowerCase()
  if (scheme !== 'http' && scheme !== 'https') return null

  const rest = trimmed.slice(schemeMatch[0].length)
  if (!rest) return null
  const slash = rest.indexOf('/')
  const authority = slash === -1 ? rest : rest.slice(0, slash)
  let path = slash === -1 ? '' : rest.slice(slash)
  if (!authority) return null
  if (authority.includes('@')) return null

  let host
  let portRaw = null
  if (authority.startsWith('[')) {
    const close = authority.indexOf(']')
    if (close === -1) return null
    const inner = authority.slice(1, close)
    if (!inner || /[\s\u0000-\u001f\u007f]/.test(inner)) return null
    const remainder = authority.slice(close + 1)
    if (remainder) {
      if (!remainder.startsWith(':')) return null
      portRaw = remainder.slice(1)
    }
    host = `[${inner.toLowerCase()}]`
  } else {
    const parts = authority.split(':')
    if (parts.length > 2) return null
    host = parts[0].toLowerCase()
    if (!host) return null
    if (/[\s\u0000-\u001f\u007f]/.test(host)) return null
    portRaw = parts.length === 2 ? parts[1] : null
  }

  let port = null
  if (portRaw !== null) {
    if (!/^\d+$/.test(portRaw)) return null
    const parsed = Number(portRaw)
    if (!Number.isInteger(parsed) || parsed <= 0 || parsed > 65535) return null
    const defaultPort = scheme === 'http' ? 80 : 443
    if (parsed !== defaultPort) port = String(parsed)
  }

  path = path.replace(/\/+$/, '')
  return `${scheme}://${host}${port ? `:${port}` : ''}${path}`
}

export function normalizeProviderBaseUrl(api, raw) {
  const normalized = normalizeBaseUrl(raw)
  if (!normalized) return null
  if (api === 'anthropic-messages' && normalized.endsWith('/v1')) {
    return normalized.slice(0, -3).replace(/\/+$/, '')
  }
  return normalized
}

export function analyzeBaseUrl(raw) {
  const trimmed = String(raw == null ? '' : raw).trim()
  if (!trimmed) return { ok: false, reason: 'empty' }
  const schemeMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*):\/\//.exec(trimmed)
  if (schemeMatch) {
    const scheme = schemeMatch[1].toLowerCase()
    if (scheme !== 'http' && scheme !== 'https') return { ok: false, reason: 'scheme' }
  }
  const normalized = normalizeBaseUrl(trimmed)
  if (!normalized) return { ok: false, reason: 'invalid' }
  let url
  try {
    url = new URL(normalized)
  } catch {
    return { ok: false, reason: 'invalid' }
  }
  const hostname = url.hostname
  return {
    ok: true,
    info: {
      normalized,
      hostname,
      loopback: isLoopbackHost(hostname),
      plainHttp: url.protocol === 'http:',
    },
  }
}

export function isLoopbackUrl(raw) {
  const analysis = analyzeBaseUrl(raw)
  return analysis.ok && analysis.info.loopback
}

export function baseUrlsEqual(left, right, api) {
  if (!left || !right) return false
  const normalize = (value) => (api ? normalizeProviderBaseUrl(api, value) : normalizeBaseUrl(value))
  const normalizedLeft = normalize(left)
  const normalizedRight = normalize(right)
  return normalizedLeft !== null && normalizedLeft === normalizedRight
}

export function findProviderByBaseUrl(existing, baseUrl, api) {
  if (!Array.isArray(existing) || !baseUrl) return undefined
  const normalized = api ? normalizeProviderBaseUrl(api, baseUrl) : normalizeBaseUrl(baseUrl)
  if (!normalized) return undefined
  return existing.find((provider) => {
    if (!provider || typeof provider !== 'object') return false
    if (api && provider.api && provider.api !== api) return false
    const providerUrl = provider.base_url ?? provider.baseUrl ?? ''
    const providerApi = api || provider.api
    const candidate = providerApi
      ? normalizeProviderBaseUrl(providerApi, providerUrl)
      : normalizeBaseUrl(providerUrl)
    return candidate !== null && candidate === normalized
  })
}

/** Matches the server's slug style: ASCII alphanumerics with dash separators. */
export function slugifyProviderId(raw) {
  let out = ''
  let separator = false
  for (const ch of String(raw == null ? '' : raw).trim()) {
    if (/^[a-zA-Z0-9]$/.test(ch)) {
      out += ch.toLowerCase()
      separator = false
    } else if (out && !separator) {
      out += '-'
      separator = true
    }
  }
  const trimmed = out.replace(/^-+|-+$/g, '')
  return trimmed || 'provider'
}

export function uniqueProviderId(base, existingIds) {
  const taken = new Set([...(existingIds || [])].map(String))
  const normalizedBase = String(base || 'provider')
  if (!taken.has(normalizedBase)) return normalizedBase
  let suffix = 2
  while (taken.has(`${normalizedBase}-${suffix}`)) suffix += 1
  return `${normalizedBase}-${suffix}`
}

/** Default display name from a URL's hostname (IPv6 brackets stripped). */
export function defaultProviderNameFromUrl(raw) {
  const analysis = analyzeBaseUrl(raw)
  if (!analysis.ok) return 'custom'
  const hostname = analysis.info.hostname.replace(/^\[|\]$/g, '').trim()
  return hostname || 'custom'
}

export function uniqueProviderName(base, existing) {
  const taken = new Set()
  for (const provider of existing || []) {
    if (typeof provider === 'string') {
      if (provider.trim()) taken.add(provider.trim().toLowerCase())
      continue
    }
    if (!provider || typeof provider !== 'object') continue
    if (typeof provider.id === 'string' && provider.id.trim()) taken.add(provider.id.trim().toLowerCase())
    if (typeof provider.name === 'string' && provider.name.trim()) taken.add(provider.name.trim().toLowerCase())
  }
  const clean = String(base == null ? '' : base).trim() || 'custom'
  if (!taken.has(clean.toLowerCase())) return clean
  let suffix = 2
  while (taken.has(`${clean}-${suffix}`.toLowerCase())) suffix += 1
  return `${clean}-${suffix}`
}

/**
 * Remove literal credential values and token-shaped fragments from error text
 * before it reaches the UI.
 */
export function sanitizeSecretMessage(message, secrets) {
  let out = String(message == null ? '' : message)
  const list = Array.isArray(secrets) ? secrets : [secrets]
  for (const raw of list) {
    const secret = String(raw == null ? '' : raw).trim()
    if (secret.length < 3) continue
    if (!out.includes(secret)) continue
    out = out.split(secret).join('***')
  }
  out = out.replace(/\bBearer\s+[A-Za-z0-9._~+/-]+=*/gi, 'Bearer ***')
  out = out.replace(
    /\b(api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|token|secret|password)\s*([:=])\s*([^\s,;]+)/gi,
    '$1$2***',
  )
  out = out.replace(
    /"(api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|token|secret|password)"\s*:\s*"[^"]*"/gi,
    '"$1":"***"',
  )
  out = out.replace(/\bsk-[A-Za-z0-9_-]{6,}\b/g, '***')
  return out
}

const CREDENTIAL_KEY = /^(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|token|secret|password|authorization|apiKey|accessToken|refreshToken|clientSecret)$/i

function collectSecrets(value, out, depth = 0) {
  if (value == null || depth > 6) return
  if (typeof value === 'string') return
  if (Array.isArray(value)) {
    for (const item of value) collectSecrets(item, out, depth + 1)
    return
  }
  if (typeof value !== 'object') return
  for (const [key, item] of Object.entries(value)) {
    if (CREDENTIAL_KEY.test(key)) {
      if (typeof item === 'string' && item.trim()) out.add(item.trim())
      else collectSecrets(item, out, depth + 1)
    } else if (key.toLowerCase() === 'headers' && isRecord(item)) {
      for (const [headerKey, headerValue] of Object.entries(item)) {
        if (/^(?:authorization|x-api-key|api-key)$/i.test(headerKey) && typeof headerValue === 'string') {
          out.add(headerValue.trim())
          const bearer = /^Bearer\s+(.+)$/i.exec(headerValue.trim())
          if (bearer && bearer[1]) out.add(bearer[1].trim())
        }
      }
    } else if (item && typeof item === 'object') {
      collectSecrets(item, out, depth + 1)
    }
  }
}

export function collectSecretValues(value, extra) {
  const out = new Set()
  collectSecrets(value, out)
  for (const raw of Array.isArray(extra) ? extra : [extra]) {
    const secret = String(raw == null ? '' : raw).trim()
    if (secret) out.add(secret)
  }
  return [...out]
}

const MODEL_FIELD_ALIASES = {
  modelId: ['modelId', 'model_id', 'id'],
  baseUrl: ['baseUrl', 'base_url'],
  inputLimits: ['inputLimits', 'input_limits'],
  contextWindow: ['contextWindow', 'context_window'],
  maxTokens: ['maxTokens', 'max_tokens'],
  costTiers: ['costTiers', 'cost_tiers'],
  thinkingLevelMap: ['thinkingLevelMap', 'thinking_level_map'],
  isEnabled: ['isEnabled', 'is_enabled'],
  sortOrder: ['sortOrder', 'sort_order'],
}

function firstPresent(source, keys) {
  for (const key of keys) {
    if (Object.prototype.hasOwnProperty.call(source, key) && source[key] !== undefined) {
      return source[key]
    }
  }
  return undefined
}

/** Convert an ImportModel/DiscoveredModel/manual draft object to ConnectModelInput. */
export function normalizeConnectModel(model) {
  if (typeof model === 'string') {
    const id = model.trim()
    return id ? { modelId: id } : null
  }
  if (!isRecord(model)) return null
  const id = cleanString(firstPresent(model, MODEL_FIELD_ALIASES.modelId))
  if (!id) return null
  const out = { modelId: id }
  for (const [field, keys] of Object.entries(MODEL_FIELD_ALIASES)) {
    if (field === 'modelId') continue
    const value = firstPresent(model, keys)
    if (value === undefined || value === null || value === '') continue
    out[field] = value
  }
  if (typeof model.name === 'string' && model.name.trim()) out.name = model.name.trim()
  if (typeof model.api === 'string' && model.api.trim()) out.api = model.api.trim()
  if (typeof model.reasoning === 'boolean') out.reasoning = model.reasoning
  if (Array.isArray(model.input)) out.input = model.input.filter((item) => typeof item === 'string')
  if (isRecord(model.cost)) out.cost = model.cost
  if (isRecord(model.headers)) out.headers = model.headers
  if (isRecord(model.compat)) out.compat = model.compat
  return out
}

export function normalizeConnectModels(models) {
  const out = []
  const seen = new Set()
  for (const raw of Array.isArray(models) ? models : []) {
    const model = normalizeConnectModel(raw)
    if (!model || seen.has(model.modelId)) continue
    seen.add(model.modelId)
    out.push(model)
  }
  return out
}

export function parseConnectProviderResponse(value) {
  if (!isRecord(value)) return null
  const providerId = cleanString(value.providerId ?? value.provider_id)
  if (!providerId) return null
  const rawStatus = value.status
  const status = rawStatus === 'merged' ? 'merged' : rawStatus === 'created' ? 'created' : null
  if (!status) return null
  const provider = isRecord(value.provider) ? value.provider : undefined
  const summary = isRecord(value.summary) ? value.summary : undefined
  return {
    providerId,
    status,
    ...(provider ? { provider } : {}),
    ...(summary ? { summary } : {}),
  }
}
