import { ArrowDown, ArrowUp, Clock } from 'lucide-react'
import { useI18n } from '../../lib/i18n'

function tpsColor(tps) {
  if (tps >= 50) return '#53b3cb'
  if (tps >= 30) return '#9bc53d'
  if (tps >= 15) return '#f9c22e'
  return '#e01a4f'
}

/**
 * The model name and, while streaming, the estimated token count and tokens
 * per second (shown after the rate has had 0.5 s to settle). Ported from Pi
 * Star's `AssistantMessageHeader`.
 */
export function AssistantMessageHeader({ modelName, estimatedTokens = 0, tps = null }) {
  const { t } = useI18n()
  const hasTokens = Number.isFinite(estimatedTokens) && estimatedTokens > 0
  if (!modelName && !hasTokens) return null
  return (
    <div className="flex min-h-[calc(1.5em+2px)] items-center gap-1.5 whitespace-nowrap text-[11px] leading-[1.5] text-muted-foreground tabular-nums">
      {modelName ? (
        <span className="min-w-0 truncate" title={modelName}>{modelName}</span>
      ) : null}
      {hasTokens ? (
        <span
          className="flex shrink-0 items-center gap-1 whitespace-nowrap text-foreground"
          title={t('chat.estimatedTokens')}
        >
          <span className="flex items-center gap-0.5 text-[11px] font-normal">
            <svg
              width="10"
              height="10"
              viewBox="0 0 10 10"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <line x1="5" y1="1.5" x2="5" y2="8.5" />
              <polyline points="2 6 5 8.5 8 6" />
            </svg>
            <span className="min-w-[calc(6ch+1px)]">{estimatedTokens}</span>
          </span>
          {tps !== null && (
            <span
              className="ml-1.5 box-content min-w-[calc(9ch+1px)] rounded px-1.5 py-px text-center text-[11px] font-normal text-white"
              style={{ background: tpsColor(tps) }}
            >
              {tps.toFixed(1)} t/s
            </span>
          )}
        </span>
      ) : null}
    </div>
  )
}

function StatIcon({ icon }) {
  if (icon === 'up') return <ArrowUp className="h-3 w-3" strokeWidth={1.5} aria-hidden="true" />
  if (icon === 'down') return <ArrowDown className="h-3 w-3" strokeWidth={1.5} aria-hidden="true" />
  if (icon === 'clock') return <Clock className="h-3 w-3" strokeWidth={1.5} aria-hidden="true" />
  return null
}

/**
 * Completed-message usage stats (`↑input ↓output RcacheRead WcacheWrite`) and,
 * when no process fold already shows it, the turn/message duration.
 */
export function AssistantMessageStats({ usageParts = [], durationText = '' }) {
  const { t } = useI18n()
  const hasDuration = Boolean(durationText)
  if (usageParts.length === 0 && !hasDuration) return null
  return (
    <div className="flex flex-wrap items-center gap-x-[7px] gap-y-1 text-[11px] text-muted-foreground tabular-nums">
      {usageParts.map((part, index) => (
        <span key={part.key ?? index} className="inline-flex items-center gap-1" title={part.titleKey ? t(part.titleKey) : undefined}>
          {index > 0 ? ' ' : null}
          <StatIcon icon={part.icon} />
          {part.text}
        </span>
      ))}
      {hasDuration ? (
        <span className="inline-flex items-center gap-1">
          {usageParts.length > 0 ? ' ' : null}
          <StatIcon icon="clock" />
          {durationText}
        </span>
      ) : null}
    </div>
  )
}
