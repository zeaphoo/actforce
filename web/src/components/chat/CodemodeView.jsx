import { useMemo, useState } from 'react'
import {
  Check,
  ChevronDown,
  ChevronRight,
  Loader2,
  X,
} from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import {
  CODEMODE_VISIBLE_CALLS,
  formatCodemodeCost,
  formatCodemodeDuration,
  visibleCodemodeCalls,
} from '../../lib/codemode-view.js'
import { cn } from '../../lib/utils'

function callStatusIcon(status) {
  if (status === 'running') return <Loader2 className="h-3 w-3 animate-spin text-primary" />
  if (status === 'error') return <X className="h-3 w-3 text-destructive" />
  if (status === 'cancelled') return <X className="h-3 w-3 text-muted-foreground" />
  return <Check className="h-3 w-3 text-success" />
}

function callStatusLabel(status, t) {
  if (status === 'running') return t('chat.codemode.statusRunning')
  if (status === 'error') return t('chat.codemode.statusError')
  if (status === 'cancelled') return t('chat.codemode.statusCancelled')
  return t('chat.codemode.statusOk')
}

function CodemodeCallRow({ call, t }) {
  const [open, setOpen] = useState(false)
  const detailText = useMemo(() => {
    const parts = []
    if (call.preview && call.preview !== call.args) parts.push(call.preview)
    if (call.args) parts.push(call.args)
    return parts.join('\n')
  }, [call.args, call.preview])
  const canExpand = Boolean(detailText || call.result || call.error)
  return (
    <li className="min-w-0 rounded border border-border/70 bg-card/60 px-1.5 py-1">
      <button
        type="button"
        onClick={() => canExpand && setOpen((value) => !value)}
        aria-expanded={canExpand ? open : undefined}
        className={cn(
          'flex w-full min-w-0 items-center gap-1.5 text-left font-mono text-[11px]',
          canExpand ? 'cursor-pointer' : 'cursor-default',
        )}
      >
        <span className="grid h-3 w-3 shrink-0 place-items-center">{callStatusIcon(call.status)}</span>
        <span className="shrink-0 font-semibold text-foreground">{call.name}</span>
        <span className="min-w-0 flex-1 truncate text-muted-foreground" title={call.args || call.preview}>
          {call.preview || call.args || callStatusLabel(call.status, t)}
        </span>
        {call.durationMs !== undefined ? (
          <span className="shrink-0 tabular-nums text-muted-foreground/80">
            {formatCodemodeDuration(call.durationMs)}
          </span>
        ) : null}
        {call.cost !== undefined ? (
          <span className="shrink-0 tabular-nums text-muted-foreground/80">
            {formatCodemodeCost(call.cost)}
          </span>
        ) : null}
        {canExpand ? (
          open ? <ChevronDown className="h-3 w-3 shrink-0 text-muted-foreground" />
            : <ChevronRight className="h-3 w-3 shrink-0 text-muted-foreground" />
        ) : null}
      </button>
      {call.error ? (
        <div className="mt-1 whitespace-pre-wrap break-words pl-4 font-mono text-[10px] text-destructive">
          {call.error}
        </div>
      ) : null}
      {open ? (
        <div className="mt-1 space-y-1 border-t border-border/60 pl-4 pt-1 font-mono text-[10px]">
          {detailText ? (
            <div>
              <div className="text-muted-foreground/80">{t('chat.codemode.arguments')}</div>
              <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all text-foreground/90">
                {detailText}
              </pre>
            </div>
          ) : null}
          {call.result ? (
            <div>
              <div className="text-muted-foreground/80">{t('chat.codemode.result')}</div>
              <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-words text-foreground/90">
                {call.result}
              </pre>
            </div>
          ) : null}
          {call.error ? (
            <div>
              <div className="text-destructive/80">{t('chat.codemode.error')}</div>
              <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-words text-destructive">
                {call.error}
              </pre>
            </div>
          ) : null}
        </div>
      ) : null}
    </li>
  )
}

export function CodemodeCallList({ calls = [], omitted = 0, running = false, progress = null }) {
  const { t } = useI18n()
  const [showAll, setShowAll] = useState(false)
  const visible = useMemo(
    () => visibleCodemodeCalls(calls, showAll, CODEMODE_VISIBLE_CALLS),
    [calls, showAll],
  )
  if (calls.length === 0 && omitted === 0 && !running) return null
  return (
    <div className="space-y-1.5 border-t border-border/70 bg-surface-1/60 px-2.5 py-2 font-mono text-[11px]">
      <div className="flex flex-wrap items-center gap-2 text-[10px] text-muted-foreground">
        <span>{t('chat.codemode.calls')}</span>
        <span className="tabular-nums">{t('chat.codemode.callCount', { count: calls.length + omitted })}</span>
        {running && progress ? (
          <span className="inline-flex min-w-0 items-center gap-1 text-primary">
            <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
            <span className="truncate">{progress}</span>
          </span>
        ) : null}
      </div>
      {omitted > 0 ? (
        <div className="text-[10px] text-muted-foreground">
          {t('chat.codemode.omittedCalls', { count: omitted })}
        </div>
      ) : null}
      {visible.hidden > 0 ? (
        <button
          type="button"
          onClick={() => setShowAll(true)}
          className="text-[10px] text-primary underline-offset-2 hover:underline"
        >
          {t('chat.codemode.showEarlierCalls', { count: visible.hidden })}
        </button>
      ) : null}
      {visible.calls.length > 0 ? (
        <ul className="space-y-1">
          {visible.calls.map((call, index) => (
            <CodemodeCallRow
              key={call.id || `${calls.length - visible.calls.length + index}`}
              call={call}
              t={t}
            />
          ))}
        </ul>
      ) : running ? (
        <div className="text-[10px] text-muted-foreground">{t('chat.codemode.waitingCalls')}</div>
      ) : null}
    </div>
  )
}

export function CodemodeView({
  code = null,
  calls = [],
  omitted = 0,
  running = false,
  progress = null,
  rawInput = null,
}) {
  const { t } = useI18n()
  const script = typeof code === 'string' ? code : (running && rawInput ? rawInput : '')
  if (!script && calls.length === 0 && omitted === 0 && !running) return null
  return (
    <div className="min-w-0">
      {script ? (
        <div className="border-t border-border/70 bg-surface-1 px-2.5 py-2">
          <div className="mb-1 flex items-center gap-2 text-[10px] text-muted-foreground">
            <span>{t('chat.codemode.script')}</span>
            {running ? (
              <span className="inline-flex items-center gap-1 text-primary">
                <Loader2 className="h-3 w-3 animate-spin" />
                {t('chat.codemode.scriptRunning')}
              </span>
            ) : null}
          </div>
          <pre className="max-h-80 overflow-auto whitespace-pre-wrap break-words rounded border border-border/70 bg-background/60 p-2 font-mono text-[11px] leading-5 text-foreground/90">
            {script.replace(/\r/g, '').trimEnd()}
          </pre>
        </div>
      ) : null}
      <CodemodeCallList calls={calls} omitted={omitted} running={running} progress={progress} />
    </div>
  )
}

export default CodemodeView
