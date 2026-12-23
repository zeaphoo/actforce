import assert from 'node:assert/strict'
import test from 'node:test'
import {
  buildModelOverview,
  isEmptyModelOverview,
  isLocalProviderEntry,
  modelOverviewStatusLabelKey,
  sortOverviewServices,
} from './model-overview.js'

function model(id, { enabled = true, isDefault = false } = {}) {
  return { id: `row-${id}`, model_id: id, name: id, is_enabled: enabled, is_default: isDefault }
}

function provider(id, {
  name = id,
  authType,
  oauthConnected,
  oauthStatus,
  oauthLabel,
  apiKeySet,
  models = [],
  baseUrl = '',
  isEnabled = true,
  sortOrder = 0,
  api = 'openai-completions',
} = {}) {
  return {
    id,
    name,
    api,
    base_url: baseUrl || `https://${id}.example/v1`,
    ...(authType !== undefined ? { auth_type: authType } : {}),
    ...(oauthConnected !== undefined ? { oauth_connected: oauthConnected } : {}),
    ...(oauthStatus !== undefined ? { oauth_status: oauthStatus } : {}),
    ...(oauthLabel !== undefined ? { oauth_label: oauthLabel } : {}),
    ...(apiKeySet !== undefined ? { api_key_set: apiKeySet } : {}),
    is_enabled: isEnabled,
    sort_order: sortOrder,
    models,
  }
}

const baseProviders = [
  provider('openai', {
    name: 'OpenAI',
    authType: 'oauth',
    oauthConnected: true,
    oauthStatus: 'connected',
    oauthLabel: 'ChatGPT account',
    models: [model('gpt-5'), model('gpt-5-mini')],
  }),
  provider('deepseek', {
    name: 'DeepSeek',
    authType: 'api_key',
    apiKeySet: true,
    models: [model('deepseek-chat'), model('deepseek-reasoner'), model('deepseek-extra')],
  }),
  provider('moonshotai-cn', {
    name: 'Moonshot CN',
    authType: 'oauth',
    oauthConnected: false,
    oauthStatus: 'error',
    models: [model('kimi-k2')],
  }),
  provider('groq', {
    name: 'Groq',
    authType: 'api_key',
    apiKeySet: true,
    models: [model('a', { enabled: false }), model('b', { enabled: false })],
  }),
  provider('empty', {
    name: 'Empty',
    authType: 'api_key',
    apiKeySet: true,
    models: [],
  }),
  provider('ollama', {
    name: 'Local Ollama',
    authType: 'none',
    baseUrl: 'http://127.0.0.1:11434/v1',
    models: [model('llama3')],
  }),
  provider('relay', {
    name: 'Relay',
    authType: 'none',
    baseUrl: 'https://relay.example.com/v1',
    models: [model('m1', { isDefault: true })],
  }),
  // legacy provider row from before auth_type existed
  {
    id: 'legacy',
    name: 'Legacy API',
    api: 'openai-completions',
    base_url: 'https://legacy.example/v1',
    api_key_set: true,
    is_enabled: true,
    sort_order: 2,
    models: [model('legacy-model')],
  },
]

test('overview merges provider catalog metadata, auth type, counts, default marker and status', () => {
  const view = buildModelOverview({
    providers: baseProviders,
    defaultModel: { provider: 'relay', modelId: 'm1' },
    preference: 'cn',
    locale: 'zh-CN',
  })
  assert.equal(view.region, 'cn')
  assert.equal(view.isEmpty, false)
  const byId = Object.fromEntries(view.services.map((service) => [service.id, service]))

  assert.equal(byId.openai.accessType, 'subscription')
  assert.equal(byId.openai.authType, 'oauth')
  assert.equal(byId.openai.authMethod, 'oauth')
  assert.equal(byId.openai.oauthConnected, true)
  assert.equal(byId.openai.oauthLabel, 'ChatGPT account')
  assert.equal(byId.openai.status, 'available')
  assert.equal(byId.openai.enabledCount, 2)
  assert.equal(byId.openai.totalCount, 2)

  assert.equal(byId.deepseek.accessType, 'apiKey')
  assert.equal(byId.deepseek.authType, 'api_key')
  assert.equal(byId.deepseek.authMethod, 'apiKey')
  assert.equal(byId.deepseek.apiKeySet, true)
  assert.equal(byId.deepseek.enabledCount, 3)
  assert.equal(byId.deepseek.totalCount, 3)
  assert.equal(byId.deepseek.status, 'available')

  assert.equal(byId['moonshotai-cn'].needsReauth, true)
  assert.equal(byId['moonshotai-cn'].status, 'reauth')
  assert.equal(byId['moonshotai-cn'].accessType, 'subscription')

  assert.equal(byId.groq.enabledCount, 0)
  assert.equal(byId.groq.totalCount, 2)
  assert.equal(byId.groq.status, 'disabled')
  assert.equal(byId.groq.statusReason, 'no-enabled-models')

  assert.equal(byId.empty.enabledCount, 0)
  assert.equal(byId.empty.totalCount, 0)
  assert.equal(byId.empty.status, 'disabled')
  assert.equal(byId.empty.statusReason, 'no-models')

  assert.equal(byId.ollama.accessType, 'local')
  assert.equal(byId.relay.accessType, 'custom')
  assert.equal(byId.relay.isDefault, true)
  assert.equal(byId.relay.defaultModelId, 'm1')
  assert.equal(byId.deepseek.isDefault, false)

  assert.equal(byId.legacy.accessType, 'apiKey')
  assert.equal(byId.legacy.authType, 'api_key')
  assert.equal(byId.legacy.authMethod, 'apiKey')
  assert.equal(byId.legacy.apiKeySet, true)
  assert.equal(byId.legacy.status, 'available')
  assert.equal(byId.legacy.enabledCount, 1)
})

test('overview sorting puts default holder first, then region priority and localized name', () => {
  const view = buildModelOverview({
    providers: baseProviders,
    defaultModel: { provider: 'relay', modelId: 'm1' },
    preference: 'cn',
    locale: 'zh-CN',
  })
  assert.equal(view.services[0].id, 'relay')
  const rest = view.services.slice(1).map((service) => service.id)
  assert.ok(rest.indexOf('deepseek') < rest.indexOf('openai'))
  assert.ok(rest.indexOf('moonshotai-cn') < rest.indexOf('openai'))

  const withoutExplicitDefault = buildModelOverview({
    providers: baseProviders.filter((item) => item.id !== 'relay'),
    preference: 'cn',
    locale: 'zh-CN',
  })
  assert.equal(withoutExplicitDefault.services[0].id, 'deepseek')

  const intl = buildModelOverview({
    providers: baseProviders.filter((item) => item.id !== 'relay'),
    preference: 'intl',
    locale: 'en',
  })
  assert.equal(intl.services[0].id, 'openai')

  const sorted = sortOverviewServices(
    [{ id: 'relay', name: 'Relay', isDefault: false }, { id: 'deepseek', name: 'DeepSeek', isDefault: true }],
    'cn',
    'en',
  )
  assert.equal(sorted[0].id, 'deepseek')
})

test('logged-out OAuth-capable provider is marked for re-login in overview', () => {
  const view = buildModelOverview({
    providers: [
      provider('anthropic', {
        name: 'Anthropic',
        authType: 'none',
        apiKeySet: false,
        models: [model('claude-sonnet')],
      }),
      provider('local-anthropic', {
        name: 'Local Anthropic-compatible',
        authType: 'none',
        baseUrl: 'http://127.0.0.1:8080/v1',
        models: [model('local-model')],
      }),
    ],
    presets: [
      { id: 'anthropic', name: 'Anthropic', api: 'anthropic-messages', base_url: 'https://api.anthropic.com', models: [], authMethods: ['apiKey', 'oauth'] },
    ],
    preference: 'intl',
    locale: 'en',
  })
  const byId = Object.fromEntries(view.services.map((service) => [service.id, service]))
  assert.equal(byId.anthropic.needsReauth, true)
  assert.equal(byId.anthropic.status, 'reauth')
  assert.equal(byId.anthropic.accessType, 'subscription')
  assert.deepEqual(byId.anthropic.authMethods, ['apiKey', 'oauth'])
  assert.equal(byId['local-anthropic'].needsReauth, false)
  assert.equal(byId['local-anthropic'].status, 'available')
})

test('legacy overview input, catalog preset names and disabled providers', () => {
  const view = buildModelOverview({
    providers: [
      {
        id: 'openai',
        name: '',
        // legacy/api-key shape without auth_type
        api_key_set: true,
        is_enabled: false,
        models: [{ model_id: 'gpt-5', is_enabled: true }],
      },
      {
        id: 'mystery-agent',
        name: 'Mystery Agent',
        auth_type: 'api_key',
        api_key_set: true,
        models: [{ model_id: 'm1', is_enabled: true }],
      },
    ],
    // backend provider-presets response shape
    presets: {
      presets: [
        { id: 'openai', name: 'OpenAI Preset', api: 'openai-responses', base_url: 'https://api.openai.com/v1', models: [], authMethods: ['apiKey', 'oauth'] },
      ],
    },
    preference: 'intl',
    locale: 'en',
  })
  const byId = Object.fromEntries(view.services.map((service) => [service.id, service]))
  assert.equal(byId.openai.name, 'OpenAI Preset')
  assert.equal(byId.openai.providerEnabled, false)
  assert.equal(byId.openai.status, 'disabled')
  assert.equal(byId.openai.statusReason, 'provider-disabled')
  assert.equal(byId.openai.catalogued, true)
  assert.equal(byId['mystery-agent'].catalogued, false)
  assert.equal(byId['mystery-agent'].accessType, 'apiKey')
  assert.equal(byId['mystery-agent'].status, 'available')
})

test('overview empty check and local provider detection', () => {
  const empty = buildModelOverview({ providers: [], preference: 'auto', locale: 'en' })
  assert.equal(empty.isEmpty, true)
  assert.equal(empty.services.length, 0)
  assert.equal(isEmptyModelOverview(empty), true)
  assert.equal(isEmptyModelOverview(null), true)
  assert.equal(isEmptyModelOverview({ services: [{ id: 'x' }] }), false)

  assert.equal(isLocalProviderEntry('ollama', {}), true)
  assert.equal(isLocalProviderEntry('x', { baseUrl: 'http://127.0.0.1:1234/v1' }), true)
  assert.equal(isLocalProviderEntry('x', { base_url: 'http://localhost:8080/v1' }), true)
  assert.equal(isLocalProviderEntry('x', { baseUrl: 'http://[::1]:8000/v1' }), true)
  assert.equal(isLocalProviderEntry('x', { baseUrl: 'https://api.example.com/v1' }), false)
  assert.equal(isLocalProviderEntry('x', { baseUrl: 'not a url' }), false)

  assert.equal(modelOverviewStatusLabelKey('reauth'), 'models.overview.statusReauth')
  assert.equal(modelOverviewStatusLabelKey('disabled'), 'models.overview.statusDisabled')
  assert.equal(modelOverviewStatusLabelKey('available'), 'models.overview.statusAvailable')
})
