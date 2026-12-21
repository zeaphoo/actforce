import { useState } from 'react'
import {
  AlertTriangle,
  Ban,
  Check,
  CheckCircle2,
  Clock,
  Copy,
  ExternalLink,
  Loader2,
  RotateCcw,
} from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import useUiStore from '../../lib/uiStore'
import {
  formatDurationMs,
  parseSubagentNotification,
  subagentStatusTone,
} from '../../lib/subagent.js'
import { cn } from '../../lib/utils'

function StatusIcon({ status, tone }) {
  if (tone === 'running') return <Loader2 className="h-3.5 w-3.5 animate-spin" />
  if (tone === 'success') return <CheckCircle2 className="h-3.5 w-3.5" />
  if (tone === 'error') return <AlertTriangle className="h-3.5 w-3.5" />
  if (tone === 'warning') return <Ban className="h-3.5 w-3.5" />
  return <Clock className="h-3.5 w-3.5" />
}

function statusToneClass(tone) {
  if (tone === 'running') return 'border-primary/25 bg-primary/10 text-primary-text'
  if (tone === 'success') return 'border-success/25 bg-success/10 text-success'
  if (tone === 'error') return 'border-destructive/25 bg-destructive/10 text-destructive'
  if (tone === 'warning') return 'border-warning/25 bg-warning/10 text-warning'
  return 'border-border bg-surface-1 text-muted-foreground'
}

export function SubagentStatusPill({ status, className }) {
  const { t } = useI18n()
  const normalized = String(status || '').toLowerCase()
  const tone = subagentStatusTone(normalized)
  const label = normalized
    ? t(`chat.subagent.status_${normalized}`)
    : t('chat.subagent.status_pending')
  return (
    <span
      className={cn(
        'inline-flex shrink-0 items-center gap-1 rounded-full border px-1.5 py-0.5 text-[10px] font-medium leading-none',
        statusToneClass(tone),
        className,
      )}
    >
      <StatusIcon status={normalized} tone={tone} />
      <span>{label}</span>
    </span>
  )
}

export function SubagentReport({
  notification,
  onOpenSubagent,
  className,
}) {
  const { t } = useI18n()
  const storeOpenSubagent = useUiStore((state) => state.openSubagent)
  const [copied, setCopied] = useState(false)
  const data = notification?.childSessionId || notification?.status
    ? notification
    : parseSubagentNotification(notification)
  if (!data) return null

  const open = onOpenSubagent || storeOpenSubagent
  const status = String(data.status || '').toLowerCase()
  const tone = subagentStatusTone(status)
  const title = data.description
    || data.profile
    || t('chat.subagent.reportTitle')
  const copyText = data.result || data.error || data.content || ''
  const duration = formatDurationMs(data.durationMs)
  const failed = Boolean(data.error) || ['failed', 'aborted', 'interrupted'].includes(status)

  const copy = async () => {
    if (!copyText) return
    try {
      await navigator.clipboard.writeText(copyText)
      setCopied(true)
      setTimeout(() => setCopied(false), 1500)
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  }

  const openSession = () => {
    if (!data.childSessionId || !open) return
    open({
      sessionId: data.childSessionId,
      description: data.description,
      profile: data.profile,
      status,
    })
  }

  return (
    <div
      className={cn(
        'mx-auto w-full max-w-[780px] px-1 py-2',
        className,
      )}
      data-subagent-notification={data.childSessionId || undefined}
    >
      <div className="rounded-xl border border-border bg-card p-3 shadow-sm">
        <div className="flex flex-wrap items-start gap-2">
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <span className="truncate text-[13px] font-medium text-foreground">
                {title}
              </span>
              <SubagentStatusPill status={status} />
              {data.profile ? (
                <span className="rounded bg-surface-2 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                  {data.profile}
                </span>
              ) : null}
              {duration ? (
                <span className="inline-flex items-center gap-1 text-[11px] tabular-nums text-muted-foreground">
                  <Clock className="h-3 w-3" />
                  {duration}
                </span>
              ) : null}
            </div>
            {data.childSessionId ? (
              <div className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground/80">
                {data.childSessionId}
              </div>
            ) : null}
          </div>
          <div className="flex shrink-0 items-center gap-1">
            {copyText ? (
              <button
                type="button"
                onClick={() => void copy()}
                title={t('chat.subagent.copyResult')}
                aria-label={t('chat.subagent.copyResult')}
                className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
              >
                {copied
                  ? <Check className="h-3.5 w-3.5 text-success" />
                  : <Copy className="h-3.5 w-3.5" />}
              </button>
            ) : null}
            {data.childSessionId ? (
              <button
                type="button"
                onClick={openSession}
                className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-surface-1 px-2 text-[11px] text-foreground transition-colors hover:bg-surface-2"
              >
                <ExternalLink className="h-3 w-3" />
                {t('chat.subagent.openSession')}
              </button>
            ) : null}
          </div>
        </div>
        {data.result || data.error ? (
          <div
            className={cn(
              'mt-2 max-h-48 overflow-y-auto whitespace-pre-wrap break-words rounded-lg border px-2.5 py-2 text-[12px] leading-5',
              failed
                ? 'border-destructive/20 bg-destructive/5 text-destructive'
                : 'border-border/70 bg-surface-1 text-foreground',
            )}
          >
            {data.result || data.error}
          </div>
        ) : null}
        {status === 'interrupted' || status === 'aborted' ? (
          <div className="mt-2 flex items-center gap-1.5 text-[11px] text-warning">
            <RotateCcw className="h-3 w-3" />
            <span>{t('chat.subagent.statusHint_' + status)}</span>
          </div>
        ) : null}
      </div>
    </div>
  )
}

export default SubagentReport
