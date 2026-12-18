import { useEffect, useMemo, useState } from 'react'
import { Loader2, RefreshCw } from 'lucide-react'
import { Button } from '../../components/ui/button'
import { ConnectorRow } from '../../components/channels/support/ConnectorRow'
import { ConfirmDialog } from '../../components/ConfirmDialog'
import { useI18n } from '../../lib/i18n'
import * as supportApi from '../../lib/support'
import { supportsInbound, supportsOutbound } from '../../lib/connectors'
import { toast } from '../../components/Toast'

export default function ConnectorsPage() {
  const { t } = useI18n()
  const [connectors, setConnectors] = useState([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')
  const [testingId, setTestingId] = useState('')
  const [filter, setFilter] = useState('all')
  const [deleteTarget, setDeleteTarget] = useState(null)

  async function load() {
    setLoading(true)
    setError('')
    try {
      const list = await supportApi.listConnectors()
      setConnectors(Array.isArray(list) ? list : [])
    } catch (next) {
      setError(next.message)
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    void load()
  }, [])

  async function testConnector(connector) {
    setTestingId(connector.id)
    try {
      const report = await supportApi.testConnector(connector.id)
      const failures = Object.entries(report || {})
        .filter(([, probe]) => !probe?.ok)
        .map(([key, probe]) => `${key}: ${probe?.error || t('chat.support.testFailed')}`)
      if (failures.length) toast.error(failures.join('; '))
      else toast.success(t('chat.support.testOk'))
      await load()
    } catch (next) {
      toast.error(next.message)
    } finally {
      setTestingId('')
    }
  }

  async function removeConnector() {
    if (!deleteTarget) return
    try {
      await supportApi.deleteConnector(deleteTarget.id)
      await load()
      toast.success(t('chat.support.connectorDeleted'))
    } catch (next) {
      toast.error(next.message)
    }
  }

  const visible = useMemo(() => {
    if (filter === 'inbound') return connectors.filter(supportsInbound)
    if (filter === 'outbound') return connectors.filter(supportsOutbound)
    return connectors
  }, [connectors, filter])

  const counts = useMemo(
    () => ({
      all: connectors.length,
      inbound: connectors.filter(supportsInbound).length,
      outbound: connectors.filter(supportsOutbound).length,
    }),
    [connectors],
  )

  return (
    <div className="mx-auto w-full max-w-3xl p-6 sm:p-8">
      <div className="mb-6 flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <h1 className="text-xl font-semibold tracking-[-0.02em]">{t('settings.connectors')}</h1>
          <p className="mt-1 text-[13px] text-muted-foreground">
            {t('settings.connectorsDesc')}
          </p>
        </div>
        <Button variant="ghost" size="icon-sm" title={t('common.reload')} onClick={() => void load()}>
          {loading ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
        </Button>
      </div>

      <div className="mb-3 flex items-center gap-1">
        {['all', 'inbound', 'outbound'].map((key) => (
          <button
            key={key}
            type="button"
            onClick={() => setFilter(key)}
            className={
              filter === key
                ? 'rounded-md bg-surface-2 px-2.5 py-1 text-[12px] font-medium text-foreground'
                : 'rounded-md px-2.5 py-1 text-[12px] text-muted-foreground hover:bg-surface-2 hover:text-foreground'
            }
          >
            {t(`settings.connectorFilter_${key}`)} ({counts[key]})
          </button>
        ))}
      </div>

      {error ? <div className="mb-3 text-[12px] text-danger">{error}</div> : null}

      <div className="rounded-xl border border-border bg-card p-5">
        {loading && !connectors.length ? (
          <div className="flex items-center gap-2 text-[12px] text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
            {t('common.loading')}
          </div>
        ) : visible.length ? (
          <div className="divide-y divide-border/50">
            {visible.map((connector) => (
              <ConnectorRow
                key={connector.id}
                connector={connector}
                testing={testingId === connector.id}
                canManage
                onTest={testConnector}
                onRemove={(entry) => setDeleteTarget(entry)}
                removeTitle={t('common.delete')}
              />
            ))}
          </div>
        ) : (
          <p className="text-[12px] text-muted-foreground">{t('settings.noConnectors')}</p>
        )}
      </div>

      <ConfirmDialog
        isOpen={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        onConfirm={() => void removeConnector()}
        title={t('chat.support.deleteConnector')}
        message={t('chat.support.deleteConnectorConfirm').replace(
          '{{name}}',
          deleteTarget?.display_name || deleteTarget?.account_key || deleteTarget?.id || '',
        )}
        confirmText={t('common.delete')}
        cancelText={t('common.cancel')}
      />
    </div>
  )
}
