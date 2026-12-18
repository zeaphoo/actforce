import { Loader2, PlugZap, Trash2 } from 'lucide-react'
import { Button } from '../../ui/button'
import { useI18n } from '../../../lib/i18n'

function statusClass(status) {
  const base = 'rounded-sm px-1.5 py-0.5 text-[10px] uppercase'
  if (status === 'healthy') return `${base} bg-success/15 text-success`
  if (status === 'error') return `${base} bg-danger/15 text-danger`
  return `${base} bg-surface-2 text-muted-foreground`
}

function formatTime(value) {
  if (!value) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return date.toLocaleString()
}

export function ConnectorRow({
  connector,
  testing = false,
  canManage = false,
  onTest,
  onRemove,
  removeTitle,
}) {
  const { t } = useI18n()
  return (
    <div className="py-3 first:pt-0 last:pb-0">
      <div className="flex items-center gap-2">
        <span className="truncate text-[13px] font-medium text-foreground">
          {connector.display_name || connector.provider}
        </span>
        <span className="rounded-sm bg-surface-2 px-1.5 py-0.5 text-[10px] uppercase text-muted-foreground">
          {connector.provider}
        </span>
        <span className={statusClass(connector.status)}>{connector.status}</span>
        {canManage ? (
          <span className="ml-auto flex items-center gap-1">
            <Button
              variant="ghost"
              size="icon-sm"
              title={t('chat.support.test')}
              disabled={testing}
              onClick={() => onTest?.(connector)}
            >
              {testing ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <PlugZap className="h-4 w-4" />
              )}
            </Button>
            {onRemove ? (
              <Button
                variant="ghost"
                size="icon-sm"
                title={removeTitle || t('chat.support.unbind')}
                onClick={() => onRemove(connector)}
              >
                <Trash2 className="h-4 w-4" />
              </Button>
            ) : null}
          </span>
        ) : null}
      </div>
      <div className="mt-1 text-[11px] text-muted-foreground">
        {connector.account_key || connector.id}
        {connector.last_inbound_at
          ? ` · ${t('chat.support.lastInbound')} ${formatTime(connector.last_inbound_at)}`
          : ''}
      </div>
      {connector.last_error ? (
        <div className="mt-1 break-words text-[11px] text-danger">{connector.last_error}</div>
      ) : null}
    </div>
  )
}
