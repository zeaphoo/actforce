/**
 * Static provider catalog metadata and the pure region/ordering helpers built
 * on top of it (ActForce §D3).
 *
 * The catalog never decides which providers exist: backend provider presets
 * are the source of truth. Metadata only annotates known provider ids with a
 * tier per region, ordering, localized tagline key, links and preferred model
 * ids. Unknown/new ids fall back to `extended` and remain searchable.
 *
 * Region preference is explicit (`auto` / `cn` / `intl`). `auto` only derives
 * from the UI locale (`zh*` -> cn, anything else -> intl) and never reads IP,
 * timezone or network state.
 */

export const PROVIDER_REGION_STORAGE_KEY = 'actforce:provider-region-preference:v1'
export const DEFAULT_RECOMMENDED_LIMIT = 8

const FALLBACK_ORDER = Number.MAX_SAFE_INTEGER
const TIER_RANK = { recommended: 0, common: 1, extended: 2 }
const SEARCH_GROUP_ORDER = ['current-recommended', 'current-common', 'other-region', 'extended']

const SEEDS = {
  // Mainland China recommendations.
  deepseek: {
    cn: ['recommended', 1],
    intl: ['common', 1],
    regions: ['cn'],
    tagline: 'models.providerTagline.deepseek',
    keyUrl: 'https://platform.deepseek.com/api_keys',
    docsUrl: 'https://api-docs.deepseek.com/',
    recommendedModels: ['deepseek-chat', 'deepseek-reasoner'],
  },
  'moonshotai-cn': {
    cn: ['recommended', 2],
    regions: ['cn'],
    tagline: 'models.providerTagline.moonshotai-cn',
    keyUrl: 'https://platform.moonshot.cn/console/api-keys',
    docsUrl: 'https://platform.moonshot.cn/docs',
    recommendedModels: ['kimi-k2.5', 'kimi-k2-0905-preview'],
  },
  'kimi-coding': {
    cn: ['recommended', 3],
    intl: ['common', 2],
    regions: ['cn'],
    tagline: 'models.providerTagline.kimi-coding',
    keyUrl: 'https://platform.moonshot.cn/console/api-keys',
    docsUrl: 'https://platform.moonshot.cn/docs',
    recommendedModels: ['kimi-k2.5', 'kimi-k2-turbo-preview'],
  },
  'zai-coding-cn': {
    cn: ['recommended', 4],
    regions: ['cn'],
    tagline: 'models.providerTagline.zai-coding-cn',
    keyUrl: 'https://docs.z.ai/',
    docsUrl: 'https://docs.z.ai/',
    recommendedModels: ['glm-4.6', 'glm-4.5-air'],
  },
  'qwen-token-plan-cn': {
    cn: ['recommended', 5],
    regions: ['cn'],
    tagline: 'models.providerTagline.qwen-token-plan-cn',
    keyUrl: 'https://bailian.console.aliyun.com/',
    docsUrl: 'https://help.aliyun.com/zh/model-studio/',
    recommendedModels: ['qwen3-coder-plus', 'qwen3-max'],
  },
  'minimax-cn': {
    cn: ['recommended', 6],
    regions: ['cn'],
    tagline: 'models.providerTagline.minimax-cn',
    keyUrl: 'https://platform.minimaxi.com/user-center/basic-information/interface-key',
    docsUrl: 'https://platform.minimaxi.com/document/guides',
    recommendedModels: ['MiniMax-M2', 'MiniMax-Text-01'],
  },
  'xiaomi-token-plan-cn': {
    cn: ['recommended', 7],
    regions: ['cn'],
    tagline: 'models.providerTagline.xiaomi-token-plan-cn',
    keyUrl: 'https://platform.xiaomimimo.com/',
    docsUrl: 'https://platform.xiaomimimo.com/docs',
    recommendedModels: ['mimo-v2-flash', 'mimo-v2-pro'],
  },

  // International recommendations.
  openai: {
    intl: ['recommended', 1],
    cn: ['common', 1],
    regions: ['intl'],
    tagline: 'models.providerTagline.openai',
    keyUrl: 'https://platform.openai.com/api-keys',
    docsUrl: 'https://platform.openai.com/docs',
    recommendedModels: ['gpt-5', 'gpt-5-mini'],
  },
  anthropic: {
    intl: ['recommended', 2],
    cn: ['common', 2],
    regions: ['intl'],
    tagline: 'models.providerTagline.anthropic',
    keyUrl: 'https://console.anthropic.com/settings/keys',
    docsUrl: 'https://docs.anthropic.com/',
    recommendedModels: ['claude-sonnet-4-5', 'claude-opus-4-1'],
  },
  google: {
    intl: ['recommended', 3],
    cn: ['common', 3],
    regions: ['intl'],
    tagline: 'models.providerTagline.google',
    keyUrl: 'https://aistudio.google.com/apikey',
    docsUrl: 'https://ai.google.dev/gemini-api/docs',
    recommendedModels: ['gemini-2.5-pro', 'gemini-2.5-flash'],
  },
  openrouter: {
    intl: ['recommended', 4],
    cn: ['common', 4],
    regions: ['intl'],
    tagline: 'models.providerTagline.openrouter',
    keyUrl: 'https://openrouter.ai/keys',
    docsUrl: 'https://openrouter.ai/docs',
    recommendedModels: ['openai/gpt-5', 'anthropic/claude-sonnet-4.5'],
  },
  xai: {
    intl: ['recommended', 5],
    regions: ['intl'],
    tagline: 'models.providerTagline.xai',
    keyUrl: 'https://console.x.ai/',
    docsUrl: 'https://docs.x.ai/',
    recommendedModels: ['grok-4', 'grok-code-fast-1'],
  },
  groq: {
    intl: ['recommended', 6],
    regions: ['intl'],
    tagline: 'models.providerTagline.groq',
    keyUrl: 'https://console.groq.com/keys',
    docsUrl: 'https://console.groq.com/docs',
    recommendedModels: ['llama-3.3-70b-versatile', 'openai/gpt-oss-120b'],
  },
  mistral: {
    intl: ['recommended', 7],
    regions: ['intl'],
    tagline: 'models.providerTagline.mistral',
    keyUrl: 'https://console.mistral.ai/api-keys/',
    docsUrl: 'https://docs.mistral.ai/',
    recommendedModels: ['mistral-large-latest', 'codestral-latest'],
  },
  'github-copilot': {
    intl: ['recommended', 9],
    regions: ['intl'],
    tagline: 'models.providerTagline.github-copilot',
    keyUrl: 'https://github.com/settings/copilot',
    docsUrl: 'https://docs.github.com/en/copilot',
    recommendedModels: ['gpt-4.1', 'claude-sonnet-4'],
  },
  cerebras: {
    intl: ['recommended', 10],
    regions: ['intl'],
    tagline: 'models.providerTagline.cerebras',
    keyUrl: 'https://cloud.cerebras.ai/',
    docsUrl: 'https://inference-docs.cerebras.ai/',
    recommendedModels: ['llama-3.3-70b', 'qwen-3-32b'],
  },
  'openai-codex': {
    intl: ['recommended', 11],
    regions: ['intl'],
    tagline: 'models.providerTagline.openai-codex',
    docsUrl: 'https://platform.openai.com/docs/codex',
    recommendedModels: ['gpt-5-codex', 'gpt-5'],
  },

  // Common providers in both regions.
  moonshotai: {
    cn: ['common', 5],
    intl: ['common', 3],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.moonshotai',
    keyUrl: 'https://platform.moonshot.ai/console/api-keys',
    docsUrl: 'https://platform.moonshot.ai/docs',
    recommendedModels: ['kimi-k2.5', 'kimi-k2-0905-preview'],
  },
  minimax: {
    cn: ['common', 6],
    intl: ['common', 4],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.minimax',
    keyUrl: 'https://platform.minimax.io/user-center/basic-information/interface-key',
    docsUrl: 'https://platform.minimax.io/docs',
    recommendedModels: ['MiniMax-M2', 'MiniMax-Text-01'],
  },
  'qwen-token-plan': {
    cn: ['common', 7],
    intl: ['common', 5],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.qwen-token-plan',
    keyUrl: 'https://bailian.console.aliyun.com/',
    docsUrl: 'https://help.aliyun.com/zh/model-studio/',
    recommendedModels: ['qwen3-coder-plus', 'qwen3-max'],
  },
  zai: {
    cn: ['common', 8],
    intl: ['common', 6],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.zai',
    keyUrl: 'https://docs.z.ai/',
    docsUrl: 'https://docs.z.ai/',
    recommendedModels: ['glm-4.6', 'glm-4.5-air'],
  },
  xiaomi: {
    cn: ['common', 9],
    intl: ['common', 7],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.xiaomi',
    keyUrl: 'https://platform.xiaomimimo.com/',
    docsUrl: 'https://platform.xiaomimimo.com/docs',
    recommendedModels: ['mimo-v2-flash', 'mimo-v2-pro'],
  },
  opencode: {
    cn: ['common', 10],
    intl: ['common', 8],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.opencode',
    keyUrl: 'https://opencode.ai/',
    docsUrl: 'https://opencode.ai/docs/',
    recommendedModels: ['gpt-5', 'claude-sonnet-4-5'],
  },
  'opencode-go': {
    cn: ['recommended', 8],
    intl: ['recommended', 8],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.opencode-go',
    keyUrl: 'https://opencode.ai/',
    docsUrl: 'https://opencode.ai/docs/',
    recommendedModels: ['deepseek-v4.1-flash', 'kimi-k3'],
  },
  'vercel-ai-gateway': {
    cn: ['common', 11],
    intl: ['common', 9],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.vercel-ai-gateway',
    keyUrl: 'https://vercel.com/ai-gateway',
    docsUrl: 'https://vercel.com/docs/ai-gateway',
    recommendedModels: ['openai/gpt-5', 'anthropic/claude-sonnet-4.5'],
  },
  together: {
    cn: ['common', 12],
    intl: ['common', 10],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.together',
    keyUrl: 'https://api.together.xyz/settings/api-keys',
    docsUrl: 'https://docs.together.ai/',
    recommendedModels: ['meta-llama/Llama-3.3-70B-Instruct-Turbo'],
  },
  fireworks: {
    cn: ['common', 13],
    intl: ['common', 11],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.fireworks',
    keyUrl: 'https://fireworks.ai/account/api-keys',
    docsUrl: 'https://docs.fireworks.ai/',
    recommendedModels: ['accounts/fireworks/models/llama-v3p3-70b-instruct'],
  },
  huggingface: {
    cn: ['common', 14],
    intl: ['common', 12],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.huggingface',
    keyUrl: 'https://huggingface.co/settings/tokens',
    docsUrl: 'https://huggingface.co/docs/api-inference/',
    recommendedModels: ['meta-llama/Llama-3.3-70B-Instruct'],
  },

  // Additional ActForce bundled catalog providers.
  'cloudflare-ai-gateway': {
    cn: ['common', 15],
    intl: ['common', 13],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.cloudflare-ai-gateway',
    keyUrl: 'https://dash.cloudflare.com/profile/api-tokens',
    docsUrl: 'https://developers.cloudflare.com/ai-gateway/',
    recommendedModels: ['openai/gpt-4.1', 'anthropic/claude-sonnet-4'],
  },
  'cloudflare-workers-ai': {
    cn: ['common', 16],
    intl: ['common', 14],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.cloudflare-workers-ai',
    keyUrl: 'https://dash.cloudflare.com/profile/api-tokens',
    docsUrl: 'https://developers.cloudflare.com/workers-ai/',
    recommendedModels: ['@cf/meta/llama-3.3-70b-instruct-fp8-fast'],
  },
  baseten: {
    cn: ['common', 17],
    intl: ['common', 15],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.baseten',
    keyUrl: 'https://www.baseten.co/settings/api-keys',
    docsUrl: 'https://docs.baseten.co/',
    recommendedModels: ['deepseek-ai/DeepSeek-V4-Pro-0813'],
  },
  nvidia: {
    cn: ['common', 18],
    intl: ['common', 16],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.nvidia',
    keyUrl: 'https://build.nvidia.com/',
    docsUrl: 'https://docs.nvidia.com/nim/',
    recommendedModels: ['moonshotai/kimi-k3.1-pro', 'nvidia/nemotron-3-nano-omni-30b-a3b-reasoning'],
  },
  meta: {
    cn: ['common', 19],
    intl: ['common', 17],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.meta',
    keyUrl: 'https://www.meta.ai/',
    docsUrl: 'https://www.meta.ai/docs',
    recommendedModels: ['muse-spark-1.2', 'muse-ember-1.1'],
  },
  'ant-ling': {
    cn: ['common', 20],
    intl: ['common', 18],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.ant-ling',
    keyUrl: 'https://www.ant-ling.com/',
    docsUrl: 'https://www.ant-ling.com/docs',
    recommendedModels: ['Ling-3.1-flash', 'Ling-3.0-flash'],
  },
  'qwen-token-plan-individual': {
    cn: ['common', 21],
    intl: ['common', 19],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.qwen-token-plan-individual',
    keyUrl: 'https://bailian.console.aliyun.com/',
    docsUrl: 'https://help.aliyun.com/zh/model-studio/',
    recommendedModels: ['qwen3-coder-plus'],
  },
  'qwen-token-plan-individual-cn': {
    cn: ['common', 22],
    intl: ['common', 20],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.qwen-token-plan-individual-cn',
    keyUrl: 'https://bailian.console.aliyun.com/',
    docsUrl: 'https://help.aliyun.com/zh/model-studio/',
    recommendedModels: ['qwen3-coder-plus'],
  },
  'xiaomi-token-plan-ams': {
    cn: ['common', 23],
    intl: ['common', 21],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.xiaomi-token-plan-ams',
    keyUrl: 'https://platform.xiaomimimo.com/',
    docsUrl: 'https://platform.xiaomimimo.com/docs',
    recommendedModels: ['mimo-v2.6-flash'],
  },
  'xiaomi-token-plan-sgp': {
    cn: ['common', 24],
    intl: ['common', 22],
    regions: ['cn', 'intl'],
    tagline: 'models.providerTagline.xiaomi-token-plan-sgp',
    keyUrl: 'https://platform.xiaomimimo.com/',
    docsUrl: 'https://platform.xiaomimimo.com/docs',
    recommendedModels: ['mimo-v2.6-flash'],
  },
}

function toEntry(seed) {
  const tiers = {}
  if (seed.cn) tiers.cn = { tier: seed.cn[0], order: seed.cn[1] }
  if (seed.intl) tiers.intl = { tier: seed.intl[0], order: seed.intl[1] }
  const entry = {
    tiers,
    regions: [...(seed.regions || [])],
    recommendedModels: [...(seed.recommendedModels || [])],
  }
  if (seed.tagline) entry.tagline = seed.tagline
  if (seed.keyUrl) entry.keyUrl = seed.keyUrl
  if (seed.docsUrl) entry.docsUrl = seed.docsUrl
  return Object.freeze(entry)
}

export const PROVIDER_CATALOG = Object.freeze(
  Object.fromEntries(Object.entries(SEEDS).map(([id, seed]) => [id, toEntry(seed)])),
)

const FALLBACK_ENTRY = Object.freeze({
  tiers: Object.freeze({}),
  regions: Object.freeze([]),
  recommendedModels: Object.freeze([]),
})

export function getProviderCatalogEntry(id) {
  return PROVIDER_CATALOG[id] || FALLBACK_ENTRY
}

export function hasProviderCatalogEntry(id) {
  return Object.prototype.hasOwnProperty.call(PROVIDER_CATALOG, id)
}

export function providerTier(id, region) {
  const placement = getProviderCatalogEntry(id).tiers[region]
  return placement ? placement.tier : 'extended'
}

export function providerOrder(id, region) {
  const placement = getProviderCatalogEntry(id).tiers[region]
  return placement ? placement.order : FALLBACK_ORDER
}

export function providerTagline(id) {
  return getProviderCatalogEntry(id).tagline
}

export function providerRecommendedModels(id) {
  return getProviderCatalogEntry(id).recommendedModels
}

// ── Region preference ────────────────────────────────────────────────────────

export function isProviderRegionPreference(value) {
  return value === 'auto' || value === 'cn' || value === 'intl'
}

export function parseProviderRegionPreference(value) {
  return isProviderRegionPreference(value) ? value : 'auto'
}

/**
 * Resolve the effective region. `auto` only looks at the interface locale:
 * Chinese (`zh` / `zh-CN` / `zh-Hans`) means mainland China, anything else
 * means international. Never reads timezone, IP or network state.
 */
export function resolveProviderRegion(preference, locale) {
  if (preference === 'cn' || preference === 'intl') return preference
  const normalized = String(locale == null ? '' : locale).trim().toLowerCase().replace(/_/g, '-')
  if (normalized === 'zh' || normalized === 'zh-cn' || normalized === 'zh-hans' || normalized.startsWith('zh-hans-')) {
    return 'cn'
  }
  return 'intl'
}

function defaultStorage() {
  try {
    return typeof window !== 'undefined' ? window.localStorage : null
  } catch {
    return null
  }
}

export function loadProviderRegionPreference(storage) {
  const store = storage === undefined ? defaultStorage() : storage
  if (!store) return 'auto'
  try {
    return parseProviderRegionPreference(store.getItem(PROVIDER_REGION_STORAGE_KEY))
  } catch {
    return 'auto'
  }
}

export function saveProviderRegionPreference(preference, storage) {
  if (!isProviderRegionPreference(preference)) return false
  const store = storage === undefined ? defaultStorage() : storage
  if (!store) return false
  try {
    store.setItem(PROVIDER_REGION_STORAGE_KEY, preference)
    return true
  } catch {
    return false
  }
}

// ── Auth methods from backend provider presets ───────────────────────────────

function cleanText(value) {
  if (typeof value !== 'string') return undefined
  const trimmed = value.trim()
  return trimmed || undefined
}

function canonicalAuthMethod(value) {
  const method = String(value == null ? '' : value).trim().toLowerCase().replace(/[_-]/g, '')
  if (method === 'apikey') return 'apiKey'
  if (method === 'oauth') return 'oauth'
  if (method === 'none') return 'none'
  return null
}

function normalizeAuthMethods(entry) {
  const raw = entry && (entry.authMethods ?? entry.auth_methods)
  if (Array.isArray(raw)) {
    const out = []
    for (const item of raw) {
      const method = canonicalAuthMethod(item)
      if (method && !out.includes(method)) out.push(method)
    }
    return out
  }
  const out = []
  const supportsOAuth = entry && (entry.supportsOAuth === true || entry.loggedIn === true || entry.oauth === true)
  const supportsApiKey = entry && (entry.supportsApiKey === true || entry.configured === true || entry.apiKey === true)
  if (supportsApiKey || (!supportsOAuth && entry && entry.authMethods === undefined)) out.push('apiKey')
  if (supportsOAuth) out.push('oauth')
  if (out.length === 0) out.push('apiKey')
  return out
}

/**
 * Merge backend `/api/llm/provider-presets` entries with static catalog
 * metadata. Auth methods and oauthLabel come only from the backend.
 */
export function mergeProviderPresets(source) {
  const presets = Array.isArray(source)
    ? source
    : (source && Array.isArray(source.presets) ? source.presets : [])
  return presets
    .filter((preset) => preset && typeof preset === 'object' && cleanText(preset.id))
    .map((preset) => {
      const id = cleanText(preset.id)
      const entry = getProviderCatalogEntry(id)
      const authMethods = normalizeAuthMethods(preset)
      const oauthLabel = cleanText(preset.oauthLabel ?? preset.oauth_label)
      return {
        id,
        name: cleanText(preset.name) || id,
        api: cleanText(preset.api) || '',
        baseUrl: cleanText(preset.base_url ?? preset.baseUrl) || '',
        base_url: cleanText(preset.base_url ?? preset.baseUrl) || '',
        models: Array.isArray(preset.models) ? preset.models : [],
        authMethods,
        ...(oauthLabel ? { oauthLabel } : {}),
        supportsOAuth: authMethods.includes('oauth'),
        supportsApiKey: authMethods.includes('apiKey'),
        ...entry,
      }
    })
}

export const normalizeProviderPresets = mergeProviderPresets
export const applyProviderCatalogMetadata = mergeProviderPresets

// ── Provider cards, ordering and search ──────────────────────────────────────

function flattenSource(source) {
  if (Array.isArray(source)) return source.filter((entry) => entry && typeof entry === 'object')
  if (!source || typeof source !== 'object') return []
  const entries = []
  if (Array.isArray(source.presets)) entries.push(...source.presets)
  if (Array.isArray(source.providers)) entries.push(...source.providers)
  if (Array.isArray(source.oauthProviders)) entries.push(...source.oauthProviders)
  if (Array.isArray(source.apiKeyProviders)) entries.push(...source.apiKeyProviders)
  return entries.filter((entry) => entry && typeof entry === 'object')
}

function mergedName(existing, entry, names) {
  return cleanText(entry.displayName)
    ?? cleanText(entry.name)
    ?? cleanText(entry.providerName)
    ?? cleanText(names[entry.id])
    ?? existing
}

function normalizeSourceProviders(source, connectedIds) {
  const names = source && !Array.isArray(source) && source.providerNames && typeof source.providerNames === 'object'
    ? source.providerNames
    : {}
  const merged = new Map()
  for (const entry of flattenSource(source)) {
    const id = cleanText(entry.id ?? entry.providerId ?? entry.provider_id)
    if (!id) continue
    const existing = merged.get(id)
    const authMethods = normalizeAuthMethods(entry)
    if (existing) {
      for (const method of authMethods) {
        if (!existing.authMethods.includes(method)) existing.authMethods.push(method)
      }
      existing.supportsOAuth = existing.authMethods.includes('oauth')
      existing.supportsApiKey = existing.authMethods.includes('apiKey')
      const name = mergedName(existing.name, entry, names)
      if (name) existing.name = name
      const oauthLabel = cleanText(entry.oauthLabel ?? entry.oauth_label)
      if (oauthLabel) existing.oauthLabel = oauthLabel
      if (cleanText(entry.api) && !existing.api) existing.api = cleanText(entry.api)
      if ((cleanText(entry.base_url ?? entry.baseUrl)) && !existing.baseUrl) {
        existing.baseUrl = cleanText(entry.base_url ?? entry.baseUrl)
      }
      if (Array.isArray(entry.models) && !existing.models) existing.models = entry.models
      existing.connected = existing.connected
        || connectedIds.has(id)
        || entry.loggedIn === true
        || entry.configured === true
        || entry.connected === true
      continue
    }
    const oauthLabel = cleanText(entry.oauthLabel ?? entry.oauth_label)
    merged.set(id, {
      id,
      name: mergedName(undefined, entry, names) || id,
      authMethods,
      supportsOAuth: authMethods.includes('oauth'),
      supportsApiKey: authMethods.includes('apiKey'),
      ...(oauthLabel ? { oauthLabel } : {}),
      api: cleanText(entry.api) || '',
      baseUrl: cleanText(entry.base_url ?? entry.baseUrl) || '',
      models: Array.isArray(entry.models) ? entry.models : undefined,
      modelCount: typeof entry.modelCount === 'number' ? entry.modelCount : undefined,
      connected: connectedIds.has(id)
        || entry.loggedIn === true
        || entry.configured === true
        || entry.connected === true,
    })
  }
  return [...merged.values()]
}

function makeCard(provider, region) {
  const entry = getProviderCatalogEntry(provider.id)
  const placement = entry.tiers[region]
  const card = {
    id: provider.id,
    name: provider.name || provider.id,
    connected: Boolean(provider.connected),
    action: provider.connected ? 'manage' : 'connect',
    status: provider.connected ? 'connected' : 'available',
    supportsOAuth: Boolean(provider.supportsOAuth),
    supportsApiKey: Boolean(provider.supportsApiKey),
    authMethods: [...(provider.authMethods || [])],
    region,
    tier: placement ? placement.tier : 'extended',
    order: placement ? placement.order : FALLBACK_ORDER,
    catalogued: hasProviderCatalogEntry(provider.id),
    recommendedModels: entry.recommendedModels,
    api: provider.api || '',
    baseUrl: provider.baseUrl || '',
  }
  if (provider.oauthLabel) card.oauthLabel = provider.oauthLabel
  if (provider.models) card.models = provider.models
  if (typeof provider.modelCount === 'number') card.modelCount = provider.modelCount
  if (entry.tagline) card.tagline = entry.tagline
  if (entry.keyUrl) card.keyUrl = entry.keyUrl
  if (entry.docsUrl) card.docsUrl = entry.docsUrl
  return card
}

function makeCollator(locale) {
  try {
    return new Intl.Collator(locale || 'en', { sensitivity: 'base', numeric: true })
  } catch {
    return new Intl.Collator('en', { sensitivity: 'base', numeric: true })
  }
}

function comparePriority(left, right, collator) {
  const tierDiff = (TIER_RANK[left.tier] ?? TIER_RANK.extended) - (TIER_RANK[right.tier] ?? TIER_RANK.extended)
  if (tierDiff !== 0) return tierDiff
  const orderDiff = left.order - right.order
  if (orderDiff !== 0) return orderDiff
  const nameDiff = collator.compare(left.name, right.name)
  if (nameDiff !== 0) return nameDiff
  return String(left.id).localeCompare(String(right.id))
}

function compareCards(left, right, collator) {
  return comparePriority(left, right, collator)
}

export function compareProviderPriority(left, right, region, locale = 'en') {
  const collator = makeCollator(locale)
  const leftPlacement = getProviderCatalogEntry(left.id).tiers[region]
  const rightPlacement = getProviderCatalogEntry(right.id).tiers[region]
  return comparePriority(
    {
      id: left.id,
      name: left.name || left.id,
      tier: leftPlacement ? leftPlacement.tier : 'extended',
      order: leftPlacement ? leftPlacement.order : FALLBACK_ORDER,
    },
    {
      id: right.id,
      name: right.name || right.id,
      tier: rightPlacement ? rightPlacement.tier : 'extended',
      order: rightPlacement ? rightPlacement.order : FALLBACK_ORDER,
    },
    collator,
  )
}

function searchGroupFor(card, region) {
  const entry = getProviderCatalogEntry(card.id)
  const placement = entry.tiers[region]
  if (placement && placement.tier === 'recommended') return 'current-recommended'
  if (placement && placement.tier === 'common') return 'current-common'
  const other = region === 'cn' ? 'intl' : 'cn'
  if (entry.tiers[other] && entry.tiers[other].tier === 'recommended') return 'other-region'
  if (entry.regions.includes(other) && !entry.regions.includes(region)) return 'other-region'
  if (entry.regions.includes(region)) return 'current-common'
  return 'extended'
}

function matchesProvider(card, needle, translate) {
  if (!needle) return false
  const tagline = card.tagline
    ? (typeof translate === 'function' ? translate(card.tagline) : card.tagline)
    : ''
  return `${card.id} ${card.name} ${tagline}`.toLocaleLowerCase().includes(needle)
}

export function groupProviderCardsForRegion(cards, region, locale = 'en') {
  const collator = makeCollator(locale)
  const buckets = new Map()
  for (const card of cards) {
    const key = searchGroupFor(card, region)
    const bucket = buckets.get(key)
    if (bucket) bucket.push(card)
    else buckets.set(key, [card])
  }
  return SEARCH_GROUP_ORDER.flatMap((key) => {
    const bucket = buckets.get(key)
    if (!bucket || bucket.length === 0) return []
    return [{ key, cards: bucket.sort((left, right) => compareCards(left, right, collator)) }]
  })
}

function buildSearchGroups(cards, region, query, locale, translate) {
  const needle = String(query == null ? '' : query).trim().toLocaleLowerCase()
  if (!needle) return []
  const matched = cards.filter((card) => matchesProvider(card, needle, translate))
  return groupProviderCardsForRegion(matched, region, locale)
}

export const LOCAL_PROVIDER_SEARCH_TERMS = Object.freeze(['ollama', 'local', '本地', '本地模型'])
export const CUSTOM_PROVIDER_SEARCH_TERMS = Object.freeze(['custom', '自定义', 'custom endpoint'])

export function matchesLocalProviderSearch(query) {
  const needle = String(query == null ? '' : query).trim().toLocaleLowerCase()
  if (!needle) return false
  return LOCAL_PROVIDER_SEARCH_TERMS.some((term) => needle.includes(term.toLocaleLowerCase()))
}

export function matchesCustomProviderSearch(query) {
  const needle = String(query == null ? '' : query).trim().toLocaleLowerCase()
  if (!needle) return false
  return CUSTOM_PROVIDER_SEARCH_TERMS.some((term) => needle.includes(term.toLocaleLowerCase()))
}

export function buildProviderCatalogView(source, options = {}) {
  const preference = isProviderRegionPreference(options.preference) ? options.preference : 'auto'
  const region = resolveProviderRegion(preference, options.locale)
  const connectedSet = new Set(options.connectedIds || [])
  const collator = makeCollator(options.locale)
  const cards = normalizeSourceProviders(source, connectedSet)
    .map((provider) => makeCard(provider, region))
    .sort((left, right) => compareCards(left, right, collator))
  const limit = Math.max(0, Math.floor(options.recommendedLimit ?? DEFAULT_RECOMMENDED_LIMIT))
  const available = cards.filter((card) => !card.connected)
  const connected = cards.filter((card) => card.connected)
  const tiered = options.includeConnectedInTiers ? cards : available
  const recommendedAll = tiered
    .filter((card) => card.tier === 'recommended')
    .sort((left, right) => compareCards(left, right, collator))
  const recommended = recommendedAll.slice(0, limit)
  const recommendedIds = new Set(recommended.map((card) => card.id))
  const more = tiered
    .filter((card) => !recommendedIds.has(card.id))
    .sort((left, right) => compareCards(left, right, collator))
  const query = String(options.query == null ? '' : options.query)
  const common = more.filter((card) => card.tier === 'common')
  const all = more.filter((card) => card.tier !== 'common')

  return {
    region,
    preference,
    recommended,
    common,
    all,
    sections: { recommended, common, all },
    more,
    connected,
    hasMore: more.length > 0,
    moreCount: more.length,
    searching: query.trim().length > 0,
    search: buildSearchGroups(cards, region, query, options.locale || 'en', options.translate),
  }
}

/**
 * Split the "more" list into the three Add view sections:
 * Recommended (max recommendedLimit), Common, and All (everything remaining).
 */
export function providerCatalogSections(view) {
  const more = Array.isArray(view && view.more) ? view.more : []
  return {
    recommended: Array.isArray(view && view.recommended) ? view.recommended : [],
    common: more.filter((card) => card.tier === 'common'),
    all: more.filter((card) => card.tier !== 'common'),
  }
}

export const groupProviderTiers = providerCatalogSections

export function sortProvidersForRegion(source, options = {}) {
  const view = buildProviderCatalogView(source, { ...options, query: '' })
  return [...view.recommended, ...view.more, ...view.connected]
}
