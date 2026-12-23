import assert from 'node:assert/strict'
import test from 'node:test'
import {
  buildPresetConnectPayload,
  createModelSetupState,
  modelSetupSummaryActions,
  ModelSetupError,
  normalizeModelSetupSummary,
  reduceModelSetupState,
  retryModelSetupDiscovery,
  runModelSetup,
  runOAuthModelSetup,
} from './model-setup.js'

function connectResponse(overrides = {}) {
  const summary = {
    providerId: 'deepseek',
    providerName: 'DeepSeek',
    authMethod: 'apiKey',
    baselineImported: 2,
    discoveredCount: 3,
    appendedFromDiscovery: 1,
    enabledCount: 3,
    totalCount: 3,
    defaultModel: { provider: 'deepseek', modelId: 'deepseek-chat', autoSet: true },
    enabledScopeAdjusted: false,
    discoveryWarning: null,
    ...overrides.summary,
  }
  return {
    providerId: overrides.providerId || summary.providerId,
    status: overrides.status || 'created',
    provider: overrides.provider || {
      id: summary.providerId,
      name: summary.providerName,
      auth_type: summary.authMethod === 'oauth' ? 'oauth' : 'api_key',
      models: [
        { model_id: 'deepseek-chat', is_enabled: true, is_default: true },
        { model_id: 'deepseek-reasoner', is_enabled: true, is_default: false },
      ],
    },
    summary,
  }
}

test('baseline + discovery success normalizes summary and dispatches events', async () => {
  const calls = []
  let catalogEvents = 0
  let refreshEvents = 0
  const summary = await runModelSetup({
    providerId: 'deepseek',
    providerName: 'DeepSeek',
    name: 'DeepSeek',
    api: 'openai-completions',
    baseUrl: 'https://api.deepseek.com',
    intent: 'recommended',
    baseline: 'catalog',
    auth: { method: 'apiKey', apiKey: 'sk-setup-secret-123' },
    connectProvider: async (payload, opts) => {
      calls.push({ payload, opts })
      return connectResponse()
    },
    notifyModelCatalogChanged: () => { catalogEvents += 1 },
    dispatchModelsRefreshed: () => { refreshEvents += 1 },
  })
  assert.equal(calls.length, 1)
  assert.equal(calls[0].payload.intent, 'recommended')
  assert.equal(calls[0].payload.baseline, 'catalog')
  assert.equal(calls[0].payload.auth.apiKey, 'sk-setup-secret-123')
  assert.equal(calls[0].opts.timeoutMs, 0)
  assert.equal(summary.providerId, 'deepseek')
  assert.equal(summary.authMethod, 'apiKey')
  assert.equal(summary.baselineImported, 2)
  assert.equal(summary.discoveredCount, 3)
  assert.equal(summary.appendedFromDiscovery, 1)
  assert.equal(summary.enabledCount, 3)
  assert.equal(summary.totalCount, 3)
  assert.deepEqual(summary.defaultModel, { provider: 'deepseek', modelId: 'deepseek-chat', autoSet: true })
  assert.equal(summary.discoveryWarning, null)
  assert.equal(summary.canRetryDiscovery, false)
  assert.equal(summary.hasAvailableModels, true)
  assert.equal(catalogEvents, 1)
  assert.equal(refreshEvents, 1)

  const actions = modelSetupSummaryActions(summary)
  assert.equal(actions.startUsing.available, true)
  assert.equal(actions.startUsing.refreshModels, true)
  assert.equal(actions.viewModels.available, true)
  assert.equal(actions.viewModels.destination.providerId, 'deepseek')
  assert.equal(actions.retryDiscovery.available, false)
  assert.equal(actions.addModelsManually.available, false)
  assert.equal(actions.changeDefault.available, true)
})

test('discovery failure keeps baseline usable, offers retry/manual and still dispatches', async () => {
  let catalogEvents = 0
  let refreshEvents = 0
  const summary = await runModelSetup({
    providerId: 'deepseek',
    name: 'DeepSeek',
    api: 'openai-completions',
    baseUrl: 'https://api.deepseek.com',
    auth: { method: 'apiKey', apiKey: 'sk-secret' },
    connectProvider: async () => connectResponse({
      summary: {
        discoveredCount: 0,
        appendedFromDiscovery: 0,
        baselineImported: 2,
        enabledCount: 2,
        totalCount: 2,
        discoveryWarning: 'upstream returned HTTP 502',
      },
    }),
    notifyModelCatalogChanged: () => { catalogEvents += 1 },
    dispatchModelsRefreshed: () => { refreshEvents += 1 },
  })
  assert.equal(summary.baselineImported, 2)
  assert.equal(summary.enabledCount, 2)
  assert.equal(summary.discoveryWarning, 'upstream returned HTTP 502')
  assert.equal(summary.canRetryDiscovery, true)
  assert.equal(catalogEvents, 1)
  assert.equal(refreshEvents, 1)
  const actions = modelSetupSummaryActions(summary)
  assert.equal(actions.startUsing.available, true)
  assert.equal(actions.retryDiscovery.available, true)
  assert.equal(actions.addModelsManually.available, true)
})

test('existing default model is never replaced', async () => {
  let connectPayload = null
  const summary = await runModelSetup({
    providerId: 'openrouter',
    name: 'OpenRouter',
    api: 'openai-completions',
    baseUrl: 'https://openrouter.ai/api/v1',
    auth: { method: 'apiKey', apiKey: 'sk-x' },
    connectProvider: async (payload) => {
      connectPayload = payload
      return connectResponse({
        providerId: 'openrouter',
        summary: {
          providerId: 'openrouter',
          providerName: 'OpenRouter',
          defaultModel: { provider: 'deepseek', modelId: 'deepseek-chat', autoSet: false },
        },
      })
    },
  })
  assert.equal(connectPayload.name, 'OpenRouter')
  assert.deepEqual(summary.defaultModel, { provider: 'deepseek', modelId: 'deepseek-chat', autoSet: false })
  assert.equal(summary.canRetryDiscovery, false)
})

test('OAuth completion calls connect with oauth auth and catalog baseline only', async () => {
  const calls = []
  const summary = await runOAuthModelSetup({
    providerId: 'anthropic',
    name: 'Anthropic',
    api: 'anthropic-messages',
    baseUrl: 'https://api.anthropic.com',
    auth: { method: 'apiKey', apiKey: 'sk-must-be-removed' },
    connectProvider: async (payload) => {
      calls.push(payload)
      return connectResponse({
        providerId: 'anthropic',
        provider: { id: 'anthropic', name: 'Anthropic', auth_type: 'oauth', models: [] },
        summary: {
          providerId: 'anthropic',
          providerName: 'Anthropic',
          authMethod: 'oauth',
          baselineImported: 16,
          enabledCount: 16,
          totalCount: 16,
        },
      })
    },
  })
  assert.equal(calls.length, 1)
  assert.deepEqual(calls[0].auth, { method: 'oauth' })
  assert.equal(calls[0].baseline, 'catalog')
  assert.equal(calls[0].intent, 'recommended')
  assert.equal('apiKey' in calls[0], false)
  assert.equal(summary.authMethod, 'oauth')
  assert.equal(summary.baselineImported, 16)
})

test('connect errors redact credentials, preserve metadata and support timeout/abort', async () => {
  const secret = 'sk-connect-secret-98765'
  await assert.rejects(
    () => runModelSetup({
      providerId: 'deepseek',
      name: 'DeepSeek',
      api: 'openai-completions',
      baseUrl: 'https://api.deepseek.com',
      auth: { method: 'apiKey', apiKey: secret },
      connectProvider: async () => {
        const error = new Error(`upstream rejected ${secret}`)
        error.status = 400
        error.code = 'upstream_error'
        error.field = 'auth'
        throw error
      },
    }),
    (error) => {
      assert.ok(error instanceof ModelSetupError)
      assert.equal(error.stage, 'connect')
      assert.equal(error.status, 400)
      assert.equal(error.code, 'upstream_error')
      assert.equal(error.field, 'auth')
      assert.equal(error.message.includes(secret), false)
      assert.match(error.message, /\*\*\*/)
      return true
    },
  )

  await assert.rejects(
    () => runModelSetup({
      providerId: 'deepseek',
      name: 'DeepSeek',
      api: 'openai-completions',
      baseUrl: 'https://api.deepseek.com',
      auth: { method: 'apiKey', apiKey: secret },
      timeoutMs: 20,
      connectProvider: () => new Promise(() => {}),
    }),
    (error) => error instanceof ModelSetupError && error.timeout === true && error.stage === 'connect',
  )

  const controller = new AbortController()
  const pending = runModelSetup({
    providerId: 'deepseek',
    name: 'DeepSeek',
    api: 'openai-completions',
    baseUrl: 'https://api.deepseek.com',
    signal: controller.signal,
    connectProvider: () => new Promise(() => {}),
  })
  controller.abort()
  await assert.rejects(() => pending, (error) => error instanceof ModelSetupError && error.aborted === true)
})

test('retry discovery merges missing models without calling connect or rewriting credentials', async () => {
  const connectCalls = []
  const importCalls = []
  let catalogEvents = 0
  let refreshEvents = 0
  const previous = {
    providerId: 'deepseek',
    providerName: 'DeepSeek',
    status: 'created',
    authMethod: 'apiKey',
    baselineImported: 2,
    discoveredCount: 0,
    appendedFromDiscovery: 0,
    enabledCount: 2,
    totalCount: 2,
    defaultModel: { provider: 'deepseek', modelId: 'deepseek-chat', autoSet: true },
    enabledScopeAdjusted: false,
    discoveryWarning: 'upstream returned HTTP 502',
    reauthRequired: false,
    canRetryDiscovery: true,
    hasAvailableModels: true,
  }
  const summary = await retryModelSetupDiscovery({
    providerId: 'deepseek',
    summary: previous,
    api: {
      connectProvider: async () => { connectCalls.push(1); throw new Error('must not connect') },
      discoverModels: async (id, opts) => {
        assert.equal(id, 'deepseek')
        assert.equal(opts.timeoutMs, 0)
        return {
          endpoint: 'https://api.deepseek.com/v1/models',
          models: [
            { model_id: 'deepseek-chat', name: 'DeepSeek Chat', already_added: true },
            { model_id: 'deepseek-new', name: 'DeepSeek New', context_window: 128000, reasoning: true },
            { model_id: 'deepseek-new', name: 'Duplicate' },
          ],
        }
      },
      importModels: async (id, models) => {
        importCalls.push({ id, models })
        return { added: 1 }
      },
    },
    notifyModelCatalogChanged: () => { catalogEvents += 1 },
    dispatchModelsRefreshed: () => { refreshEvents += 1 },
  })
  assert.equal(connectCalls.length, 0)
  assert.equal(importCalls.length, 1)
  assert.equal(importCalls[0].id, 'deepseek')
  assert.deepEqual(importCalls[0].models, [{
    model_id: 'deepseek-new',
    name: 'DeepSeek New',
    reasoning: true,
    context_window: 128000,
  }])
  assert.equal(summary.discoveredCount, 2)
  assert.equal(summary.appendedFromDiscovery, 1)
  assert.equal(summary.totalCount, 3)
  assert.equal(summary.enabledCount, 3)
  assert.equal(summary.discoveryWarning, null)
  assert.equal(summary.canRetryDiscovery, false)
  assert.deepEqual(summary.defaultModel, previous.defaultModel)
  assert.equal(catalogEvents, 1)
  assert.equal(refreshEvents, 1)
})

test('retry discovery failure returns a retryable warning without import/connect or events', async () => {
  let events = 0
  const previous = {
    providerId: 'deepseek',
    providerName: 'DeepSeek',
    totalCount: 2,
    enabledCount: 2,
    appendedFromDiscovery: 0,
    discoveredCount: 0,
    defaultModel: { provider: 'deepseek', modelId: 'deepseek-chat', autoSet: false },
    discoveryWarning: 'old',
    canRetryDiscovery: true,
  }
  const summary = await retryModelSetupDiscovery({
    providerId: 'deepseek',
    summary: previous,
    api: {
      connectProvider: async () => { throw new Error('must not connect') },
      discoverModels: async () => { throw new Error('discovery timeout sk-secret') },
      importModels: async () => { throw new Error('must not import') },
    },
    secrets: ['sk-secret'],
    notifyModelCatalogChanged: () => { events += 1 },
    dispatchModelsRefreshed: () => { events += 1 },
  })
  assert.equal(events, 0)
  assert.equal(summary.discoveryWarning.includes('sk-secret'), false)
  assert.equal(summary.canRetryDiscovery, true)
  assert.equal(summary.totalCount, 2)
  assert.deepEqual(summary.defaultModel, previous.defaultModel)
})

test('setup state machine handles done actions, failure and back', () => {
  let state = createModelSetupState()
  state = reduceModelSetupState(state, { type: 'begin', providerId: 'deepseek', providerName: 'DeepSeek' })
  assert.equal(state.status, 'connecting')
  const summary = normalizeModelSetupSummary(connectResponse())
  state = reduceModelSetupState(state, { type: 'done', summary })
  assert.equal(state.status, 'done')
  assert.equal(state.canRetryDiscovery, false)
  const viewed = reduceModelSetupState(state, { type: 'action', action: 'view-models' })
  assert.equal(viewed.status, 'viewing')
  assert.deepEqual(viewed.actionEffect, { type: 'open-provider-detail', providerId: 'deepseek' })
  const back = reduceModelSetupState(viewed, { type: 'back' })
  assert.equal(back.status, 'done')
  const starting = reduceModelSetupState(state, { type: 'action', action: 'start-using' })
  assert.equal(starting.actionEffect.type, 'close-settings')
  assert.equal(starting.actionEffect.refreshModels, true)
  const failed = reduceModelSetupState(state, { type: 'fail', message: 'boom' })
  assert.equal(failed.status, 'error')
  const retrying = reduceModelSetupState({ ...failed, providerId: 'deepseek' }, { type: 'retry-discovery' })
  assert.equal(retrying.status, 'connecting')
})

test('buildPresetConnectPayload uses preset metadata and catalog baseline', () => {
  const payload = buildPresetConnectPayload(
    { id: 'openai', name: 'OpenAI', api: 'openai-responses', base_url: 'https://api.openai.com/v1' },
    { method: 'apiKey', apiKey: 'sk-1' },
  )
  assert.deepEqual(payload, {
    intent: 'recommended',
    providerId: 'openai',
    providerName: 'OpenAI',
    name: 'OpenAI',
    api: 'openai-responses',
    baseUrl: 'https://api.openai.com/v1',
    auth: { method: 'apiKey', apiKey: 'sk-1' },
    baseline: 'catalog',
  })
})
