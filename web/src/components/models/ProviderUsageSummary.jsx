import { useCallback, useEffect, useRef, useState } from 'react'
import { AlertCircle, Check, Loader2, RefreshCw } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { queryProviderUsage } from '../../lib/llm'
import {
  formatUsageCapturedAt,
  formatUsageReport,
  formatUsageResetRelative,
  isProviderUsageId,
  normalizeUsageResponse,
  providerUsageStatusLabelKey,
  readProviderUsageCache,
  writeProviderUsageCache,
} from '../../lib/models/provider-usage'
import { focusRingCls, softBtnCls, subtleBtnCls } from './ui'

function isAbortError(error) {
  return Boolean(error && (error.name === 'AbortError' || error.aborted || error.code === 'aborted'))
}

/**
 * Provider usage summary. Only rendered for supported providers that are
 * connected/configured; reads the previous local snapshot synchronously, auto
 * queries once per opening, and never polls.
 */
export function ProviderUsageSummary({ providerId, enabled = true, className = '' }) {
  if (!isProviderUsageId(providerId) || !enabled) return null
  return <ProviderUsageContent providerId={providerId} className={className} />
}

function ProviderUsageContent({ providerId, className = '' }) {
  const { t, locale } = useI18n()
  const [snapshot, setSnapshot] = useState(() => readProviderUsageCache(providerId))
  const [querying, setQuerying] = useState(false)
  const [error, setError] = useState(null)
  const [statusMessage, setStatusMessage] = useState(null)
  const [refreshDone, setRefreshDone] = useState(false)
  const autoQueriedRef = useRef(null)
  const requestIdRef = useRef(0)
  const aliveRef = useRef(true)
  const inFlightRef = useRef(false)
  const abortRef = useRef(null)
  const timerRef = useRef(null)

  useEffect(() => {
    aliveRef.current = true
    inFlightRef.current = false
    abortRef.current?.abort()
    abortRef.current = null
    setSnapshot(readProviderUsageCache(providerId))
    setError(null)
    setStatusMessage(null)
    setRefreshDone(false)
    autoQueriedRef.current = null
    return () => {
      aliveRef.current = false
      requestIdRef.current += 1
      abortRef.current?.abort()
      abortRef.current = null
      if (timerRef.current) clearTimeout(timerRef.current)
    }
  }, [providerId])

  const query = useCallback(async () => {
    if (inFlightRef.current) return
    inFlightRef.current = true
    const requestId = ++requestIdRef.current
    abortRef.current?.abort()
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null
    abortRef.current = controller
    setQuerying(true)
    setError(null)
    setStatusMessage(null)
    try {
      const response = await queryProviderUsage(providerId, {
        timeoutMs: 17_000,
        ...(controller ? { signal: controller.signal } : {}),
      })
      if (!aliveRef.current || requestId !== requestIdRef.current) return
      const normalized = normalizeUsageResponse(response, { providerId })
      if (normalized.status === 'ready' && normalized.report) {
        const nextSnapshot = {
          providerId,
          status: 'ready',
          report: normalized.report,
        }
        setSnapshot(nextSnapshot)
        writeProviderUsageCache(providerId, nextSnapshot)
        setRefreshDone(true)
        if (timerRef.current) clearTimeout(timerRef.current)
        timerRef.current = setTimeout(() => {
          if (aliveRef.current) setRefreshDone(false)
        }, 1800)
      } else {
        const message = normalized.message || t(providerUsageStatusLabelKey(normalized.status))
        setStatusMessage({
          status: normalized.status,
          message,
        })
        setError(message)
      }
    } catch (caught) {
      if (!aliveRef.current || requestId !== requestIdRef.current || isAbortError(caught)) return
      setError(caught?.message || t('providerUsage.queryFailed'))
    } finally {
      if (requestId === requestIdRef.current) {
        inFlightRef.current = false
        if (abortRef.current === controller) abortRef.current = null
        if (aliveRef.current) setQuerying(false)
      }
    }
  }, [providerId, t])

  useEffect(() => {
    if (autoQueriedRef.current === providerId) return
    autoQueriedRef.current = providerId
    void query()
  }, [providerId, query])

  const report = snapshot?.status === 'ready' && snapshot.report ? snapshot.report : null
  const formatted = report
    ? formatUsageReport(report, { availableLabel: t('providerUsage.available') })
    : { capturedAt: null, percentBuckets: [], otherBuckets: [], metrics: [] }
  const capturedText = report ? formatUsageCapturedAt(report.capturedAt, locale) : ''

  return (
    <section
      className={`space-y-3 ${className}`}
      data-provider-usage={providerId}
      aria-busy={querying || undefined}
    >
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="text-[12px] font-semibold text-foreground">{t('providerUsage.usage')}</h3>
        <button
          type="button"
          onClick={() => void query()}
          disabled={querying}
          title={querying ? t('providerUsage.refreshing') : t('providerUsage.refresh')}
          aria-label={querying ? t('providerUsage.refreshing') : t('providerUsage.refresh')}
          className={`grid h-9 w-9 max-sm:h-11 max-sm:w-11 place-items-center rounded-lg border border-border bg-background text-muted-foreground hover:bg-surface-2 hover:text-foreground disabled:opacity-50 ${focusRingCls}`}
        >
          {refreshDone
            ? <Check className="h-3.5 w-3.5 text-success" />
            : querying
              ? <Loader2 className="h-3.5 w-3.5 animate-spin" />
              : <RefreshCw className="h-3.5 w-3.5" />}
        </button>
        {capturedText ? (
          <span className="text-[11px] text-muted-foreground" title={new Date(report.capturedAt).toLocaleString(locale)}>
            {t('providerUsage.updated', { time: capturedText })}
          </span>
        ) : null}
        {statusMessage ? (
          <span className="rounded-md border border-border bg-surface-2 px-1.5 py-0.5 text-[10px] text-muted-foreground">
            {t(providerUsageStatusLabelKey(statusMessage.status))}
          </span>
        ) : null}
      </div>

      {error ? (
        <div role="alert" aria-live="assertive" className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-destructive/35 bg-destructive/5 px-3 py-2 text-[12px] text-destructive">
          <span className="flex min-w-0 items-start gap-1.5">
            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span className="min-w-0 break-words">{error}</span>
          </span>
          <button type="button" onClick={() => void query()} disabled={querying} className={softBtnCls}>
            {t('common.retry')}
          </button>
        </div>
      ) : null}

      {!report && !error && !statusMessage ? (
        <p className="text-[12px] text-muted-foreground" role="status" aria-live="polite">
          {querying ? t('providerUsage.refreshing') : t('providerUsage.notQueried')}
        </p>
      ) : null}

      {!report && statusMessage && !error ? (
        <p className="text-[12px] text-muted-foreground" role="status" aria-live="polite">
          {statusMessage.message}
        </p>
      ) : null}

      {report ? (
        <div className="space-y-3">
          {formatted.percentBuckets.length > 0 ? (
            <div className="space-y-2.5">
              {formatted.percentBuckets.map((bucket) => {
                const percent = Math.round(bucket.percent)
                const label = bucket.labelKey ? t(bucket.labelKey) : bucket.label
                const reset = bucket.resetsAt ? formatUsageResetRelative(bucket.resetsAt) : null
                return (
                  <div key={bucket.id || bucket.label} className="space-y-1">
                    <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px]">
                      <span className="min-w-0 flex-1 truncate font-medium text-foreground">{label}</span>
                      {reset ? (
                        <span className="shrink-0 text-muted-foreground">
                          {t('providerUsage.resetsIn', { time: reset })}
                        </span>
                      ) : null}
                      <span className="shrink-0 font-mono text-muted-foreground">
                        {t('providerUsage.used', { percent })}
                      </span>
                    </div>
                    <div
                      className="h-2 w-full overflow-hidden rounded-full bg-surface-2"
                      role="progressbar"
                      aria-label={label}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={percent}
                    >
                      <div
                        className="h-full rounded-full bg-action transition-[width] duration-300 motion-reduce:transition-none"
                        style={{ width: `${Math.min(100, Math.max(0, bucket.percent))}%` }}
                      />
                    </div>
                  </div>
                )
              })}
            </div>
          ) : null}

          {formatted.otherBuckets.length > 0 || formatted.metrics.length > 0 ? (
            <div className="grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-1.5 rounded-lg border border-border bg-surface-2/60 p-2.5 text-[11px]">
              {formatted.otherBuckets.map((bucket) => (
                <div key={bucket.id || bucket.label} className="contents">
                  <span className="min-w-0 truncate text-muted-foreground">
                    {bucket.groupLabel ? `${bucket.groupLabel} / ${bucket.label}` : bucket.label}
                  </span>
                  <span className="whitespace-nowrap font-mono text-foreground">{bucket.valueText}</span>
                </div>
              ))}
              {formatted.metrics.map((metric) => (
                <div key={metric.id} className="contents">
                  <span className="min-w-0 truncate text-muted-foreground">{metric.label}</span>
                  <span className="whitespace-nowrap font-mono text-foreground">{metric.valueText}</span>
                </div>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  )
}
