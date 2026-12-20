import { useEffect, useMemo, useState } from 'react'
import {
  AlertTriangle,
  Check,
  ChevronDown,
  Lightbulb,
  Loader2,
  Terminal,
  Wrench,
} from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { getThinkingPreview, summarizeToolSteps } from '../../lib/agent/message-display.js'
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

function StepRow({ item, t }) {
  if (item.kind === 'thinking') {
    return (
      <div className="flex items-start gap-2.5 py-1 text-[12px]">
        <Lightbulb className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1">
          <div className="text-[11px] font-medium text-muted-foreground">
            {t('chat.processing.thinking')}
          </div>
          <div className="mt-0.5 break-words text-muted-foreground">
            {truncate(item.preview || getThinkingPreview(item.text) || item.text, 260)}
          </div>
        </div>
      </div>
    )
  }

  if (item.kind === 'text') {
    return (
      <div className="flex items-start gap-2.5 py-1 text-[12px]">
        <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-muted-foreground/50" />
        <div className="min-w-0 flex-1 break-words text-muted-foreground">
          {truncate(item.text, 240)}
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
    const bash = item.bash || {}
    return (
      <div className="flex items-start gap-2.5 py-1 text-[12px]">
        <Terminal className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1">
          <div className="font-mono text-[11px] text-foreground">{truncate(bash.command, 160)}</div>
          <div className="mt-0.5 break-words text-muted-foreground">
            {truncate(bash.output, 200)}
          </div>
        </div>
      </div>
    )
  }

  const step = item.step || {}
  const status = step.status || 'running'
  const args = step.input && Object.keys(step.input).length > 0
    ? truncate(JSON.stringify(step.input), 140)
    : step.rawInput
      ? truncate(step.rawInput, 140)
      : ''
  const result = truncate(step.resultText, 200)
  return (
    <div className="flex items-start gap-2.5 py-1.5 text-[12px]">
      <span className="mt-0.5 grid h-3.5 w-3.5 shrink-0 place-items-center">
        {statusIcon(status)}
      </span>
      <div className="min-w-0 flex-1">
        <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
          <span className="font-mono text-[11px] font-medium text-foreground">
            {step.toolName || 'tool'}
          </span>
          <span
            className={cn(
              'text-[10px]',
              status === 'error' ? 'text-destructive' : status === 'interrupted' ? 'text-warning' : 'text-muted-foreground/80',
            )}
          >
            {statusLabel(status, t)}
          </span>
        </div>
        {args ? (
          <div className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground/80" title={args}>
            {args}
          </div>
        ) : null}
        {result ? (
          <div
            className={cn(
              'mt-0.5 break-words text-[11px]',
              status === 'error' ? 'text-destructive/90' : 'text-muted-foreground',
            )}
            title={result}
          >
            {result}
          </div>
        ) : null}
      </div>
    </div>
  )
}

export function ProcessFold({ items = [], active = false, startedAt = null, phase = null }) {
  const { t } = useI18n()
  const [expanded, setExpanded] = useState(false)
  const [now, setNow] = useState(() => Date.now())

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
      : t('chat.processing.summaryThinking'))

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
          {items.map((item, index) => (
            <StepRow key={item.id ?? `${item.kind}-${index}`} item={item} t={t} />
          ))}
        </div>
      ) : null}
    </div>
  )
}

export default ProcessFold
