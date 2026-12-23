import assert from 'node:assert/strict'
import test from 'node:test'
import {
  PROVIDER_USAGE_IDS,
  PROVIDER_USAGE_STORAGE_PREFIX,
  bucketUsedPercent,
  clearProviderUsageCache,
  formatCurrencyValue,
  formatUsageAmount,
  formatUsageBucketValue,
  formatUsageCapturedAt,
  formatUsageMetricValue,
  formatUsageReport,
  formatUsageResetRelative,
  isProviderUsageId,
  isValidUsageResponse,
  mapProviderUsageStatus,
  normalizeUsageResponse,
  providerUsageCacheKey,
  providerUsageStatusLabelKey,
  providerUsageWindowLabelKey,
  readProviderUsageCache,
  validateUsageReport,
  writeProviderUsageCache,
} from './provider-usage.js'

function validResponse(providerId = 'opencode-go') {
  return {
    providerId,
    status: 'ready',
    report: {
      providerId,
      providerName: 'OpenCode Go',
      capturedAt: 1_700_000_000_000,
      buckets: [
        {
          id: 'rolling',
          label: 'Rolling',
          used: 25,
          remaining: 75,
          limit: 100,
          unit: 'percent',
          resetsAt: 1_700_003_600,
        },
        { id: 'balance-usd', label: 'Balance', remaining: 12.5, unit: 'currency', currency: 'USD' },
      ],
      metrics: [
        { id: 'usage', label: 'Usage', value: 3.5, unit: 'currency', currency: 'CNY' },
        { id: 'requests', label: 'Requests', value: 42 },
      ],
    },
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

test('supported provider ids match the backend usage table', () => {
  assert.deepEqual([...PROVIDER_USAGE_IDS].sort(), [
    'deepseek', 'kimi-coding', 'minimax', 'minimax-cn', 'moonshotai',
    'moonshotai-cn', 'openai-codex', 'opencode-go', 'openrouter', 'vercel-ai-gateway',
  ].sort())
  for (const id of PROVIDER_USAGE_IDS) assert.equal(isProviderUsageId(id), true)
  assert.equal(isProviderUsageId('anthropic'), false)
  assert.equal(isProviderUsageId(''), false)
})

test('localStorage cache key, validation and corrupt fallback', () => {
  assert.equal(PROVIDER_USAGE_STORAGE_PREFIX, 'actforce:provider-usage:v2:')
  assert.equal(providerUsageCacheKey('deepseek'), 'actforce:provider-usage:v2:deepseek')

  const response = validResponse('deepseek')
  assert.equal(validateUsageReport(response.report), true)
  assert.equal(isValidUsageResponse(response, 'deepseek'), true)
  assert.equal(isValidUsageResponse(response, 'other'), false)
  assert.equal(isValidUsageResponse({ status: 'query-failed' }), false)
  assert.equal(validateUsageReport({ capturedAt: 'x', buckets: [], metrics: [] }), false)
  assert.equal(validateUsageReport({ capturedAt: 1, buckets: 'no', metrics: [] }), false)

  const storage = fakeStorage()
  assert.equal(readProviderUsageCache('deepseek', storage), null)
  assert.equal(writeProviderUsageCache('deepseek', response, storage), true)
  assert.deepEqual(readProviderUsageCache('deepseek', storage), response)
  assert.equal(storage.values.has('actforce:provider-usage:v2:deepseek'), true)

  // non-ready or invalid snapshots are never written
  assert.equal(writeProviderUsageCache('deepseek', { status: 'query-failed', message: 'x' }, storage), false)
  assert.equal(writeProviderUsageCache('deepseek', { status: 'ready', report: { buckets: [] } }, storage), false)

  const corrupt = fakeStorage({ 'actforce:provider-usage:v2:deepseek': '{not json' })
  assert.equal(readProviderUsageCache('deepseek', corrupt), null)
  assert.equal(corrupt.values.has('actforce:provider-usage:v2:deepseek'), false)

  const wrongShape = fakeStorage({
    'actforce:provider-usage:v2:deepseek': JSON.stringify({ status: 'ready', report: { capturedAt: 1, buckets: [], metrics: [] } }),
  })
  assert.equal(readProviderUsageCache('deepseek', wrongShape), null)

  const throwing = {
    getItem: () => { throw new Error('blocked') },
    setItem: () => { throw new Error('blocked') },
    removeItem: () => { throw new Error('blocked') },
  }
  assert.equal(readProviderUsageCache('deepseek', throwing), null)
  assert.equal(writeProviderUsageCache('deepseek', response, throwing), false)
  assert.equal(clearProviderUsageCache('deepseek', storage), true)
  assert.equal(storage.values.has('actforce:provider-usage:v2:deepseek'), false)
})

test('status mapping and response normalization', () => {
  assert.deepEqual(mapProviderUsageStatus('ready'), { status: 'ready', kind: 'ready', ok: true, requiresAuth: false, canRetry: false })
  assert.deepEqual(mapProviderUsageStatus('auth-unavailable'), {
    status: 'auth-unavailable', kind: 'auth-unavailable', ok: false, requiresAuth: true, canRetry: false,
  })
  assert.deepEqual(mapProviderUsageStatus('query-failed'), {
    status: 'query-failed', kind: 'query-failed', ok: false, requiresAuth: false, canRetry: true,
  })
  assert.equal(mapProviderUsageStatus('unsupported_provider').kind, 'unsupported')
  assert.equal(mapProviderUsageStatus('weird').kind, 'error')

  const normalized = normalizeUsageResponse(validResponse('openrouter'), { providerId: 'openrouter' })
  assert.equal(normalized.ok, true)
  assert.equal(normalized.cacheable, true)
  assert.equal(normalized.report.providerId, 'openrouter')

  const failed = normalizeUsageResponse({ providerId: 'deepseek', status: 'auth-unavailable', message: 'Sign in' })
  assert.equal(failed.ok, false)
  assert.equal(failed.requiresAuth, true)
  assert.equal(failed.report, null)
  assert.equal(failed.message, 'Sign in')
  assert.equal(failed.cacheable, false)

  assert.equal(providerUsageStatusLabelKey('ready'), 'providerUsage.statusReady')
  assert.equal(providerUsageStatusLabelKey('auth-unavailable'), 'providerUsage.statusAuthUnavailable')
  assert.equal(providerUsageStatusLabelKey('query-failed'), 'providerUsage.statusQueryFailed')
  assert.equal(providerUsageStatusLabelKey('unsupported'), 'providerUsage.statusUnsupported')
  assert.equal(providerUsageStatusLabelKey('x'), 'providerUsage.statusError')
})

test('percent calculations and formatting helpers', () => {
  assert.equal(bucketUsedPercent({ unit: 'percent', used: 25 }), 25)
  assert.equal(bucketUsedPercent({ unit: 'percent', remaining: 75 }), 25)
  assert.equal(bucketUsedPercent({ unit: 'percent', used: 150 }), 100)
  assert.equal(bucketUsedPercent({ unit: 'percent', used: -10 }), 0)
  assert.equal(bucketUsedPercent({ unit: 'currency', used: 1 }), undefined)

  assert.equal(formatUsageAmount(12), '12')
  assert.equal(formatUsageAmount(12.5), '12.50')
  assert.equal(formatUsageAmount('7.25'), '7.25')
  assert.equal(formatUsageAmount(undefined), '-')
  assert.equal(formatCurrencyValue(1.5, 'USD'), '$1.50')
  assert.equal(formatCurrencyValue(2, 'CNY'), 'CNY 2')

  assert.equal(formatUsageBucketValue({ unit: 'currency', currency: 'USD', remaining: 12.5 }), '$12.50')
  assert.equal(formatUsageBucketValue({ unit: 'currency', currency: 'CNY', limit: 100 }), 'CNY 100')
  assert.equal(formatUsageBucketValue({ unit: 'count', remaining: 8, limit: 10 }), '8 / 10')
  assert.equal(formatUsageBucketValue({ unit: 'percent', used: 42 }), '42%')
  assert.equal(formatUsageBucketValue({ unit: 'count', period: 'monthly' }), 'monthly')
  assert.equal(formatUsageBucketValue({ unit: 'count' }, 'Available'), 'Available')

  assert.equal(formatUsageMetricValue({ value: 3.5, unit: 'currency', currency: 'USD' }), '$3.50')
  assert.equal(formatUsageMetricValue({ value: 42.2, unit: 'percent' }), '42%')
  assert.equal(formatUsageMetricValue({ value: 42 }), '42')
  assert.equal(formatUsageMetricValue({ value: 'ok' }), 'ok')
  assert.equal(formatUsageResetRelative(1000 + 3600, 1000 * 1000), '1h')
  assert.equal(formatUsageResetRelative(1000 + 90, 1000 * 1000), '2m')
  assert.equal(providerUsageWindowLabelKey('rolling'), 'providerUsage.windowRolling')
  assert.equal(providerUsageWindowLabelKey('weekly'), 'providerUsage.windowWeekly')
  assert.equal(providerUsageWindowLabelKey('monthly'), 'providerUsage.windowMonthly')
  assert.equal(providerUsageWindowLabelKey('other'), null)
  assert.match(formatUsageCapturedAt(1_700_000_000_000, 'en-US'), /2023|2024/)
})

test('formatUsageReport separates percent buckets and formats the rest', () => {
  const view = formatUsageReport(validResponse('opencode-go').report, { availableLabel: 'Available' })
  assert.equal(view.capturedAt, 1_700_000_000_000)
  assert.equal(view.percentBuckets.length, 1)
  assert.equal(view.percentBuckets[0].id, 'rolling')
  assert.equal(view.percentBuckets[0].percent, 25)
  assert.equal(view.percentBuckets[0].usedLabel, '25%')
  assert.equal(view.percentBuckets[0].labelKey, 'providerUsage.windowRolling')
  assert.equal(view.otherBuckets.length, 1)
  assert.equal(view.otherBuckets[0].valueText, '$12.50')
  assert.deepEqual(view.metrics.map((metric) => metric.valueText), ['CNY 3.50', '42'])
  assert.deepEqual(formatUsageReport(null), { capturedAt: null, percentBuckets: [], otherBuckets: [], metrics: [] })
})
