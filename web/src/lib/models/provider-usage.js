/**
 * Pure provider-usage helpers (ActForce §D15/§6.10): supported provider ids
 * matching the backend table, validated localStorage snapshots, status mapping
 * and presentation formatting/percent calculations.
 */

import { isRecord } from './provider-endpoint.js'

export const PROVIDER_USAGE_IDS = Object.freeze([
  'deepseek',
  'openrouter',
  'moonshotai',
  'moonshotai-cn',
  'minimax',
  'minimax-cn',
  'vercel-ai-gateway',
  'opencode-go',
  'kimi-coding',
  'openai-codex',
])

export const SUPPORTED_PROVIDER_USAGE_IDS = PROVIDER_USAGE_IDS
export const PROVIDER_USAGE_STORAGE_PREFIX = 'actforce:provider-usage:v2:'
export const PROVIDER_USAGE_CACHE_PREFIX = PROVIDER_USAGE_STORAGE_PREFIX

export function providerUsageCacheKey(providerId) {
  return `${PROVIDER_USAGE_STORAGE_PREFIX}${providerId}`
}

export function isProviderUsageId(value) {
  return typeof value === 'string' && PROVIDER_USAGE_IDS.includes(value)
}

export function mapProviderUsageStatus(status) {
  const raw = typeof status === 'string' ? status.trim() : ''
  if (raw === 'ready') {
    return { status: 'ready', kind: 'ready', ok: true, requiresAuth: false, canRetry: false }
  }
  if (raw === 'auth-unavailable' || raw === 'auth_unavailable') {
    return {
      status: 'auth-unavailable',
      kind: 'auth-unavailable',
      ok: false,
      requiresAuth: true,
      canRetry: false,
    }
  }
  if (raw === 'query-failed' || raw === 'query_failed') {
    return {
      status: 'query-failed',
      kind: 'query-failed',
      ok: false,
      requiresAuth: false,
      canRetry: true,
    }
  }
  if (raw === 'unsupported_provider' || raw === 'unsupported') {
    return {
      status: 'unsupported',
      kind: 'unsupported',
      ok: false,
      requiresAuth: false,
      canRetry: false,
    }
  }
  return { status: raw || 'error', kind: 'error', ok: false, requiresAuth: false, canRetry: true }
}

export const mapUsageStatus = mapProviderUsageStatus

export function providerUsageStatusLabelKey(status) {
  if (status === 'ready') return 'providerUsage.statusReady'
  if (status === 'auth-unavailable') return 'providerUsage.statusAuthUnavailable'
  if (status === 'query-failed') return 'providerUsage.statusQueryFailed'
  if (status === 'unsupported') return 'providerUsage.statusUnsupported'
  return 'providerUsage.statusError'
}

export function validateUsageReport(report) {
  if (!isRecord(report)) return false
  if (typeof report.capturedAt !== 'number' || !Number.isFinite(report.capturedAt)) return false
  if (!Array.isArray(report.buckets) || !Array.isArray(report.metrics)) return false
  for (const bucket of report.buckets) {
    if (!isRecord(bucket)) return false
    if (typeof bucket.id !== 'string' && typeof bucket.label !== 'string') return false
  }
  for (const metric of report.metrics) {
    if (!isRecord(metric)) return false
    if (typeof metric.id !== 'string') return false
  }
  return true
}

export function isValidUsageResponse(response, expectedProviderId) {
  if (!isRecord(response)) return false
  if (expectedProviderId && response.providerId !== expectedProviderId) return false
  return response.status === 'ready' && validateUsageReport(response.report)
}

export function normalizeUsageResponse(response, options = {}) {
  const mapped = mapProviderUsageStatus(response?.status)
  const report = mapped.status === 'ready' && validateUsageReport(response?.report)
    ? response.report
    : null
  const providerId = typeof response?.providerId === 'string'
    ? response.providerId
    : (options.providerId || null)
  const message = typeof response?.message === 'string' ? response.message : null
  return {
    ...mapped,
    providerId,
    report,
    message,
    cacheable: mapped.status === 'ready' && report !== null,
  }
}

export const summarizeProviderUsageResponse = normalizeUsageResponse

function getDefaultStorage() {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null
  } catch {
    return null
  }
}

/** Read and validate a cached ready snapshot; corrupt entries are discarded. */
export function readProviderUsageCache(providerId, storage) {
  const store = storage === undefined ? getDefaultStorage() : storage
  if (!store || typeof store.getItem !== 'function') return null
  const key = providerUsageCacheKey(providerId)
  try {
    const raw = store.getItem(key)
    if (!raw) return null
    const parsed = JSON.parse(raw)
    if (!isValidUsageResponse(parsed, providerId)) {
      if (typeof store.removeItem === 'function') {
        try { store.removeItem(key) } catch {}
      }
      return null
    }
    return parsed
  } catch {
    if (typeof store.removeItem === 'function') {
      try { store.removeItem(key) } catch {}
    }
    return null
  }
}

/** Persist only a valid ready snapshot. Returns whether writing succeeded. */
export function writeProviderUsageCache(providerId, response, storage) {
  if (!isValidUsageResponse(response, providerId)) return false
  const store = storage === undefined ? getDefaultStorage() : storage
  if (!store || typeof store.setItem !== 'function') return false
  try {
    store.setItem(providerUsageCacheKey(providerId), JSON.stringify(response))
    return true
  } catch {
    return false
  }
}

export function clearProviderUsageCache(providerId, storage) {
  const store = storage === undefined ? getDefaultStorage() : storage
  if (!store || typeof store.removeItem !== 'function') return false
  try {
    store.removeItem(providerUsageCacheKey(providerId))
    return true
  } catch {
    return false
  }
}

function finiteNumber(value) {
  if (typeof value === 'number' && Number.isFinite(value)) return value
  if (typeof value === 'string' && value.trim() && Number.isFinite(Number(value))) return Number(value)
  return undefined
}

export function bucketUsedPercent(bucket) {
  if (!isRecord(bucket) || bucket.unit !== 'percent') return undefined
  let used = finiteNumber(bucket.used)
  if (used === undefined) {
    const remaining = finiteNumber(bucket.remaining)
    if (remaining !== undefined) used = 100 - remaining
  }
  if (used === undefined) return undefined
  return Math.min(100, Math.max(0, used))
}

export const usedPercent = bucketUsedPercent

export function formatUsageAmount(value) {
  const numeric = finiteNumber(value)
  if (numeric === undefined) return '-'
  return Number.isInteger(numeric) ? String(numeric) : numeric.toFixed(2)
}

export function formatCurrencyValue(value, currency) {
  const amount = formatUsageAmount(value)
  return currency === 'CNY' ? `CNY ${amount}` : `$${amount}`
}

export function formatUsageBucketValue(bucket, availableLabel = 'Available') {
  if (!isRecord(bucket)) return ''
  if (bucket.unit === 'percent') {
    const percent = bucketUsedPercent(bucket)
    if (percent !== undefined) return `${Math.round(percent)}%`
  }
  if (bucket.unit === 'currency') {
    const value = finiteNumber(bucket.remaining) ?? finiteNumber(bucket.limit) ?? finiteNumber(bucket.used)
    return formatCurrencyValue(value, bucket.currency)
  }
  const remaining = finiteNumber(bucket.remaining)
  const limit = finiteNumber(bucket.limit)
  if (remaining !== undefined && limit !== undefined) {
    return `${formatUsageAmount(remaining)} / ${formatUsageAmount(limit)}`
  }
  if (bucket.period) return String(bucket.period)
  if (remaining !== undefined) return formatUsageAmount(remaining)
  return availableLabel
}

export function formatUsageMetricValue(metric) {
  if (!isRecord(metric)) return ''
  if (metric.unit === 'currency') {
    return formatCurrencyValue(metric.value, metric.currency)
  }
  if (metric.unit === 'percent') {
    const numeric = finiteNumber(metric.value)
    return numeric === undefined ? String(metric.value ?? '') : `${Math.round(numeric)}%`
  }
  if (typeof metric.value === 'number' && Number.isFinite(metric.value)) {
    return formatUsageAmount(metric.value)
  }
  return metric.value == null ? '' : String(metric.value)
}

export function formatUsageResetRelative(resetsAt, now = Date.now()) {
  const target = finiteNumber(resetsAt)
  if (target === undefined) return ''
  const remainingMs = target * 1000 - now
  if (remainingMs <= 0) return '0m'
  const totalMinutes = Math.max(1, Math.ceil(remainingMs / 60_000))
  const days = Math.floor(totalMinutes / 1440)
  const hours = Math.floor((totalMinutes % 1440) / 60)
  const minutes = totalMinutes % 60
  const parts = []
  if (days > 0) {
    parts.push(`${days}d`)
    if (hours > 0) parts.push(`${hours}h`)
  } else if (hours > 0) {
    parts.push(`${hours}h`)
    if (minutes > 0) parts.push(`${minutes}m`)
  } else {
    parts.push(`${minutes}m`)
  }
  return parts.join(' ')
}

export function providerUsageWindowLabelKey(bucketId) {
  const id = String(bucketId || '').toLowerCase()
  if (id === 'rolling') return 'providerUsage.windowRolling'
  if (id === 'weekly') return 'providerUsage.windowWeekly'
  if (id === 'monthly') return 'providerUsage.windowMonthly'
  return null
}

/** Structured report view for rendering: percent buckets, value buckets and metrics. */
export function formatUsageReport(report, options = {}) {
  if (!validateUsageReport(report)) {
    return { capturedAt: null, percentBuckets: [], otherBuckets: [], metrics: [] }
  }
  const availableLabel = options.availableLabel || 'Available'
  const percentBuckets = []
  const otherBuckets = []
  for (const bucket of report.buckets) {
    const percent = bucketUsedPercent(bucket)
    if (percent !== undefined) {
      percentBuckets.push({
        ...bucket,
        percent,
        usedLabel: `${Math.round(percent)}%`,
        labelKey: providerUsageWindowLabelKey(bucket.id),
      })
    } else {
      otherBuckets.push({
        ...bucket,
        valueText: formatUsageBucketValue(bucket, availableLabel),
      })
    }
  }
  return {
    capturedAt: report.capturedAt,
    percentBuckets,
    otherBuckets,
    metrics: report.metrics.map((metric) => ({
      ...metric,
      valueText: formatUsageMetricValue(metric),
    })),
  }
}

export function formatUsageCapturedAt(capturedAt, locale = 'en') {
  const timestamp = finiteNumber(capturedAt)
  if (timestamp === undefined) return ''
  const date = new Date(timestamp)
  if (Number.isNaN(date.getTime())) return ''
  try {
    return date.toLocaleString(locale || 'en')
  } catch {
    return date.toISOString()
  }
}
