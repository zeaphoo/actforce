import assert from 'node:assert/strict'
import test from 'node:test'
import en from '../../locales/en.js'
import zh from '../../locales/zh.js'
import {
  DEFAULT_RECOMMENDED_LIMIT,
  PROVIDER_CATALOG,
  PROVIDER_REGION_STORAGE_KEY,
  applyProviderCatalogMetadata,
  buildProviderCatalogView,
  compareProviderPriority,
  getProviderCatalogEntry,
  groupProviderCardsForRegion,
  hasProviderCatalogEntry,
  loadProviderRegionPreference,
  matchesCustomProviderSearch,
  matchesLocalProviderSearch,
  mergeProviderPresets,
  parseProviderRegionPreference,
  providerCatalogSections,
  providerOrder,
  providerRecommendedModels,
  providerTagline,
  providerTier,
  resolveProviderRegion,
  saveProviderRegionPreference,
  sortProvidersForRegion,
} from './provider-catalog.js'

const CN_RECOMMENDED = [
  'deepseek',
  'moonshotai-cn',
  'kimi-coding',
  'zai-coding-cn',
  'qwen-token-plan-cn',
  'minimax-cn',
  'xiaomi-token-plan-cn',
  'opencode-go',
]

const INTL_RECOMMENDED = [
  'openai',
  'anthropic',
  'google',
  'openrouter',
  'xai',
  'groq',
  'mistral',
  'opencode-go',
]

const ACTFORCE_IDS = [
  'openrouter', 'vercel-ai-gateway', 'huggingface', 'opencode', 'fireworks',
  'cloudflare-ai-gateway', 'openai', 'opencode-go', 'github-copilot', 'together',
  'qwen-token-plan', 'qwen-token-plan-cn', 'anthropic', 'baseten',
  'cloudflare-workers-ai', 'nvidia', 'qwen-token-plan-individual',
  'qwen-token-plan-individual-cn', 'meta', 'zai', 'kimi-coding', 'moonshotai',
  'moonshotai-cn', 'ant-ling', 'minimax', 'minimax-cn', 'groq', 'xai', 'xiaomi',
  'xiaomi-token-plan-ams', 'xiaomi-token-plan-cn', 'xiaomi-token-plan-sgp',
  'zai-coding-cn', 'cerebras', 'deepseek',
]

const ALL_IDS = [
  ...new Set([...ACTFORCE_IDS, ...CN_RECOMMENDED, ...INTL_RECOMMENDED, 'github-copilot', 'cerebras', 'openai-codex', 'mystery-agent']),
]

function providerSource() {
  return {
    presets: ALL_IDS.map((id) => ({
      id,
      name: id === 'mystery-agent' ? 'Mystery Agent' : id,
      api: 'openai-completions',
      base_url: `https://${id}.example/v1`,
      models: [],
      authMethods: id === 'anthropic' ? ['apiKey', 'oauth'] : (id === 'openai' ? ['apiKey', 'oauth'] : ['apiKey']),
      ...(id === 'anthropic' ? { oauthLabel: 'Claude account' } : {}),
    })),
  }
}

function fakeStorage(initial = {}) {
  const values = new Map(Object.entries(initial))
  return {
    values,
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => { values.set(key, String(value)) },
    removeItem: (key) => { values.delete(key) },
  }
}

function translator(dict) {
  return (key) => key.split('.').reduce((acc, part) => (acc && typeof acc === 'object' ? acc[part] : undefined), dict) ?? key
}

test('every ActForce provider id has catalog metadata and unknown ids fall back to extended', () => {
  for (const id of ACTFORCE_IDS) {
    assert.equal(hasProviderCatalogEntry(id), true, id)
    const entry = getProviderCatalogEntry(id)
    assert.ok(entry.tiers.cn || entry.tiers.intl, `${id} has a tier`)
    assert.ok(Array.isArray(entry.recommendedModels), `${id} recommendedModels`)
    assert.ok(entry.tagline, `${id} tagline`)
    assert.match(entry.tagline, /^models\.providerTagline\./)
    assert.ok(entry.keyUrl || entry.docsUrl, `${id} has a link`)
  }
  const deepseek = getProviderCatalogEntry('deepseek')
  assert.equal(deepseek.tiers.cn.tier, 'recommended')
  assert.equal(deepseek.tiers.cn.order, 1)
  assert.equal(deepseek.tiers.intl.tier, 'common')
  assert.deepEqual(deepseek.regions, ['cn'])
  assert.equal(providerTier('deepseek', 'cn'), 'recommended')
  assert.equal(providerOrder('deepseek', 'cn'), 1)
  assert.deepEqual(providerRecommendedModels('deepseek'), ['deepseek-chat', 'deepseek-reasoner'])
  assert.equal(providerTagline('deepseek'), 'models.providerTagline.deepseek')

  assert.equal(hasProviderCatalogEntry('mystery-agent'), false)
  assert.equal(providerTier('mystery-agent', 'cn'), 'extended')
  assert.equal(providerTier('mystery-agent', 'intl'), 'extended')
  assert.equal(providerOrder('mystery-agent', 'intl'), Number.MAX_SAFE_INTEGER)
  assert.deepEqual(getProviderCatalogEntry('mystery-agent').recommendedModels, [])
  assert.equal(providerTagline('mystery-agent'), undefined)

  for (const [id, entry] of Object.entries(PROVIDER_CATALOG)) {
    if (!entry.tagline) continue
    assert.ok(entry.tagline.split('.').reduce((acc, part) => acc?.[part], en), `${id} en tagline`)
    assert.ok(entry.tagline.split('.').reduce((acc, part) => acc?.[part], zh), `${id} zh tagline`)
  }
})

test('provider preset auth metadata is merged without deciding provider existence', () => {
  const merged = mergeProviderPresets({
    presets: [
      { id: 'anthropic', name: 'Anthropic', api: 'anthropic-messages', base_url: 'https://api.anthropic.com', models: [{ model_id: 'm' }], authMethods: ['apiKey', 'oauth'], oauthLabel: 'Claude account' },
      { id: 'deepseek', name: 'DeepSeek', api: 'openai-completions', base_url: 'https://api.deepseek.com', models: [], authMethods: ['apiKey'] },
      { id: 'unknown-new', name: 'Unknown', api: 'openai-completions', base_url: 'https://x.test', models: [], authMethods: ['oauth'], oauthLabel: 'Unknown login' },
    ],
  })
  assert.equal(merged.length, 3)
  assert.equal(merged[0].supportsOAuth, true)
  assert.equal(merged[0].supportsApiKey, true)
  assert.equal(merged[0].oauthLabel, 'Claude account')
  assert.equal(merged[0].tierForTest, undefined)
  assert.equal(merged[0].tiers.intl.tier, 'recommended')
  assert.equal(merged[1].supportsOAuth, false)
  assert.equal(merged[1].oauthLabel, undefined)
  assert.equal(merged[2].supportsOAuth, true)
  assert.equal(merged[2].supportsApiKey, false)
  assert.equal(hasProviderCatalogEntry('unknown-new'), false)
  assert.deepEqual(applyProviderCatalogMetadata(merged), merged)
})

test('region preference: auto derives only from locale, manual overrides, storage is validated', () => {
  assert.equal(resolveProviderRegion('auto', 'zh'), 'cn')
  assert.equal(resolveProviderRegion('auto', 'zh-CN'), 'cn')
  assert.equal(resolveProviderRegion('auto', 'zh_CN'), 'cn')
  assert.equal(resolveProviderRegion('auto', 'zh-Hans'), 'cn')
  assert.equal(resolveProviderRegion('auto', 'en'), 'intl')
  assert.equal(resolveProviderRegion('auto', 'en-US'), 'intl')
  assert.equal(resolveProviderRegion('auto', 'zh-TW'), 'intl')
  assert.equal(resolveProviderRegion('cn', 'en'), 'cn')
  assert.equal(resolveProviderRegion('intl', 'zh-CN'), 'intl')

  assert.equal(PROVIDER_REGION_STORAGE_KEY, 'actforce:provider-region-preference:v1')
  assert.equal(parseProviderRegionPreference('cn'), 'cn')
  assert.equal(parseProviderRegionPreference('intl'), 'intl')
  assert.equal(parseProviderRegionPreference('auto'), 'auto')
  assert.equal(parseProviderRegionPreference('mars'), 'auto')
  assert.equal(parseProviderRegionPreference(null), 'auto')

  const storage = fakeStorage()
  assert.equal(loadProviderRegionPreference(storage), 'auto')
  assert.equal(saveProviderRegionPreference('intl', storage), true)
  assert.equal(storage.values.get(PROVIDER_REGION_STORAGE_KEY), 'intl')
  assert.equal(loadProviderRegionPreference(storage), 'intl')
  assert.equal(saveProviderRegionPreference('bogus', storage), false)
  assert.equal(loadProviderRegionPreference(fakeStorage({ [PROVIDER_REGION_STORAGE_KEY]: 'bogus' })), 'auto')

  const throwing = {
    getItem: () => { throw new Error('blocked') },
    setItem: () => { throw new Error('blocked') },
  }
  assert.equal(loadProviderRegionPreference(throwing), 'auto')
  assert.equal(saveProviderRegionPreference('cn', throwing), false)
})

test('recommended order caps at 8 including opencode-go in both regions', () => {
  assert.equal(DEFAULT_RECOMMENDED_LIMIT, 8)
  const source = providerSource()
  const cnView = buildProviderCatalogView(source, { preference: 'auto', locale: 'zh-CN' })
  assert.equal(cnView.region, 'cn')
  assert.deepEqual(cnView.recommended.map((card) => card.id), CN_RECOMMENDED)
  assert.equal(cnView.recommended.length, 8)
  assert.equal(cnView.recommended.every((card) => card.tier === 'recommended' && card.action === 'connect'), true)
  assert.equal(cnView.hasMore, true)
  assert.equal(cnView.recommended.length + cnView.more.length, ALL_IDS.length)

  const intlView = buildProviderCatalogView(source, { preference: 'auto', locale: 'en' })
  assert.equal(intlView.region, 'intl')
  assert.deepEqual(intlView.recommended.map((card) => card.id), INTL_RECOMMENDED)
  assert.equal(intlView.recommended.length, 8)
  assert.ok(intlView.recommended.some((card) => card.id === 'opencode-go'))
  assert.equal(intlView.more.some((card) => card.id === 'opencode-go'), false)

  const smaller = buildProviderCatalogView(source, { preference: 'cn', locale: 'en', recommendedLimit: 4 })
  assert.deepEqual(smaller.recommended.map((card) => card.id), CN_RECOMMENDED.slice(0, 4))
  assert.equal(smaller.more.length, ALL_IDS.length - 4)

  const sections = providerCatalogSections(cnView)
  assert.deepEqual(sections.recommended.map((card) => card.id), CN_RECOMMENDED)
  assert.ok(sections.common.length > 0)
  assert.ok(sections.common.every((card) => card.tier === 'common'))
  assert.ok(sections.all.every((card) => card.tier !== 'common' && card.tier !== 'recommended' || card.tier === 'recommended'))
  assert.equal(sections.recommended.length + sections.common.length + sections.all.length, ALL_IDS.length)
})

test('connected providers stay in normal tiers when includeConnectedInTiers is set', () => {
  const source = providerSource()
  const oldView = buildProviderCatalogView(source, {
    preference: 'cn',
    locale: 'zh-CN',
    connectedIds: ['deepseek', 'openai'],
  })
  assert.equal(oldView.recommended.some((card) => card.id === 'deepseek'), false)
  assert.equal(oldView.more.some((card) => card.id === 'openai'), false)
  assert.deepEqual(oldView.connected.map((card) => card.id).sort(), ['deepseek', 'openai'])
  for (const card of oldView.connected) {
    assert.equal(card.connected, true)
    assert.equal(card.action, 'manage')
    assert.equal(card.status, 'connected')
  }

  const newView = buildProviderCatalogView(source, {
    preference: 'cn',
    locale: 'zh-CN',
    connectedIds: ['deepseek', 'openai'],
    includeConnectedInTiers: true,
  })
  const deepseek = newView.recommended.find((card) => card.id === 'deepseek')
  assert.ok(deepseek)
  assert.equal(deepseek.connected, true)
  assert.equal(deepseek.action, 'manage')
  assert.ok(newView.more.some((card) => card.id === 'openai'))
  assert.equal(newView.more.find((card) => card.id === 'openai').action, 'manage')
})

test('cards merge backend authMethods/oauthLabel and support OAuth/API-key button choices', () => {
  const view = buildProviderCatalogView(providerSource(), { preference: 'intl', locale: 'en' })
  const cards = [...view.recommended, ...view.more]
  const anthropic = cards.find((card) => card.id === 'anthropic')
  assert.deepEqual(anthropic.authMethods, ['apiKey', 'oauth'])
  assert.equal(anthropic.supportsOAuth, true)
  assert.equal(anthropic.supportsApiKey, true)
  assert.equal(anthropic.oauthLabel, 'Claude account')
  const deepseek = cards.find((card) => card.id === 'deepseek')
  assert.equal(deepseek.supportsOAuth, false)
  assert.equal(deepseek.supportsApiKey, true)
  assert.equal(deepseek.oauthLabel, undefined)
})

test('search covers every provider, groups by region relevance and matches translated taglines', () => {
  const source = providerSource()
  const otherRegion = buildProviderCatalogView(source, { preference: 'cn', locale: 'zh-CN', query: 'cerebras' })
  const otherHits = otherRegion.search.flatMap((group) => group.cards)
  assert.deepEqual(otherHits.map((card) => card.id), ['cerebras'])
  assert.equal(otherRegion.search.find((group) => group.cards.some((card) => card.id === 'cerebras')).key, 'other-region')

  const unknown = buildProviderCatalogView(source, { preference: 'cn', locale: 'zh-CN', query: 'mystery' })
  assert.deepEqual(unknown.search.flatMap((group) => group.cards).map((card) => card.id), ['mystery-agent'])
  assert.equal(unknown.search[0].key, 'extended')

  const taglineSearch = buildProviderCatalogView(source, {
    preference: 'cn',
    locale: 'zh-CN',
    query: 'wafer-scale',
    translate: translator(en),
  })
  assert.deepEqual(taglineSearch.search.flatMap((group) => group.cards).map((card) => card.id), ['cerebras'])
  assert.equal(taglineSearch.search[0].key, 'other-region')

  const currentCommon = buildProviderCatalogView(source, { preference: 'intl', locale: 'en', query: 'deepseek' })
  assert.equal(currentCommon.search[0].key, 'current-common')
  assert.deepEqual(currentCommon.search[0].cards.map((card) => card.id), ['deepseek'])

  const broad = buildProviderCatalogView(source, { preference: 'cn', locale: 'zh-CN', query: 'model', translate: translator(en) })
  const order = ['current-recommended', 'current-common', 'other-region', 'extended']
  assert.deepEqual(broad.search.map((group) => group.key), order.filter((key) => broad.search.some((group) => group.key === key)))
})

test('local and custom keywords and region priority helpers behave deterministically', () => {
  assert.equal(matchesLocalProviderSearch('ollama'), true)
  assert.equal(matchesLocalProviderSearch('local'), true)
  assert.equal(matchesLocalProviderSearch('本地模型'), true)
  assert.equal(matchesLocalProviderSearch('openai'), false)
  assert.equal(matchesCustomProviderSearch('custom endpoint'), true)
  assert.equal(matchesCustomProviderSearch('自定义'), true)
  assert.equal(matchesCustomProviderSearch('deepseek'), false)

  const source = providerSource()
  const sortedCn = sortProvidersForRegion(source, { preference: 'cn', locale: 'zh-CN' }).map((card) => card.id)
  const mysteryIndex = sortedCn.indexOf('mystery-agent')
  assert.ok(mysteryIndex >= CN_RECOMMENDED.length)

  const intl = buildProviderCatalogView(source, { preference: 'intl', locale: 'en' })
  assert.equal(intl.recommended[0].id, 'openai')
  const cn = buildProviderCatalogView(source, { preference: 'cn', locale: 'en' })
  assert.equal(cn.recommended[0].id, 'deepseek')
  assert.equal(compareProviderPriority({ id: 'deepseek', name: 'DeepSeek' }, { id: 'openai', name: 'OpenAI' }, 'cn', 'en') < 0, true)
  assert.equal(compareProviderPriority({ id: 'deepseek', name: 'DeepSeek' }, { id: 'openai', name: 'OpenAI' }, 'intl', 'en') > 0, true)

  const groups = groupProviderCardsForRegion([...intl.recommended, ...intl.more], 'intl', 'en')
  assert.deepEqual(groups.map((group) => group.key), ['current-recommended', 'current-common', 'other-region', 'extended'])
})
