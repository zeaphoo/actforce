import assert from 'node:assert/strict'
import test from 'node:test'
import { resolveAssistantModelName } from './model-display.js'

const providers = [
  {
    id: 'prov-1',
    name: 'ActForce AI',
    models: [
      { id: 'row-1', model_id: 'deepseek-flash', name: 'DeepSeek Flash' },
      { id: 'row-2', model_id: 'gpt-4o', name: '' },
    ],
  },
  {
    id: 'prov-2',
    name: 'Other',
    models: [{ id: 'row-3', model_id: 'claude-sonnet', name: 'Claude Sonnet' }],
  },
]

test('message provider and model resolve to the configured display name', () => {
  assert.equal(
    resolveAssistantModelName(
      { provider: 'prov-1', model: 'deepseek-flash' },
      { providers },
    ),
    'DeepSeek Flash',
  )
  // Provider may be stored as its display name, and responseModel can carry a
  // provider-prefixed/suffixed model id.
  assert.equal(
    resolveAssistantModelName(
      { provider: 'ActForce AI', responseModel: 'prov-1/deepseek-flash' },
      { providers },
    ),
    'DeepSeek Flash',
  )
})

test('empty configured model names fall back to the model id', () => {
  assert.equal(
    resolveAssistantModelName(
      { provider: 'prov-1', model: 'gpt-4o' },
      { providers },
    ),
    'gpt-4o',
  )
})

test('message model fields still resolve without a provider match', () => {
  assert.equal(
    resolveAssistantModelName(
      { provider: 'missing-provider', model: 'claude-sonnet' },
      { providers },
    ),
    'Claude Sonnet',
  )
  assert.equal(
    resolveAssistantModelName(
      { model: 'claude-sonnet' },
      { providers },
    ),
    'Claude Sonnet',
  )
})

test('unknown catalog entries fall back to the message model instead of an empty label', () => {
  assert.equal(
    resolveAssistantModelName(
      { provider: 'prov-1', model: 'custom-model' },
      { providers },
    ),
    'custom-model',
  )
  assert.equal(
    resolveAssistantModelName(
      { responseModel: 'custom-model' },
      { providers },
    ),
    'custom-model',
  )
  assert.equal(
    resolveAssistantModelName({ provider: 'prov-1' }, { providers }),
    'prov-1',
  )
})

test('messages without model fields use the selection fallbacks in order', () => {
  assert.equal(
    resolveAssistantModelName(
      { role: 'assistant', content: [] },
      {
        providers,
        currentModel: { id: 'row-3', model_id: 'claude-sonnet', name: 'Claude Sonnet' },
        effectiveModelName: 'Effective Name',
        sessionModel: { provider: 'prov-1', modelId: 'deepseek-flash', name: 'Session Name' },
      },
    ),
    'Claude Sonnet',
  )
  assert.equal(
    resolveAssistantModelName(
      { role: 'assistant', content: [] },
      { providers, effectiveModelName: 'Effective Name' },
    ),
    'Effective Name',
  )
  assert.equal(
    resolveAssistantModelName(
      { role: 'assistant', content: [] },
      { providers, sessionModel: { provider: 'prov-1', modelId: 'deepseek-flash', name: 'Session Name' } },
    ),
    'Session Name',
  )
  assert.equal(resolveAssistantModelName({ role: 'assistant' }, {}), undefined)
  assert.equal(resolveAssistantModelName(null, { providers }), undefined)
})
