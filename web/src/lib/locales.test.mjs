import assert from 'node:assert/strict'
import test from 'node:test'
import en from '../locales/en.js'
import zh from '../locales/zh.js'
import { PROVIDER_CATALOG, providerTagline } from './models/provider-catalog.js'
import { LOCAL_PROVIDER_PRESETS } from './models/local-providers.js'
import { modelSetupSummaryActions } from './models/model-setup.js'
import { modelOverviewStatusLabelKey } from './models/model-overview.js'
import { PROVIDER_USAGE_IDS, providerUsageStatusLabelKey } from './models/provider-usage.js'

function flattenKeys(value, prefix = '') {
  if (value === null || typeof value !== 'object') return [prefix]
  const keys = []
  for (const [key, child] of Object.entries(value)) {
    const next = prefix ? `${prefix}.${key}` : key
    if (child !== null && typeof child === 'object') keys.push(...flattenKeys(child, next))
    else keys.push(next)
  }
  return keys
}

function lookup(dict, key) {
  return key.split('.').reduce((acc, part) => (acc && typeof acc === 'object' ? acc[part] : undefined), dict)
}

test('en and zh locale files contain identical key sets', () => {
  const enKeys = new Set(flattenKeys(en))
  const zhKeys = new Set(flattenKeys(zh))
  const missingInZh = [...enKeys].filter((key) => !zhKeys.has(key))
  const missingInEn = [...zhKeys].filter((key) => !enKeys.has(key))
  assert.deepEqual(missingInZh, [])
  assert.deepEqual(missingInEn, [])
})

test('model catalog taglines, setup actions, local presets and usage keys exist in both locales', () => {
  const keys = new Set()
  for (const entry of Object.values(PROVIDER_CATALOG)) {
    if (entry.tagline) keys.add(entry.tagline)
  }
  for (const preset of LOCAL_PROVIDER_PRESETS) keys.add(preset.nameKey)
  const actions = modelSetupSummaryActions({
    providerId: 'deepseek',
    providerName: 'DeepSeek',
    enabledCount: 1,
    totalCount: 1,
    discoveryWarning: null,
    canRetryDiscovery: false,
    defaultModel: { provider: 'deepseek', modelId: 'm', autoSet: true },
  })
  for (const action of Object.values(actions)) keys.add(action.labelKey)
  keys.add(modelOverviewStatusLabelKey('available'))
  keys.add(modelOverviewStatusLabelKey('disabled'))
  keys.add(modelOverviewStatusLabelKey('reauth'))
  for (const status of ['ready', 'auth-unavailable', 'query-failed', 'unsupported', 'error']) {
    keys.add(providerUsageStatusLabelKey(status))
  }
  for (const key of [
    'chat.model.emptyAdminHint',
    'chat.model.configureModels',
    'chat.model.contactAdmin',
    'providerUsage.usage',
    'providerUsage.notQueried',
    'providerUsage.refresh',
    'providerUsage.refreshing',
    'providerUsage.updated',
    'providerUsage.queryFailed',
    'providerUsage.available',
    'providerUsage.used',
    'providerUsage.resetsIn',
    'providerUsage.windowRolling',
    'providerUsage.windowWeekly',
    'providerUsage.windowMonthly',
    'providerUsage.unitDay',
    'providerUsage.unitHour',
    'providerUsage.unitMinute',
  ]) keys.add(key)

  for (const key of keys) {
    assert.equal(typeof lookup(en, key), 'string', `en missing ${key}`)
    assert.equal(typeof lookup(zh, key), 'string', `zh missing ${key}`)
    assert.notEqual(lookup(en, key).trim(), '', `en blank ${key}`)
    assert.notEqual(lookup(zh, key).trim(), '', `zh blank ${key}`)
  }
  for (const id of PROVIDER_USAGE_IDS) {
    assert.equal(typeof lookup(en, `providerUsage.${id}`), 'undefined')
  }
  assert.equal(providerTagline('opencode-go'), 'models.providerTagline.opencode-go')
})
