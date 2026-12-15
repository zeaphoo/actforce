import { useState, useEffect, useRef } from 'react'
import { AlertTriangle, Check, ChevronDown, Info, Loader2, X } from 'lucide-react'
import { useI18n } from '../lib/i18n'

function StepIcon({ type }) {
  if (type === 'progress') {
    return <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
  }
  if (type === 'success') {
    return <Check className="h-3.5 w-3.5 text-success" />
  }
  if (type === 'warning') {
    return <AlertTriangle className="h-3.5 w-3.5 text-warning" />
  }
  if (type === 'error') {
    return <X className="h-3.5 w-3.5 text-destructive" />
  }
  return <Info className="h-3.5 w-3.5 text-muted-foreground" />
}

function StepRow({ status }) {
  const showProgress = status.progress !== undefined && status.progress !== null
  return (
    <div className="flex items-center gap-2.5 py-1 text-[12px]">
      <span className="grid h-4 w-4 shrink-0 place-items-center">
        <StepIcon type={status.type} />
      </span>
      <span className="min-w-0 flex-1 truncate text-muted-foreground">{status.content}</span>
      {showProgress ? (
        <span className="flex shrink-0 items-center gap-2">
          <span className="h-1 w-16 overflow-hidden rounded-full bg-border">
            <span
              className="block h-full rounded-full bg-primary transition-all"
              style={{ width: `${status.progress}%` }}
            />
          </span>
          <span className="w-8 text-right text-[11px] font-medium tabular-nums text-muted-foreground">
            {status.progress}%
          </span>
        </span>
      ) : null}
    </div>
  )
}

/**
 * StepStatusContainer 组件 - 单槽位显示 + 展开查看历史步骤
 */
export function StepStatusContainer({ statuses }) {
  const { t } = useI18n()
  const [showAll, setShowAll] = useState(false)
  const [elapsed, setElapsed] = useState(0)
  const sessionStart = useRef(null)
  const entries = Object.entries(statuses)

  // 记录首个 status 到达的时间，作为计时起点
  if (entries.length > 0 && sessionStart.current === null) {
    sessionStart.current = Date.now()
  } else if (entries.length === 0) {
    sessionStart.current = null
  }

  // 每秒更新耗时
  useEffect(() => {
    if (sessionStart.current === null) return
    const update = () => setElapsed(Math.floor((Date.now() - sessionStart.current) / 1000))
    update()
    const timer = setInterval(update, 1000)
    return () => clearInterval(timer)
  }, [sessionStart.current])

  if (entries.length === 0) return null

  const last = entries[entries.length - 1][1]
  const hasMultiple = entries.length > 1
  const fmt = (s) => (s < 60 ? `${s}s` : `${Math.floor(s / 60)}m${s % 60}s`)

  return (
    <div className="mb-1">
      <button
        type="button"
        onClick={() => hasMultiple && setShowAll((value) => !value)}
        aria-expanded={hasMultiple ? showAll : undefined}
        title={hasMultiple ? (showAll ? t('chat.stepsHide') : t('chat.stepsShowAll', { count: entries.length })) : undefined}
        className="inline-flex h-7 max-w-full items-center gap-2 rounded-md border border-border bg-surface-1 px-2.5 text-[12px] text-muted-foreground transition-colors duration-150 hover:bg-surface-2 hover:text-foreground disabled:cursor-default"
        disabled={!hasMultiple}
      >
        <StepIcon type={last.type} />
        {hasMultiple ? (
          <>
            <span className="truncate font-medium">
              {t('chat.steps', { count: entries.length, seconds: elapsed })}
            </span>
            <ChevronDown
              className={`h-3 w-3 shrink-0 transition-transform duration-150 ${showAll ? 'rotate-180' : ''}`}
            />
          </>
        ) : (
          <>
            <span className="truncate">{last.content}</span>
            {last.progress !== undefined && last.progress !== null ? (
              <span className="shrink-0 tabular-nums">{last.progress}%</span>
            ) : (
              <span className="shrink-0 tabular-nums opacity-70">{fmt(elapsed)}</span>
            )}
          </>
        )}
      </button>

      {showAll && hasMultiple ? (
        <div className="ml-3 mt-1.5 space-y-0.5 border-l border-border pl-3">
          {entries.map(([id, status]) => (
            <StepRow key={id} status={status} />
          ))}
        </div>
      ) : null}
    </div>
  )
}
