import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  ChevronLeft,
  Clock,
  CornerDownRight,
  Lightbulb,
  Loader2,
  RefreshCw,
  Wrench,
} from 'lucide-react'
import { Button } from '../ui/button'
import { useI18n } from '../../lib/i18n'
import * as channelsApi from '../../lib/channels/api'
import { getAgentState } from '../../lib/api'
import { subscribeAgentChannel } from '../../lib/agent/connection'
import {
  executionSessionMeta,
  sessionEntriesForRun,
  sessionEntryItems,
} from '../../lib/channels/workbench'
import { MarkdownBody } from '../chat/MarkdownBody'
import { cn } from '../../lib/utils'

function formatTime(value) {
  if (!value) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return String(value)
  return date.toLocaleString()
}

function executionStatusKey(status) {
  switch (status) {
    case 'running':
      return 'channels.work.statusRunning'
    case 'succeeded':
      return 'channels.work.statusSucceeded'
    case 'failed':
      return 'channels.work.statusFailed'
    case 'aborted':
      return 'channels.work.statusAborted'
    case 'interrupted':
      return 'channels.work.statusInterrupted'
    default:
      return 'channels.work.statusFailed'
  }
}

function statusClass(status) {
  if (status === 'running') return 'bg-primary/10 text-primary-text'
  if (status === 'succeeded') return 'bg-success/15 text-success'
  if (status === 'failed') return 'bg-danger/15 text-danger'
  if (status === 'aborted' || status === 'interrupted') return 'bg-warning/15 text-warning'
  return 'bg-surface-2 text-muted-foreground'
}

function MetaRow({ label, children }) {
  if (children === null || children === undefined || children === '') return null
  return (
    <div className="grid grid-cols-[88px_minmax(0,1fr)] gap-2 text-[12px]">
      <span className="text-muted-foreground">{label}</span>
      <div className="min-w-0 break-words text-foreground">{children}</div>
    </div>
  )
}

function SessionItem({ item, t }) {
  if (item.kind === 'user') {
    return (
      <div className="flex justify-end">
        <div className="max-w-[85%] rounded-xl bg-surface-2 px-3 py-2 text-[13px] leading-6 text-foreground">
          <div className="whitespace-pre-wrap break-words">{item.text}</div>
        </div>
      </div>
    )
  }
  if (item.kind === 'assistant') {
    return (
      <div className="prose prose-sm max-w-none text-[13px] leading-6">
        <MarkdownBody text={item.text} />
      </div>
    )
  }
  if (item.kind === 'thinking') {
    return (
      <details className="rounded-md border border-border/60 bg-surface-1/60 px-2.5 py-2 text-[12px] text-muted-foreground">
        <summary className="flex cursor-pointer items-center gap-1.5 text-[11px]">
          <Lightbulb className="h-3 w-3" />
          {t('chat.processing.thinking')}
        </summary>
        <div className="mt-1 whitespace-pre-wrap break-words">{item.text}</div>
      </details>
    )
  }
  if (item.kind === 'tool') {
    return (
      <div className="rounded-lg border border-border bg-card px-2.5 py-2 text-[12px]">
        <div className="flex items-center gap-1.5">
          <Wrench className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          <span className="font-mono text-[11px] font-medium text-foreground">
            {item.tool_name}
          </span>
        </div>
        {item.text ? (
          <pre className="mt-1 max-h-40 overflow-auto whitespace-pre-wrap break-words rounded bg-surface-1 px-2 py-1 font-mono text-[10px] text-muted-foreground">
            {item.text}
          </pre>
        ) : null}
      </div>
    )
  }
  if (item.kind === 'tool_result') {
    return (
      <div
        className={cn(
          'rounded-lg border px-2.5 py-2 text-[12px]',
          item.is_error
            ? 'border-destructive/20 bg-destructive/5 text-destructive'
            : 'border-border bg-surface-1 text-muted-foreground',
        )}
      >
        <div className="mb-1 flex items-center gap-1.5 font-mono text-[10px]">
          <CornerDownRight className="h-3 w-3" />
          {item.tool_name}
        </div>
        {item.text ? (
          <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words">
            {item.text}
          </pre>
        ) : null}
      </div>
    )
  }
  if (item.kind === 'error') {
    return (
      <div className="rounded-md border border-destructive/20 bg-destructive/5 px-2.5 py-2 text-[12px] text-destructive">
        {item.text}
      </div>
    )
  }
  return null
}

export function WorkExecutionPanel({
  channel,
  channelId,
  thread,
  threadId,
  onClose,
  store,
}) {
  const { t } = useI18n()
  const meta = useMemo(() => executionSessionMeta(thread), [thread])
  const [session, setSession] = useState(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [streamState, setStreamState] = useState('idle')
  const [agentRunning, setAgentRunning] = useState(false)
  const refreshTimer = useRef(null)

  const loadEntries = useCallback(
    async ({ silent = false } = {}) => {
      if (!channelId || !threadId) return
      if (!silent) setLoading(true)
      try {
        const raw = await channelsApi.getWorkThreadSession(channelId, threadId)
        setSession(sessionEntriesForRun(raw))
        setError('')
      } catch (next) {
        if (!silent) setError(next?.message || t('channels.work.entriesLoadFailed'))
      } finally {
        if (!silent) setLoading(false)
      }
    },
    [channelId, threadId, t],
  )

  const scheduleRefresh = useCallback(() => {
    if (refreshTimer.current) return
    refreshTimer.current = setTimeout(() => {
      refreshTimer.current = null
      void loadEntries({ silent: true })
    }, 350)
  }, [loadEntries])

  useEffect(() => {
    void loadEntries()
  }, [loadEntries, meta.status, meta.entry_end, thread?.updated_at])

  useEffect(
    () => () => {
      if (refreshTimer.current) {
        clearTimeout(refreshTimer.current)
        refreshTimer.current = null
      }
    },
    [],
  )

  useEffect(() => {
    if (!meta.running) return undefined
    const timer = setInterval(() => {
      void loadEntries({ silent: true })
    }, 2500)
    return () => clearInterval(timer)
  }, [meta.running, loadEntries])

  useEffect(() => {
    const sessionId = meta.session_id
    if (!sessionId) return undefined
    let cancelled = false
    if (meta.running) {
      getAgentState(sessionId)
        .then((state) => {
          if (!cancelled) {
            setAgentRunning(Boolean(state?.running ?? state?.isStreaming))
          }
        })
        .catch(() => {})
    }
    return () => {
      cancelled = true
    }
  }, [meta.session_id, meta.running])

  useEffect(() => {
    const sessionId = meta.session_id
    if (!sessionId || !meta.running) {
      setStreamState('idle')
      return undefined
    }
    const unsubscribe = subscribeAgentChannel(sessionId, {
      onEvent: () => {
        setStreamState('open')
        scheduleRefresh()
      },
      onStatus: (status) => setStreamState(status || 'idle'),
      onSubOk: () => {
        setStreamState('open')
        scheduleRefresh()
      },
      onSubError: () => setStreamState('error'),
      onResync: () => scheduleRefresh(),
      onGap: () => scheduleRefresh(),
      onDisconnected: () => setStreamState('closed'),
    })
    return () => unsubscribe()
  }, [meta.session_id, meta.running, scheduleRefresh])

  const entries = session?.entries || []
  const items = useMemo(() => sessionEntryItems(entries), [entries])
  const running = meta.running && (session ? session.running !== false : true)
  const entryStart = session?.entry_start ?? meta.entry_start
  const entryEnd =
    session?.entry_end !== undefined && session?.entry_end !== null
      ? session.entry_end
      : meta.entry_end

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-background">
      <header className="flex h-pageheader shrink-0 items-center gap-2 border-b border-border px-3">
        <Button
          variant="ghost"
          size="icon-sm"
          title={t('channels.work.backToChannel')}
          onClick={onClose}
        >
          <ChevronLeft />
        </Button>
        <div className="min-w-0 flex-1">
          <div className="truncate text-[13px] font-medium text-foreground">
            {thread?.name || meta.run_id || t('channels.work.executionDetails')}
          </div>
          <div className="truncate text-[10px] text-muted-foreground">
            {t('channels.work.readOnly')}
          </div>
        </div>
        <span
          className={cn(
            'shrink-0 rounded-sm px-1.5 py-0.5 text-[10px]',
            statusClass(meta.status),
          )}
        >
          {t(executionStatusKey(meta.status))}
        </span>
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="space-y-2 border-b border-border px-4 py-3">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[12px] font-semibold text-foreground">
              {t('channels.work.executionDetails')}
            </span>
            {running ? (
              <span className="inline-flex items-center gap-1 rounded-sm bg-primary/10 px-1.5 py-0.5 text-[10px] text-primary-text">
                <Loader2 className="h-3 w-3 animate-spin" />
                {t('channels.work.liveRunning')}
              </span>
            ) : null}
            {meta.running ? (
              <span className="text-[10px] text-muted-foreground">
                {streamState === 'open'
                  ? t('channels.work.liveConnected')
                  : streamState === 'closed' || streamState === 'error'
                    ? t('channels.work.liveDisconnected')
                    : agentRunning
                      ? t('channels.work.liveRunning')
                      : ''}
              </span>
            ) : null}
            <Button
              variant="ghost"
              size="icon-sm"
              className="ml-auto"
              title={t('channels.work.reload')}
              onClick={() => void loadEntries()}
            >
              <RefreshCw className={cn('h-3.5 w-3.5', loading ? 'animate-spin' : '')} />
            </Button>
          </div>
          <MetaRow label={t('channels.work.runId')}>{meta.run_id}</MetaRow>
          <MetaRow label={t('channels.work.directive')}>{meta.directive}</MetaRow>
          <MetaRow label={t('channels.work.summary')}>{meta.summary}</MetaRow>
          {meta.error ? (
            <MetaRow label={t('channels.work.error')}>
              <span className="text-destructive">{meta.error}</span>
            </MetaRow>
          ) : null}
          <MetaRow label={t('channels.work.startedAt')}>
            {meta.started_at ? formatTime(meta.started_at) : ''}
          </MetaRow>
          <MetaRow label={t('channels.work.finishedAt')}>
            {meta.finished_at ? formatTime(meta.finished_at) : ''}
          </MetaRow>
          <MetaRow label={t('channels.work.entryRange')}>
            {`${entryStart} – ${entryEnd ?? '…'}`}
          </MetaRow>
        </div>

        <div className="space-y-3 px-4 py-3">
          {loading && !session ? (
            <div className="flex items-center justify-center gap-2 py-8 text-[12px] text-muted-foreground">
              <Loader2 className="h-4 w-4 animate-spin" />
              {t('channels.work.entriesLoading')}
            </div>
          ) : error && !session ? (
            <div className="flex flex-col items-center gap-2 rounded-md border border-destructive/20 bg-destructive/5 px-3 py-4 text-center text-[12px] text-destructive">
              <AlertTriangle className="h-4 w-4" />
              <span>{error}</span>
              <Button size="sm" variant="secondary" onClick={() => void loadEntries()}>
                {t('channels.work.retry')}
              </Button>
            </div>
          ) : items.length ? (
            items.map((item) => <SessionItem key={item.key} item={item} t={t} />)
          ) : (
            <div className="flex flex-col items-center gap-2 py-8 text-center text-[12px] text-muted-foreground">
              <Clock className="h-5 w-5 text-muted-foreground/60" />
              {t('channels.work.entriesEmpty')}
            </div>
          )}
          {error && session ? (
            <div className="rounded-md border border-warning/20 bg-warning/10 px-2.5 py-1.5 text-[11px] text-warning">
              {error}
            </div>
          ) : null}
        </div>
      </div>
    </div>
  )
}

export default WorkExecutionPanel
