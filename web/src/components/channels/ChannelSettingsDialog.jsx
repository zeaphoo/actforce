import { useEffect, useMemo, useState } from 'react'
import { Loader2, PlugZap, Plus, RefreshCw, Trash2 } from 'lucide-react'
import { Button } from '../ui/button'
import { Input, Textarea } from '../ui/input'
import { Modal } from '../ui/modal'
import { useI18n } from '../../lib/i18n'
import * as channelsApi from '../../lib/channels/api'
import * as supportApi from '../../lib/support'
import { toast } from '../Toast'
import { ChannelIconPicker } from './ChannelIconPicker'
import { ConnectorWizardDialog } from './support/ConnectorWizardDialog'
import {
  buildEmailConnectorPayload,
  connectorDirection,
  supportsOutbound,
} from '../../lib/connectors'

function daysToMinutes(days) {
  const value = Number(days)
  if (!Number.isFinite(value) || value < 0) return 0
  return Math.round(value * 1440)
}

function minutesToDays(minutes) {
  const value = Number(minutes)
  if (!Number.isFinite(value) || value < 0) return 0
  return Math.round((value / 1440) * 10) / 10
}

function statusClass(status) {
  const base = 'rounded-sm px-1.5 py-0.5 text-[10px] uppercase'
  if (status === 'healthy') return `${base} bg-success/15 text-success`
  if (status === 'error') return `${base} bg-danger/15 text-danger`
  return `${base} bg-surface-2 text-muted-foreground`
}

function ConnectorRow({ connector, t, testing, onTest, onRemove, removeIcon = null, removeTitle }) {
  return (
    <div className="rounded-md border border-border p-3">
      <div className="flex items-center gap-2">
        <span className="text-[13px] font-medium text-foreground">
          {connector.display_name || connector.provider}
        </span>
        <span className="rounded-sm bg-surface-2 px-1.5 py-0.5 text-[10px] uppercase text-muted-foreground">
          {connector.provider}
        </span>
        <span className="rounded-sm bg-primary/10 px-1.5 py-0.5 text-[10px] text-primary-text">
          {connectorDirection(connector) === 'inbound'
            ? t('chat.support.directionInbound')
            : connectorDirection(connector) === 'outbound'
              ? t('chat.support.directionOutbound')
              : t('chat.support.directionBoth')}
        </span>
        <span className={statusClass(connector.status)}>{connector.status}</span>
        <span className="ml-auto flex items-center gap-1">
          <Button
            variant="ghost"
            size="icon-sm"
            title={t('chat.support.test')}
            disabled={testing}
            onClick={() => onTest(connector)}
          >
            {testing ? <Loader2 className="h-4 w-4 animate-spin" /> : <PlugZap className="h-4 w-4" />}
          </Button>
          {onRemove ? (
            <Button variant="ghost" size="icon-sm" title={removeTitle} onClick={() => onRemove(connector)}>
              {removeIcon || <Trash2 className="h-4 w-4" />}
            </Button>
          ) : null}
        </span>
      </div>
      <div className="mt-1 text-[11px] text-muted-foreground">
        {connector.account_key || connector.id}
        {connector.last_inbound_at
          ? ` · ${t('chat.support.lastInbound')} ${connector.last_inbound_at}`
          : ''}
      </div>
      {connector.last_error ? (
        <div className="mt-1 text-[11px] text-danger">{connector.last_error}</div>
      ) : null}
    </div>
  )
}

export function ChannelSettingsDialog({ open, channel, onClose, onChanged }) {
  const { t } = useI18n()
  const channelId = channel?.id
  const kind = channel?.kind
  const isSupport = kind === 'support'
  const tabs = useMemo(() => {
    const list = ['basic', 'connectors']
    if (isSupport) list.push('agent', 'appearance')
    return list
  }, [isSupport])
  const [tab, setTab] = useState('basic')

  const [basic, setBasic] = useState({
    name: '',
    icon: '',
    iconColor: '',
    topic: '',
    windowDays: '42',
  })
  const [agent, setAgent] = useState({
    enabled: false,
    systemPrompt: '',
    tools: '',
    model: '',
    maxTurns: '6',
  })
  const [appearance, setAppearance] = useState({ greeting: '', offlineMessage: '', locale: 'zh-CN' })
  const [bound, setBound] = useState([])
  const [allConnectors, setAllConnectors] = useState([])
  const [wizardDirection, setWizardDirection] = useState(null)
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [adding, setAdding] = useState(false)
  const [testingId, setTestingId] = useState('')
  const [error, setError] = useState('')

  useEffect(() => {
    if (!open || !channel) return
    setTab('basic')
    setError('')
    const settings = channel.settings || {}
    const agentSettings = channel.agent || {}
    const appearanceSettings = channel.appearance || {}
    setBasic({
      name: channel.name || '',
      icon: channel.icon || '',
      iconColor: channel.icon_color || '',
      topic: channel.topic || '',
      windowDays: String(minutesToDays(settings.thread_silence_minutes ?? 60480)),
    })
    setAgent({
      enabled: Boolean(agentSettings.enabled),
      systemPrompt: agentSettings.system_prompt || '',
      tools: Array.isArray(agentSettings.tools) ? agentSettings.tools.join(', ') : '',
      model: agentSettings.model || '',
      maxTurns: String(agentSettings.max_turns ?? 6),
    })
    setAppearance({
      greeting: appearanceSettings.greeting || '',
      offlineMessage: appearanceSettings.offline_message || '',
      locale: appearanceSettings.locale || 'zh-CN',
    })
  }, [open, channel])

  useEffect(() => {
    if (!open || !channelId) return undefined
    let cancelled = false
    setLoading(true)
    void (async () => {
      try {
        const [channelConnectors, globalConnectors] = await Promise.all([
          supportApi.listChannelConnectors(channelId),
          supportApi.listConnectors(),
        ])
        if (cancelled) return
        setBound(Array.isArray(channelConnectors) ? channelConnectors : [])
        setAllConnectors(Array.isArray(globalConnectors) ? globalConnectors : [])
      } catch (next) {
        if (!cancelled) setError(next.message)
      } finally {
        if (!cancelled) setLoading(false)
      }
    })()
    return () => {
      cancelled = true
    }
  }, [open, channelId])

  async function saveCurrent() {
    if (!channelId || saving) return
    setSaving(true)
    try {
      let updated = null
      if (tab === 'basic') {
        updated = await channelsApi.updateChannel(channelId, {
          name: basic.name.trim() || undefined,
          icon: basic.icon || null,
          icon_color: basic.iconColor || null,
          topic: basic.topic,
        })
        if (isSupport) {
          updated = await channelsApi.patchChannelSettings(channelId, {
            thread_silence_minutes: daysToMinutes(basic.windowDays),
          })
        }
      } else if (tab === 'agent') {
        const tools = agent.tools
          .split(',')
          .map((value) => value.trim())
          .filter(Boolean)
        updated = await channelsApi.patchChannelAgent(channelId, {
          enabled: agent.enabled,
          system_prompt: agent.systemPrompt,
          tools: tools.length ? tools : null,
          model: agent.model.trim() || null,
          max_turns: Number(agent.maxTurns) || 6,
        })
      } else if (tab === 'appearance') {
        updated = await channelsApi.patchChannelAppearance(channelId, {
          greeting: appearance.greeting,
          offline_message: appearance.offlineMessage,
          locale: appearance.locale,
        })
      }
      toast.success(t('chat.support.saved'))
      onChanged?.(updated)
    } catch (next) {
      toast.error(next.message)
    } finally {
      setSaving(false)
    }
  }

  async function reloadConnectors() {
    try {
      const [channelConnectors, globalConnectors] = await Promise.all([
        supportApi.listChannelConnectors(channelId),
        supportApi.listConnectors(),
      ])
      setBound(channelConnectors || [])
      setAllConnectors(globalConnectors || [])
    } catch (next) {
      toast.error(next.message)
    }
  }

  async function bindExisting(connector) {
    try {
      await supportApi.bindConnector(channelId, connector.id)
      await reloadConnectors()
      onChanged?.()
    } catch (next) {
      toast.error(next.message)
    }
  }

  async function unbind(connector) {
    try {
      await supportApi.unbindConnector(channelId, connector.id)
      await reloadConnectors()
      onChanged?.()
    } catch (next) {
      toast.error(next.message)
    }
  }

  async function addConnector(values) {
    if (!wizardDirection) return
    const connector = await supportApi.createConnector(
      buildEmailConnectorPayload(wizardDirection, values),
    )
    try {
      const replace =
        wizardDirection === 'outbound' &&
        bound.some((entry) => supportsOutbound(entry))
      await supportApi.bindConnector(channelId, connector.id, { replace })
    } catch (next) {
      try {
        await supportApi.deleteConnector(connector.id)
      } catch {
        // best effort
      }
      throw next
    }
    await reloadConnectors()
    toast.success(t('chat.support.connectorAdded'))
    onChanged?.()
  }

  async function testConnector(connector) {
    setTestingId(connector.id)
    try {
      const report = await supportApi.testConnector(connector.id)
      const failures = Object.entries(report || {})
        .filter(([, probe]) => !probe?.ok)
        .map(([key, probe]) => `${key}: ${probe?.error || t('chat.support.testFailed')}`)
      if (failures.length) toast.error(failures.join('; '))
      else toast.success(t('chat.support.testOk'))
    } catch (next) {
      toast.error(next.message)
    } finally {
      setTestingId('')
    }
  }

  const boundIds = new Set(bound.map((entry) => entry.id))
  const unbound = allConnectors.filter((entry) => !boundIds.has(entry.id))

  const footer = (
    <div className="flex justify-end gap-2">
      <Button variant="secondary" onClick={onClose}>
        {t('common.close')}
      </Button>
      {tab !== 'connectors' ? (
        <Button onClick={saveCurrent} disabled={saving}>
          {saving ? <Loader2 className="mr-1 h-4 w-4 animate-spin" /> : null}
          {t('chat.support.save')}
        </Button>
      ) : null}
    </div>
  )

  return (
    <>
    <Modal open={open} onClose={onClose} title={t('chat.support.settingsTitle')} footer={footer}>
      <div className="max-h-[70vh] space-y-4 overflow-y-auto p-4">
        <div className="flex gap-1 border-b border-border pb-2">
          {tabs.map((entry) => (
            <button
              key={entry}
              type="button"
              onClick={() => setTab(entry)}
              className={
                tab === entry
                  ? 'rounded-sm bg-surface-2 px-2 py-1 text-[12px] text-foreground'
                  : 'rounded-sm px-2 py-1 text-[12px] text-muted-foreground hover:text-foreground'
              }
            >
              {t(`chat.support.${entry}`)}
            </button>
          ))}
        </div>

        {error ? <div className="text-xs text-danger">{error}</div> : null}

        {tab === 'basic' ? (
          <section className="space-y-3">
            <div>
              <span className="block text-[12px] text-muted-foreground">
                {t('channels.iconPicker.title')}
              </span>
              <div className="mt-1">
                <ChannelIconPicker
                  kind={kind}
                  value={basic.icon}
                  color={basic.iconColor}
                  onChange={(icon) => setBasic({ ...basic, icon })}
                  onColorChange={(iconColor) => setBasic({ ...basic, iconColor })}
                />
              </div>
            </div>
            <label className="block text-[12px] text-muted-foreground">
              {t('channels.name')}
              <Input
                className="mt-1"
                value={basic.name}
                onChange={(event) => setBasic({ ...basic, name: event.target.value })}
              />
            </label>
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.topic')}
              <Input
                className="mt-1"
                value={basic.topic}
                onChange={(event) => setBasic({ ...basic, topic: event.target.value })}
              />
            </label>
            {isSupport ? (
              <label className="block text-[12px] text-muted-foreground">
                {t('chat.support.threadWindowDays')}
                <Input
                  className="mt-1"
                  type="number"
                  min="0"
                  value={basic.windowDays}
                  onChange={(event) => setBasic({ ...basic, windowDays: event.target.value })}
                />
              </label>
            ) : null}
          </section>
        ) : null}

        {tab === 'connectors' ? (
          <section className="space-y-3">
            {loading ? (
              <div className="flex items-center gap-2 text-xs text-muted-foreground">
                <Loader2 className="h-4 w-4 animate-spin" />
              </div>
            ) : null}
            <div className="flex items-center justify-between">
              <h3 className="text-[12px] font-semibold text-foreground">
                {t('chat.support.connectors')}
              </h3>
              <Button variant="ghost" size="sm" onClick={() => void reloadConnectors()}>
                <RefreshCw className="mr-1 h-3.5 w-3.5" />
                {t('chat.support.reload')}
              </Button>
            </div>
            {bound.length ? (
              <div className="space-y-2">
                {bound.map((connector) => (
                  <ConnectorRow
                    key={connector.id}
                    connector={connector}
                    t={t}
                    testing={testingId === connector.id}
                    onTest={testConnector}
                    onRemove={unbind}
                    removeTitle={t('chat.support.unbind')}
                  />
                ))}
              </div>
            ) : (
              <p className="text-[12px] text-muted-foreground">{t('chat.support.noConnectors')}</p>
            )}

            {unbound.length ? (
              <div className="space-y-2">
                <div className="text-[12px] font-medium text-foreground">
                  {t('chat.support.availableConnectors')}
                </div>
                {unbound.map((connector) => (
                  <div
                    key={connector.id}
                    className="flex items-center gap-2 rounded-md border border-dashed border-border p-2"
                  >
                    <span className="truncate text-[12px] text-foreground">
                      {connector.display_name || connector.provider}
                    </span>
                    <span className="truncate text-[11px] text-muted-foreground">
                      {connector.account_key || connector.id}
                    </span>
                    <Button
                      size="sm"
                      variant="secondary"
                      className="ml-auto"
                      onClick={() => void bindExisting(connector)}
                    >
                      {t('chat.support.bind')}
                    </Button>
                  </div>
                ))}
              </div>
            ) : null}

            <div className="flex flex-wrap items-center gap-2 rounded-md border border-dashed border-border p-3">
              <span className="text-[12px] font-medium text-foreground">
                {t('chat.support.createNewConnector')}
              </span>
              <div className="ml-auto flex flex-wrap gap-2">
                <Button size="sm" variant="secondary" onClick={() => setWizardDirection('inbound')}>
                  <Plus className="mr-1 h-3.5 w-3.5" />
                  {t('chat.support.addInboundMailbox')}
                </Button>
                <Button size="sm" variant="secondary" onClick={() => setWizardDirection('outbound')}>
                  <Plus className="mr-1 h-3.5 w-3.5" />
                  {t('chat.support.addOutboundMailbox')}
                </Button>
              </div>
            </div>
          </section>
        ) : null}

        {tab === 'agent' ? (
          <section className="space-y-3">
            <label className="flex items-center gap-2 text-[12px] text-muted-foreground">
              <input
                type="checkbox"
                checked={agent.enabled}
                onChange={(event) => setAgent({ ...agent, enabled: event.target.checked })}
              />
              {t('chat.support.agentEnabled')}
            </label>
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.systemPrompt')}
              <Textarea
                className="mt-1 min-h-[140px]"
                value={agent.systemPrompt}
                onChange={(event) => setAgent({ ...agent, systemPrompt: event.target.value })}
              />
            </label>
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.tools')}
              <Input
                className="mt-1"
                value={agent.tools}
                onChange={(event) => setAgent({ ...agent, tools: event.target.value })}
              />
            </label>
            <div className="grid grid-cols-2 gap-3">
              <label className="block text-[12px] text-muted-foreground">
                {t('chat.support.model')}
                <Input
                  className="mt-1"
                  value={agent.model}
                  onChange={(event) => setAgent({ ...agent, model: event.target.value })}
                />
              </label>
              <label className="block text-[12px] text-muted-foreground">
                {t('chat.support.maxTurns')}
                <Input
                  className="mt-1"
                  type="number"
                  min="1"
                  max="20"
                  value={agent.maxTurns}
                  onChange={(event) => setAgent({ ...agent, maxTurns: event.target.value })}
                />
              </label>
            </div>
          </section>
        ) : null}

        {tab === 'appearance' ? (
          <section className="space-y-3">
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.greeting')}
              <Input
                className="mt-1"
                value={appearance.greeting}
                onChange={(event) => setAppearance({ ...appearance, greeting: event.target.value })}
              />
            </label>
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.offlineMessage')}
              <Input
                className="mt-1"
                value={appearance.offlineMessage}
                onChange={(event) =>
                  setAppearance({ ...appearance, offlineMessage: event.target.value })
                }
              />
            </label>
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.locale')}
              <Input
                className="mt-1"
                value={appearance.locale}
                onChange={(event) => setAppearance({ ...appearance, locale: event.target.value })}
              />
            </label>
          </section>
        ) : null}
      </div>
    </Modal>
    <ConnectorWizardDialog
      open={Boolean(wizardDirection)}
      direction={wizardDirection || 'inbound'}
      onClose={() => setWizardDirection(null)}
      onSubmit={addConnector}
    />
    </>
  )
}
