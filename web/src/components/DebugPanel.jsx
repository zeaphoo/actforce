import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  Activity,
  AlertTriangle,
  Check,
  Copy,
  Loader2,
  RefreshCw,
  Radio,
  Server,
  Wifi,
  WifiOff,
} from 'lucide-react'
import { Button } from './ui/button'
import { toast } from './Toast'
import { useI18n } from '../lib/i18n'
import { connectionSnapshot } from '../lib/agent/connection.js'
import { getAgentDebug } from '../lib/api'
import { cn } from '../lib/utils'

const POLL_INTERVAL_MS = 2000
const CLIENT_TICK_MS = 1000

function formatClock(value) {
  if (!Number.isFinite(Number(value))) return ''
  try {
    return new Date(Number(value)).toLocaleTimeString(undefined, {
      hour12: false,
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
    })
  } catch {
    return String(value)
  }
}

function statusTone(status) {
  switch (status) {
    case 'open':
      return 'border-success/30 bg-success/10 text-success'
    case 'connecting':
    case 'reconnecting':
      return 'border-warning/30 bg-warning/10 text-warning'
    default:
      return 'border-border bg-surface-1 text-muted-foreground'
  }
}

function Badge({ children, className }) {
  return (
    <span
      className={cn(
        'inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[11px]',
        className || 'border-border bg-surface-1 text-muted-foreground',
      )}
    >
      {children}
    </span>
  )
}

function Section({ title, icon: Icon, hint, children, actions }) {
  return (
    <section className="rounded-xl border border-border bg-card">
      <div className="flex items-center gap-2 border-b border-border px-4 py-3">
        {Icon ? <Icon className="h-4 w-4 shrink-0 text-muted-foreground" /> : null}
        <div className="min-w-0 flex-1">
          <h2 className="text-[13px] font-semibold text-foreground">{title}</h2>
          {hint ? <p className="mt-0.5 truncate text-[11px] text-muted-foreground">{hint}</p> : null}
        </div>
        {actions}
      </div>
      <div className="p-4">{children}</div>
    </section>
  )
}

function EmptyLine({ children }) {
  return <p className="text-[12px] text-muted-foreground">{children}</p>
}

function copyToClipboard(text) {
  if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
    return navigator.clipboard.writeText(text)
  }
  if (typeof document === 'undefined') return Promise.reject(new Error('clipboard unavailable'))
  const textarea = document.createElement('textarea')
  textarea.value = text
  textarea.setAttribute('readonly', '')
  textarea.style.position = 'fixed'
  textarea.style.opacity = '0'
  document.body.appendChild(textarea)
  textarea.select()
  try {
    const ok = document.execCommand('copy')
    document.body.removeChild(textarea)
    return ok ? Promise.resolve() : Promise.reject(new Error('copy failed'))
  } catch (error) {
    document.body.removeChild(textarea)
    return Promise.reject(error)
  }
}

export function DebugPanel() {
  const { t } = useI18n()
  const [snapshot, setSnapshot] = useState(() => connectionSnapshot())
  const [backend, setBackend] = useState(null)
  const [backendError, setBackendError] = useState('')
  const [backendLoading, setBackendLoading] = useState(true)
  const [copied, setCopied] = useState(false)
  const pollAbortRef = useRef(null)
  const copiedTimerRef = useRef(null)
  const requestIdRef = useRef(0)

  const refreshConnection = useCallback(() => {
    setSnapshot(connectionSnapshot())
  }, [])

  const fetchBackend = useCallback(async () => {
    const requestId = ++requestIdRef.current
    pollAbortRef.current?.abort()
    const controller = new AbortController()
    pollAbortRef.current = controller
    if (!backend) setBackendLoading(true)
    try {
      const data = await getAgentDebug({ signal: controller.signal })
      if (controller.signal.aborted || requestId !== requestIdRef.current) return
      setBackend(data)
      setBackendError('')
    } catch (error) {
      if (error?.name === 'AbortError' || controller.signal.aborted) return
      if (requestId !== requestIdRef.current) return
      setBackendError(error?.message || t('debugPanel.loadFailed'))
    } finally {
      if (requestId === requestIdRef.current) setBackendLoading(false)
    }
  }, [backend, t])

  const fetchBackendRef = useRef(fetchBackend)
  fetchBackendRef.current = fetchBackend

  useEffect(() => {
    refreshConnection()
    const timer = setInterval(refreshConnection, CLIENT_TICK_MS)
    return () => clearInterval(timer)
  }, [refreshConnection])

  useEffect(() => {
    let active = true
    const run = () => {
      if (!active) return
      if (typeof document !== 'undefined' && document.visibilityState === 'hidden') return
      void fetchBackendRef.current()
    }
    run()
    const timer = setInterval(run, POLL_INTERVAL_MS)
    return () => {
      active = false
      clearInterval(timer)
      pollAbortRef.current?.abort()
    }
  }, [])

  useEffect(() => () => {
    if (copiedTimerRef.current) clearTimeout(copiedTimerRef.current)
  }, [])

  const channels = useMemo(() => Object.values(snapshot.channels || {}), [snapshot.channels])
  const events = useMemo(() => [...(snapshot.events || [])].reverse(), [snapshot.events])
  const gaps = useMemo(() => [...(snapshot.gaps || [])].reverse(), [snapshot.gaps])

  const handleCopy = async () => {
    const payload = {
      capturedAt: new Date().toISOString(),
      connection: connectionSnapshot(),
      backend,
    }
    try {
      await copyToClipboard(JSON.stringify(payload, null, 2))
      setCopied(true)
      toast.success(t('debugPanel.copied'))
      if (copiedTimerRef.current) clearTimeout(copiedTimerRef.current)
      copiedTimerRef.current = setTimeout(() => setCopied(false), 1500)
    } catch {
      toast.error(t('debugPanel.copyFailed'))
    }
  }

  const refreshAll = () => {
    refreshConnection()
    void fetchBackend()
  }

  const statusLabel = t(`debugPanel.statuses.${snapshot.status}`)
  const modeLabel = t(`debugPanel.modes.${snapshot.sharedMode}`)
  const isOpen = snapshot.status === 'open'

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
          <span
            className={cn(
              'inline-flex items-center gap-1.5 rounded-md border px-2 py-1 text-[12px] font-medium',
              statusTone(snapshot.status),
            )}
          >
            {isOpen ? <Wifi className="h-3.5 w-3.5" /> : <WifiOff className="h-3.5 w-3.5" />}
            {statusLabel}
          </span>
          <Badge>{`${t('debugPanel.sharedMode')}: ${modeLabel}`}</Badge>
          <Badge>{`${t('debugPanel.reconnectCount')}: ${snapshot.reconnectCount}`}</Badge>
          {snapshot.shared?.leaderId ? (
            <Badge>{`leader: ${snapshot.shared.leaderId}`}</Badge>
          ) : null}
          {snapshot.shared?.tabId ? <Badge>{`tab: ${snapshot.shared.tabId}`}</Badge> : null}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Button
            variant="secondary"
            size="sm"
            onClick={refreshAll}
            title={t('debugPanel.refresh')}
          >
            <RefreshCw className="h-3.5 w-3.5" />
            <span className="hidden sm:inline">{t('debugPanel.refresh')}</span>
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => void handleCopy()}
            title={t('debugPanel.copy')}
          >
            {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
            <span>{copied ? t('debugPanel.copied') : t('debugPanel.copy')}</span>
          </Button>
        </div>
      </div>

      <div className="grid gap-4 lg:grid-cols-2">
        <Section title={t('debugPanel.channels')} icon={Radio}>
          {channels.length === 0 ? (
            <EmptyLine>{t('debugPanel.noChannels')}</EmptyLine>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-left text-[12px]">
                <thead>
                  <tr className="text-[11px] uppercase tracking-[0.04em] text-muted-foreground">
                    <th className="pb-2 pr-3 font-medium">{t('debugPanel.channel')}</th>
                    <th className="pb-2 pr-3 font-medium">{t('debugPanel.cursor')}</th>
                    <th className="pb-2 pr-3 font-medium">{t('debugPanel.lastSeq')}</th>
                    <th className="pb-2 font-medium">{t('debugPanel.subscribed')}</th>
                  </tr>
                </thead>
                <tbody>
                  {channels.map((entry) => (
                    <tr key={entry.channel} className="border-t border-border/70">
                      <td className="max-w-[240px] truncate py-2 pr-3 font-mono text-[11px] text-foreground">
                        {entry.channel}
                      </td>
                      <td className="py-2 pr-3 font-mono text-[11px] text-muted-foreground">
                        {entry.cursor ?? '—'}
                      </td>
                      <td className="py-2 pr-3 font-mono text-[11px] text-muted-foreground">
                        {entry.lastSeq}
                      </td>
                      <td className="py-2">
                        <span
                          className={cn(
                            'inline-flex rounded px-1.5 py-0.5 text-[11px]',
                            entry.subscribed
                              ? 'bg-success/10 text-success'
                              : 'bg-surface-1 text-muted-foreground',
                          )}
                        >
                          {entry.subscribed ? t('debugPanel.yes') : t('debugPanel.no')}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </Section>

        <Section title={t('debugPanel.recentGaps')} icon={AlertTriangle}>
          {gaps.length === 0 ? (
            <EmptyLine>{t('debugPanel.noGaps')}</EmptyLine>
          ) : (
            <div className="max-h-[260px] space-y-2 overflow-y-auto pr-1">
              {gaps.map((entry, index) => (
                <div
                  key={`${entry.time}-${entry.kind}-${entry.channel}-${index}`}
                  className="flex flex-wrap items-center gap-2 rounded-lg border border-border/70 bg-surface-1/50 px-2.5 py-2 text-[12px]"
                >
                  <Badge
                    className={
                      entry.kind === 'resync'
                        ? 'border-primary/25 bg-primary/10 text-primary-text'
                        : 'border-warning/30 bg-warning/10 text-warning'
                    }
                  >
                    {entry.kind}
                  </Badge>
                  <span className="min-w-0 flex-1 truncate font-mono text-[11px]">
                    {entry.channel || '—'}
                  </span>
                  {entry.reason ? (
                    <span className="text-[11px] text-muted-foreground">{entry.reason}</span>
                  ) : null}
                  {entry.from !== undefined || entry.to !== undefined ? (
                    <span className="font-mono text-[11px] text-muted-foreground">
                      {`${entry.from ?? '?'} → ${entry.to ?? '?'}`}
                    </span>
                  ) : null}
                  <span className="font-mono text-[11px] text-muted-foreground">
                    {formatClock(entry.time)}
                  </span>
                </div>
              ))}
            </div>
          )}
        </Section>
      </div>

      <Section
        title={t('debugPanel.recentEvents')}
        icon={Activity}
        hint={`${events.length}/50`}
      >
        {events.length === 0 ? (
          <EmptyLine>{t('debugPanel.noEvents')}</EmptyLine>
        ) : (
          <div className="max-h-[320px] space-y-1.5 overflow-y-auto pr-1">
            {events.map((entry, index) => (
              <div
                key={`${entry.time}-${entry.channel}-${entry.seq}-${index}`}
                className="grid grid-cols-[76px_minmax(0,1fr)_auto] items-center gap-2 rounded-lg border border-border/60 bg-surface-1/40 px-2.5 py-1.5 text-[11px] sm:grid-cols-[76px_120px_minmax(0,1fr)_auto]"
              >
                <span className="font-mono text-muted-foreground">{formatClock(entry.time)}</span>
                <span className="hidden truncate font-mono text-muted-foreground sm:block">
                  {entry.channel}
                </span>
                <span className="min-w-0 truncate font-mono text-foreground">
                  {entry.type}
                  {entry.subtype ? <span className="text-muted-foreground">{`:${entry.subtype}`}</span> : null}
                </span>
                <span className="font-mono text-muted-foreground">
                  {`#${entry.seq} · ${entry.bytes}B`}
                </span>
              </div>
            ))}
          </div>
        )}
      </Section>

      <Section
        title={t('debugPanel.backend')}
        icon={Server}
        hint={t('debugPanel.backendHint')}
        actions={
          backendLoading ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin text-muted-foreground" />
          ) : null
        }
      >
        {backendError ? (
          <div className="mb-3 flex items-start gap-2 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-[12px] text-destructive">
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span className="min-w-0 break-words">{backendError}</span>
          </div>
        ) : null}
        {backend ? (
          <div className="mb-3 flex flex-wrap gap-2">
            <Badge>{`${t('debugPanel.running')}: ${backend.runningSessionIds?.length ?? 0}`}</Badge>
            <Badge>{`${t('debugPanel.runtimes')}: ${backend.runtimeCount ?? backend.runtimes?.count ?? 0}`}</Badge>
            <Badge>{`${t('debugPanel.hubChannels')}: ${backend.stream?.channelCount ?? 0}`}</Badge>
            <Badge>{`${t('debugPanel.subagents')}: ${backend.subagentsActiveSessionIds?.length ?? 0}`}</Badge>
          </div>
        ) : null}
        {backend ? (
          <pre className="max-h-[360px] overflow-auto rounded-lg border border-border bg-surface-1/60 p-3 font-mono text-[11px] leading-5 text-foreground">
            {JSON.stringify(backend, null, 2)}
          </pre>
        ) : backendLoading ? (
          <EmptyLine>{t('debugPanel.loading')}</EmptyLine>
        ) : (
          <EmptyLine>{t('debugPanel.loadFailed')}</EmptyLine>
        )}
      </Section>
    </div>
  )
}

export default DebugPanel
