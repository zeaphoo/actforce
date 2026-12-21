import { useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  FileText,
  Lightbulb,
  Loader2,
  Wrench,
} from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import {
  defaultThinkingLoader,
  getThinkingPreview,
  resolveThinkingUrl,
  summarizeToolSteps,
} from '../../lib/agent/message-display.js'
import { normalizeBashExecution } from '../../lib/agent/tool-display.js'
import { ToolCallCard } from './ToolCallCard'
import { cn } from '../../lib/utils'

function truncate(text, max = 180) {
  const value = String(text ?? '').replace(/\s+/g, ' ').trim()
  if (value.length <= max) return value
  return `${value.slice(0, max - 1)}…`
}

function statusIcon(status, type) {
  if (status === 'running' || type === 'progress') {
    return <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
  }
  if (status === 'error' || status === 'failed' || type === 'error' || type === 'warning') {
    return <AlertTriangle className="h-3.5 w-3.5 text-destructive" />
  }
  if (status === 'interrupted' || status === 'aborted') {
    return <AlertTriangle className="h-3.5 w-3.5 text-warning" />
  }
  if (status === 'success' || status === 'completed' || type === 'success') {
    return <Check className="h-3.5 w-3.5 text-success" />
  }
  return <Wrench className="h-3.5 w-3.5 text-muted-foreground" />
}

function statusLabel(status, t) {
  if (status === 'running') return t('chat.processing.statusRunning')
  if (status === 'error' || status === 'failed') return t('chat.processing.statusError')
  if (status === 'interrupted') return t('chat.processing.statusInterrupted')
  if (status === 'aborted') return t('chat.processing.statusAborted')
  if (status === 'success' || status === 'completed') return t('chat.processing.statusSuccess')
  return ''
}

function ThinkingRow({ item, t, sessionId }) {
  const [expanded, setExpanded] = useState(false)
  const [fullText, setFullText] = useState(null)
  const [loading, setLoading] = useState(false)
  const [loadError, setLoadError] = useState(false)
  const target = useMemo(() => ({
    sessionId,
    entryId: item.entryId || null,
    blockIndex: Number.isInteger(item.blockIndex) ? item.blockIndex : -1,
    url: item.url || null,
  }), [sessionId, item.entryId, item.blockIndex, item.url])
  const deferred = item.deferred === true
  const canResolve = deferred ? Boolean(resolveThinkingUrl(target)) : true
  const sourceText = deferred ? (fullText ?? item.text ?? '') : (item.text ?? '')
  const preview = item.preview || getThinkingPreview(sourceText) || sourceText

  const loadFullText = () => {
    if (!deferred) return
    if (fullText !== null) return
    if (!resolveThinkingUrl(target)) {
      setLoadError(true)
      return
    }
    setLoading(true)
    setLoadError(false)
    defaultThinkingLoader
      .load(target)
      .then((text) => {
        setFullText(typeof text === 'string' ? text : '')
        setLoading(false)
      })
      .catch(() => {
        setLoadError(true)
        setLoading(false)
      })
  }

  const toggle = () => {
    const next = !expanded
    setExpanded(next)
    if (next && deferred && fullText === null && !loading) loadFullText()
  }

  const canExpand = deferred || Boolean(String(item.text ?? '').trim())
  return (
    <div
      className="flex items-start gap-2.5 py-1 text-[12px]"
      data-entry-id={item.entryId || undefined}
      data-block-index={Number.isInteger(item.blockIndex) ? item.blockIndex : undefined}
    >
      <Lightbulb className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <div className="text-[11px] font-medium text-muted-foreground">
            {t('chat.processing.thinking')}
          </div>
          {canExpand ? (
            <button
              type="button"
              onClick={toggle}
              aria-expanded={expanded}
              className="inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-[10px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
            >
              {expanded ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
              <span>
                {expanded ? t('chat.processing.hideThinking') : t('chat.processing.showThinking')}
              </span>
            </button>
          ) : null}
        </div>
        <div
          className={cn(
            'mt-0.5 break-words whitespace-pre-wrap text-muted-foreground',
            expanded ? 'max-h-80 overflow-y-auto pr-1' : '',
          )}
        >
          {expanded
            ? (sourceText || preview)
            : truncate(preview, 260)}
        </div>
        {expanded && deferred && loading ? (
          <div className="mt-1 flex items-center gap-1.5 text-[11px] text-muted-foreground">
            <Loader2 className="h-3 w-3 animate-spin" />
            <span>{t('chat.processing.thinkingLoading')}</span>
          </div>
        ) : null}
        {expanded && deferred && loadError ? (
          <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px] text-destructive">
            <span>
              {canResolve
                ? t('chat.processing.thinkingLoadFailed')
                : t('chat.processing.thinkingUnavailable')}
            </span>
            {canResolve ? (
              <button
                type="button"
                onClick={loadFullText}
                disabled={loading}
                className="rounded px-1.5 py-0.5 text-[11px] text-primary transition-colors hover:bg-primary/10 disabled:opacity-60"
              >
                {t('chat.processing.retry')}
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  )
}

function bashExecutionStep(item, t) {
  const bash = normalizeBashExecution(item.bash)
  if (!bash) return null
  const id = `bash-${item.bash?.timestamp ?? item.id ?? 'local'}`
  const toolName = bash.excludeFromContext ? 'bash (local)' : 'bash'
  const status = bash.pending
    ? 'running'
    : (bash.cancelled ? 'interrupted' : (bash.error ? 'error' : 'success'))
  const result = bash.pending
    ? undefined
    : {
      role: 'toolResult',
      toolCallId: id,
      toolName,
      content: bash.output ? [{ type: 'text', text: bash.output }] : [],
      isError: Boolean(bash.error),
      ...(bash.timestamp !== undefined ? { timestamp: bash.timestamp } : {}),
      ...(bash.fullOutputPath
        ? { details: { full_output_path: bash.fullOutputPath, truncated: bash.truncated } }
        : {}),
    }
  return {
    toolCallId: id,
    toolName,
    input: { command: bash.command },
    status,
    result,
    resultText: bash.output,
    isError: Boolean(bash.error),
    interrupted: bash.cancelled,
    timestamp: bash.timestamp,
    bashExecution: item.bash,
  }
}

function StepRow({ item, t, sessionId, onOpenSubagent, active, entryId }) {
  if (item.kind === 'thinking') {
    return <ThinkingRow item={item} t={t} sessionId={sessionId} />
  }

  if (item.kind === 'text') {
    return (
      <div
        className="flex items-start gap-2.5 py-1 text-[12px]"
        data-entry-id={item.entryId || undefined}
        data-block-index={Number.isInteger(item.blockIndex) ? item.blockIndex : undefined}
      >
        <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-muted-foreground/50" />
        <div className="min-w-0 flex-1 break-words text-muted-foreground">
          {truncate(item.text, 240)}
        </div>
      </div>
    )
  }

  if (item.kind === 'compaction') {
    return (
      <div
        className="flex items-start gap-2.5 py-1 text-[12px]"
        data-entry-id={item.entryId || undefined}
      >
        <FileText className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1">
          <div className="text-[11px] font-medium text-muted-foreground">
            {t('chat.hints.compacted')}
          </div>
          {item.text ? (
            <div className="mt-0.5 break-words whitespace-pre-wrap text-muted-foreground">
              {truncate(item.text, 240)}
            </div>
          ) : null}
        </div>
      </div>
    )
  }

  if (item.kind === 'process') {
    const process = item.process || {}
    const status = process.status || 'completed'
    const type = process.type
    return (
      <div className="flex items-start gap-2.5 py-1 text-[12px]">
        <span className="mt-0.5 grid h-3.5 w-3.5 shrink-0 place-items-center">
          {statusIcon(status, type)}
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span className="min-w-0 flex-1 break-words text-muted-foreground">
              {process.content || process.message || ''}
            </span>
            {process.progress !== undefined && process.progress !== null ? (
              <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground/80">
                {process.progress}%
              </span>
            ) : null}
          </div>
          {status === 'failed' || status === 'interrupted' || status === 'aborted' ? (
            <div className="mt-0.5 text-[11px] text-muted-foreground/80">
              {statusLabel(status, t)}
            </div>
          ) : null}
        </div>
      </div>
    )
  }

  if (item.kind === 'bash') {
    const step = bashExecutionStep(item, t)
    if (!step) return null
    return (
      <div className="py-0.5" data-entry-id={item.entryId || undefined}>
        <ToolCallCard
          step={step}
          sessionId={sessionId}
          onOpenSubagent={onOpenSubagent}
          active={active}
        />
      </div>
    )
  }

  if (item.kind === 'tool') {
    return (
      <div className="py-0.5">
        <ToolCallCard
          step={item.step || {}}
          sessionId={sessionId}
          onOpenSubagent={onOpenSubagent}
          active={active}
        />
      </div>
    )
  }

  return null
}

export function ProcessFold({
  items = [],
  active = false,
  startedAt = null,
  phase = null,
  sessionId = null,
  locateEntryId = null,
  onOpenSubagent = null,
}) {
  const { t } = useI18n()
  const [expanded, setExpanded] = useState(false)
  const [now, setNow] = useState(() => Date.now())
  const locateExpandedRef = useRef(null)

  useEffect(() => {
    if (!locateEntryId) {
      locateExpandedRef.current = null
      return
    }
    if (locateExpandedRef.current === locateEntryId) return
    const matched = items.some(
      (item) => item?.entryId != null && String(item.entryId) === String(locateEntryId),
    )
    if (matched) {
      locateExpandedRef.current = locateEntryId
      setExpanded(true)
    }
  }, [items, locateEntryId])

  const tools = useMemo(
    () => items.filter((item) => item.kind === 'tool').map((item) => item.step).filter(Boolean),
    [items],
  )
  const summary = useMemo(() => summarizeToolSteps(tools), [tools])
  const processCount = items.filter((item) => item.kind === 'process').length
  const totalSteps = items.length

  useEffect(() => {
    if (!active) return undefined
    setNow(Date.now())
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [active])

  if (!active && totalSteps === 0) return null

  const elapsedSeconds = active && startedAt
    ? Math.max(0, Math.floor((now - startedAt) / 1000))
    : null
  const runningPhaseTool = phase?.kind === 'running_tools'
    ? phase.tools?.[phase.tools.length - 1]?.name
    : null
  const currentTool = runningPhaseTool || summary.currentToolName || tools.find((step) => step.status === 'running')?.toolName
  const lastItem = items[items.length - 1]
  const thinkingActive = active && !currentTool && (
    lastItem?.kind === 'thinking'
    || phase?.kind === 'waiting_model'
    || totalSteps === 0
  )

  const hasErrors = summary.error > 0 || summary.interrupted > 0
  const headline = active
    ? (currentTool
      ? t('chat.processing.currentStep', { name: currentTool })
      : (thinkingActive ? t('chat.processing.thinkingNow') : t('chat.processing.running')))
    : (summary.total > 0
      ? t('chat.processing.summary', { count: summary.total })
      : (totalSteps > 0
        ? t('chat.processing.summary', { count: totalSteps })
        : t('chat.processing.summaryThinking')))

  const badge = active
    ? (summary.total > 0 ? t('chat.processing.toolsCount', { count: summary.total }) : '')
    : [
      summary.error > 0 ? t('chat.processing.errorsCount', { count: summary.error }) : '',
      summary.interrupted > 0 ? t('chat.processing.interruptedCount', { count: summary.interrupted }) : '',
    ].filter(Boolean).join(' · ')

  const canExpand = totalSteps > 0
  const icon = active
    ? <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
    : hasErrors
      ? <AlertTriangle className="h-3.5 w-3.5 text-warning" />
      : <Check className="h-3.5 w-3.5 text-success" />

  return (
    <div className="mb-2">
      <button
        type="button"
        onClick={() => canExpand && setExpanded((value) => !value)}
        disabled={!canExpand}
        aria-expanded={canExpand ? expanded : undefined}
        className={cn(
          'inline-flex h-7 max-w-full items-center gap-2 rounded-md border border-border bg-surface-1 px-2.5 text-[12px] text-muted-foreground transition-colors duration-150',
          canExpand ? 'hover:bg-surface-2 hover:text-foreground' : 'cursor-default',
        )}
      >
        {icon}
        <span className="truncate font-medium">{truncate(headline, 120)}</span>
        {badge ? <span className="shrink-0 text-[11px] opacity-80">{badge}</span> : null}
        {elapsedSeconds !== null ? (
          <span className="shrink-0 tabular-nums opacity-75">{elapsedSeconds}s</span>
        ) : null}
        {canExpand ? (
          <ChevronDown
            className={cn(
              'h-3 w-3 shrink-0 transition-transform duration-150',
              expanded ? 'rotate-180' : '',
            )}
          />
        ) : null}
      </button>
      {expanded && canExpand ? (
        <div className="ml-3 mt-1.5 space-y-0.5 border-l border-border pl-3">
          {summary.interrupted > 0 ? (
            <div className="mb-1.5 flex items-start gap-1.5 rounded-md border border-warning/30 bg-warning/10 px-2 py-1.5 text-[11px] text-warning">
              <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0" />
              <span>
                {t('chat.processing.interruptedNotice', { count: summary.interrupted })}
              </span>
            </div>
          ) : null}
          {items.map((item, index) => (
            <StepRow
              key={item.id ?? `${item.kind}-${index}`}
              item={item}
              t={t}
              sessionId={sessionId}
              onOpenSubagent={onOpenSubagent}
              active={active}
              entryId={item.entryId || null}
            />
          ))}
        </div>
      ) : null}
    </div>
  )
}

export default ProcessFold
