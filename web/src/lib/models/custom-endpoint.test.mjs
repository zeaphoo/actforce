import assert from 'node:assert/strict'
import test from 'node:test'
import {
  CUSTOM_API_OPTIONS,
  buildCustomConnectRequest,
  createManualModelDraft,
  customDiscoveryModels,
  findReusableCustomProvider,
  headersFromRows,
  headersToRows,
  isBlankManualModelDraft,
  isCustomApiFormat,
  mapConnectErrorToFieldErrors,
  mergeConnectModels,
  needsManualModelFallback,
  normalizeHeadersInput,
  normalizeProviderBaseUrl,
  parseCompatInput,
  sanitizeEndpointErrorMessage,
  validateCustomEndpoint,
  validateManualModelDraft,
} from './custom-endpoint.js'

test('URL normalization matches backend semantics including Anthropic /v1 trimming', () => {
  assert.equal(normalizeProviderBaseUrl('openai-completions', 'HTTPS://Example.COM:443/v1///'), 'https://example.com/v1')
  assert.equal(normalizeProviderBaseUrl('anthropic-messages', 'https://api.anthropic.com/v1/'), 'https://api.anthropic.com')
  assert.equal(normalizeProviderBaseUrl('openai-responses', 'http://localhost:80/v1'), 'http://localhost/v1')
  assert.equal(normalizeProviderBaseUrl('openai-completions', ' http://x.test '), 'http://x.test')
  assert.equal(normalizeProviderBaseUrl('openai-completions', 'http://user:pass@x.test'), null)
  assert.equal(normalizeProviderBaseUrl('openai-completions', 'http://x.test/?a=1'), null)
  assert.equal(normalizeProviderBaseUrl('openai-completions', 'http://x.test/#frag'), null)
  assert.equal(normalizeProviderBaseUrl('openai-completions', 'ftp://x.test'), null)
  assert.equal(normalizeProviderBaseUrl('openai-completions', 'not a url'), null)
  assert.equal(normalizeProviderBaseUrl('openai-completions', 'http://x.test:0'), null)
  assert.equal(normalizeProviderBaseUrl('openai-completions', 'http://x.test:99999'), null)
})

test('headers and compat conversion accepts rows, records and JSON strings', () => {
  assert.deepEqual(headersToRows({ 'X-A': '1', 'X-B': 2 }), [{ key: 'X-A', value: '1' }, { key: 'X-B', value: '2' }])
  assert.deepEqual(headersFromRows([{ key: ' X-A ', value: '1' }, { key: '', value: 'skip' }, { key: 'X-C', value: 3 }]), {
    'X-A': '1',
    'X-C': '3',
  })
  assert.deepEqual(normalizeHeadersInput('{"X-A":"1"}'), { 'X-A': '1' })
  assert.deepEqual(normalizeHeadersInput([{ key: 'X-A', value: '1' }]), { 'X-A': '1' })
  assert.equal(normalizeHeadersInput('not json'), null)
  assert.deepEqual(parseCompatInput('{"thinkingFormat":"deepseek"}'), { thinkingFormat: 'deepseek' })
  assert.equal(parseCompatInput('[]'), null)
  assert.equal(parseCompatInput('{bad'), null)
})

test('manual model drafts validate and transform to connect model fields', () => {
  assert.deepEqual(createManualModelDraft(), {
    id: '', name: '', contextWindow: '', maxTokens: '', reasoning: false, image: false,
  })
  assert.equal(isBlankManualModelDraft(createManualModelDraft()), true)
  assert.equal(isBlankManualModelDraft({ ...createManualModelDraft(), id: 'm1' }), false)

  const result = validateManualModelDraft({
    id: 'm1',
    name: 'Model One',
    api: 'anthropic-messages',
    baseUrl: 'https://api.example.com/v1/',
    contextWindow: '128000',
    maxTokens: '8192',
    reasoning: true,
    image: true,
    cost: { input: '1.5', output: '2', cacheRead: 0.5 },
    thinkingLevelMap: '{"high":"high"}',
    headers: [{ key: 'X-Test', value: 'yes' }],
    compat: '{"supportsStore":true}',
  })
  assert.equal(result.ok, true)
  assert.deepEqual(result.model, {
    modelId: 'm1',
    name: 'Model One',
    api: 'anthropic-messages',
    baseUrl: 'https://api.example.com',
    contextWindow: 128000,
    maxTokens: 8192,
    reasoning: true,
    input: ['text', 'image'],
    cost: { input: 1.5, output: 2, cacheRead: 0.5 },
    thinkingLevelMap: { high: 'high' },
    headers: { 'X-Test': 'yes' },
    compat: { supportsStore: true },
  })

  assert.deepEqual(validateManualModelDraft({ ...createManualModelDraft() }).errors, ['modelIdRequired'])
  assert.ok(validateManualModelDraft({ ...createManualModelDraft(), id: 'm1', contextWindow: '0' }).errors.includes('modelNumberInvalid'))
  assert.ok(validateManualModelDraft({ ...createManualModelDraft(), id: 'm1', api: 'google' }).errors.includes('modelApiInvalid'))
  assert.ok(validateManualModelDraft({ ...createManualModelDraft(), id: 'm1', baseUrl: 'ftp://x' }).errors.includes('modelBaseUrlInvalid'))
  assert.ok(validateManualModelDraft({ ...createManualModelDraft(), id: 'm1', cost: '{bad' }).errors.includes('modelCostInvalid'))
  assert.ok(
    validateManualModelDraft({ ...createManualModelDraft(), id: 'm1' }, { seenIds: new Set(['m1']) }).errors.includes('modelDuplicate'),
  )
})

test('custom endpoint validation maps field errors and detects same URL+api reuse', () => {
  assert.deepEqual([...CUSTOM_API_OPTIONS], ['openai-completions', 'openai-responses', 'anthropic-messages'])
  assert.equal(isCustomApiFormat('openai-completions'), true)
  assert.equal(isCustomApiFormat('google-generative-ai'), false)

  const existing = [
    { id: 'relay', name: 'Relay', api: 'openai-completions', base_url: 'https://relay.example.com/v1/' },
    { id: 'taken', name: 'Existing Name', api: 'openai-completions', base_url: 'https://other.example/v1' },
  ]

  const empty = validateCustomEndpoint({ name: '', api: '', baseUrl: '', apiKey: '' }, existing)
  assert.deepEqual(empty.fieldErrors, {
    baseUrl: 'baseUrlRequired',
    api: 'apiRequired',
  })

  const invalid = validateCustomEndpoint({
    name: 'New',
    api: 'bogus',
    baseUrl: 'ftp://bad',
    headers: '{broken',
    compat: '[]',
    manualModels: [{ ...createManualModelDraft(), id: 'm1', contextWindow: 'nope' }],
  }, existing)
  assert.equal(invalid.fieldErrors.baseUrl, 'baseUrlInvalid')
  assert.equal(invalid.fieldErrors.api, 'apiInvalid')
  assert.equal(invalid.fieldErrors.headers, 'headersInvalid')
  assert.equal(invalid.fieldErrors.compat, 'compatInvalid')
  assert.equal(invalid.fieldErrors.models, 'modelNumberInvalid')

  const reuse = validateCustomEndpoint({
    name: '',
    api: 'openai-completions',
    baseUrl: 'https://relay.example.com/v1',
    headers: [{ key: 'X-A', value: '1' }],
    compat: { foo: true },
    manualModels: [{ ...createManualModelDraft(), id: 'm2', name: 'M2' }],
  }, existing)
  assert.deepEqual(reuse.fieldErrors, {})
  assert.equal(reuse.reuseProvider.id, 'relay')
  assert.equal(reuse.normalizedBaseUrl, 'https://relay.example.com/v1')
  assert.equal(reuse.defaultName, 'relay.example.com')
  assert.deepEqual(reuse.headers, { 'X-A': '1' })
  assert.deepEqual(reuse.compat, { foo: true })
  assert.equal(reuse.manualModels.length, 1)

  assert.equal(findReusableCustomProvider(existing, 'https://relay.example.com/v1', 'openai-responses'), undefined)
  assert.equal(findReusableCustomProvider(existing, 'https://relay.example.com/v1', 'openai-completions').id, 'relay')

  const conflict = validateCustomEndpoint({
    name: 'existing name',
    api: 'openai-completions',
    baseUrl: 'https://new.example/v1',
  }, existing)
  assert.equal(conflict.fieldErrors.name, 'nameConflict')

  const sameNameSameUrl = validateCustomEndpoint({
    name: 'existing name',
    api: 'openai-completions',
    baseUrl: 'https://other.example/v1',
  }, existing)
  assert.equal(sameNameSameUrl.fieldErrors.name, undefined)
  assert.equal(sameNameSameUrl.reuseProvider.id, 'taken')
})

test('discovered models merge with manual models and build ActForce connect payload', () => {
  const discovered = customDiscoveryModels({
    models: [
      { model_id: 'discovered-a', name: 'A', context_window: 1000, already_added: false },
      { model_id: 'discovered-b', cost: { input: 1, output: 2 } },
    ],
  })
  assert.deepEqual(discovered.map((model) => model.modelId), ['discovered-a', 'discovered-b'])
  assert.equal(needsManualModelFallback([], []), true)
  assert.equal(needsManualModelFallback(discovered, []), false)

  const merged = mergeConnectModels(discovered, [
    { modelId: 'discovered-a', name: 'Manual A Override', reasoning: true },
    { modelId: 'manual-c', contextWindow: 4096 },
    { modelId: 'manual-c', contextWindow: 8192 },
  ])
  assert.deepEqual(merged, [
    { modelId: 'discovered-a', name: 'Manual A Override', contextWindow: 1000, reasoning: true },
    { modelId: 'discovered-b', cost: { input: 1, output: 2 } },
    { modelId: 'manual-c', contextWindow: 8192 },
  ])

  const existing = [{ id: 'relay', name: 'Relay', api: 'openai-completions', base_url: 'https://relay.example.com/v1/', models: [{ id: 'old' }] }]
  const input = {
    name: '',
    api: 'openai-completions',
    baseUrl: 'https://relay.example.com/v1/',
    apiKey: 'sk-custom-key-12345',
    headers: [{ key: 'X-Trace', value: '1' }],
    compat: { thinkingFormat: 'deepseek' },
    manualModels: [{ ...createManualModelDraft(), id: 'manual-m', name: 'Manual M', reasoning: true, image: true }],
  }
  const built = buildCustomConnectRequest({
    input,
    existingProviders: existing,
    discoveredModels: discovered,
  })
  assert.equal(built.ok, true)
  assert.deepEqual(built.request, {
    intent: 'custom',
    providerId: 'relay',
    name: 'Relay',
    api: 'openai-completions',
    baseUrl: 'https://relay.example.com/v1',
    auth: { method: 'apiKey', apiKey: 'sk-custom-key-12345' },
    models: [
      { modelId: 'discovered-a', name: 'A', contextWindow: 1000 },
      { modelId: 'discovered-b', cost: { input: 1, output: 2 } },
      { modelId: 'manual-m', name: 'Manual M', reasoning: true, input: ['text', 'image'] },
    ],
    headers: { 'X-Trace': '1' },
    compat: { thinkingFormat: 'deepseek' },
  })
  assert.equal('apiKey' in built.request, false)

  const noKey = buildCustomConnectRequest({
    input: {
      name: 'My Gateway',
      api: 'openai-responses',
      baseUrl: 'https://gw.example/v1/',
      apiKey: '',
      headers: {},
      compat: {},
      manualModels: [{ ...createManualModelDraft(), id: 'm1' }],
    },
    existingProviders: [],
  })
  assert.equal(noKey.ok, true)
  assert.deepEqual(noKey.request.auth, { method: 'none' })
  assert.equal(noKey.request.providerId, 'my-gateway')
  assert.equal(noKey.request.name, 'My Gateway')
  assert.equal(noKey.request.baseUrl, 'https://gw.example/v1')

  const needsManual = buildCustomConnectRequest({
    input: { name: 'Empty', api: 'openai-completions', baseUrl: 'https://empty.example/v1' },
    existingProviders: [],
    discoveredModels: [],
  })
  assert.equal(needsManual.ok, false)
  assert.equal(needsManual.validation.fieldErrors.models, 'modelRequired')
  assert.equal(needsManual.requiresManualModels, true)

  const invalid = buildCustomConnectRequest({
    input: { name: '', api: 'bogus', baseUrl: 'ftp://x' },
    existingProviders: [],
  })
  assert.equal(invalid.ok, false)
  assert.equal(invalid.validation.fieldErrors.api, 'apiInvalid')
})

test('server connect errors map to field errors and are redacted', () => {
  const secret = 'sk-custom-secret-999'
  const conflict = mapConnectErrorToFieldErrors({
    status: 409,
    data: { error: 'name_conflict', detail: 'provider name already exists', field: 'name' },
  })
  assert.deepEqual(conflict.fieldErrors, { name: 'nameConflict' })

  const urlError = mapConnectErrorToFieldErrors({
    status: 400,
    data: { error: 'validation_error', detail: 'bad url', field: 'baseUrl' },
  })
  assert.deepEqual(urlError.fieldErrors, { baseUrl: 'baseUrlInvalid' })

  const modelsError = mapConnectErrorToFieldErrors({
    status: 400,
    data: { error: 'validation_error', detail: 'models[0]: duplicate model', field: 'models' },
  })
  assert.deepEqual(modelsError.fieldErrors, { models: 'modelDuplicate' })

  const authError = mapConnectErrorToFieldErrors({
    status: 400,
    data: { error: 'upstream_error', detail: `rejected ${secret}`, field: 'auth.apiKey' },
  }, [secret])
  assert.deepEqual(authError.fieldErrors, { apiKey: 'apiKeyInvalid' })
  assert.equal(authError.message.includes(secret), false)
  assert.equal(sanitizeEndpointErrorMessage(`bad ${secret}`, secret).includes(secret), false)
})
