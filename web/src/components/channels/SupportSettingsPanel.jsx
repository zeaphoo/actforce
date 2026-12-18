import { useEffect, useState } from 'react'
import { Loader2, Plus, RefreshCw } from 'lucide-react'
import { Button } from '../ui/button'
import { Input, Textarea } from '../ui/input'
import { useI18n } from '../../lib/i18n'
import * as channelsApi from '../../lib/channels/api'
import * as supportApi from '../../lib/support'
import { toast } from '../Toast'
import { ChannelIconPicker } from './ChannelIconPicker'
import { ConnectorRow } from './support/ConnectorRow'
import { ConnectorWizardDialog } from './support/ConnectorWizardDialog'
import {
  buildEmailConnectorPayload,
  supportsInbound,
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

function readForm(channel) {
  const settings = channel?.settings || {}
  const agentSettings = channel?.agent || {}
  const appearanceSettings = channel?.appearance || {}
  return {
    basic: {
      name: channel?.name || '',
      icon: channel?.icon || '',
      iconColor: channel?.icon_color || '',
      topic: channel?.topic || '',
      windowDays: String(minutesToDays(settings.thread_silence_minutes ?? 60480)),
    },
    agent: {
      enabled: Boolean(agentSettings.enabled),
      systemPrompt: agentSettings.system_prompt || '',
      tools: Array.isArray(agentSettings.tools) ? agentSettings.tools.join(', ') : '',
      model: agentSettings.model || '',
      maxTurns: String(agentSettings.max_turns ?? 6),
    },
    appearance: {
      greeting: appearanceSettings.greeting || '',
      offlineMessage: appearanceSettings.offline_message || '',
      locale: appearanceSettings.locale || 'zh-CN',
    },
  }
}

function cloneForm(value) {
  return {
    basic: { ...value.basic },
    agent: { ...value.agent },
    appearance: { ...value.appearance },
  }
}

function Section({ title, description, actions, children, className }) {
  return (
    <section className={className}>
      <div className="mb-3 flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <h3 className="text-[13px] font-semibold text-foreground">{title}</h3>
          {description ? (
            <p className="mt-0.5 text-[11px] text-muted-foreground">{description}</p>
          ) : null}
        </div>
        {actions ? <div className="flex shrink-0 items-center gap-1">{actions}</div> : null}
      </div>
      {children}
    </section>
  )
}

export function SupportSettingsPanel({ channel, canManage = false, onChanged }) {
  const { t } = useI18n()
  const channelId = channel?.id
  const kind = channel?.kind

  const [form, setForm] = useState(() => readForm(channel))
  const [baseline, setBaseline] = useState(() => readForm(channel))

  const [bound, setBound] = useState([])
  const [allConnectors, setAllConnectors] = useState([])
  const [connectorsLoading, setConnectorsLoading] = useState(false)
  const [connectorsError, setConnectorsError] = useState('')
  const [testingId, setTestingId] = useState('')
  const [wizardDirection, setWizardDirection] = useState(null)
  const [saving, setSaving] = useState(false)

  useEffect(() => {
    if (!channel) return
    const next = readForm(channel)
    setForm(next)
    setBaseline(cloneForm(next))
  }, [channelId])

  async function reloadConnectors() {
    if (!channelId) return
    setConnectorsLoading(true)
    setConnectorsError('')
    try {
      const [channelConnectors, globalConnectors] = await Promise.all([
        supportApi.listChannelConnectors(channelId),
        supportApi.listConnectors(),
      ])
      setBound(Array.isArray(channelConnectors) ? channelConnectors : [])
      setAllConnectors(Array.isArray(globalConnectors) ? globalConnectors : [])
    } catch (next) {
      setConnectorsError(next.message)
    } finally {
      setConnectorsLoading(false)
    }
  }

  useEffect(() => {
    if (!channelId) return undefined
    let cancelled = false
    setConnectorsLoading(true)
    setConnectorsError('')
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
        if (!cancelled) setConnectorsError(next.message)
      } finally {
        if (!cancelled) setConnectorsLoading(false)
      }
    })()
    return () => {
      cancelled = true
    }
  }, [channelId])

  const inboundBound = bound.filter(supportsInbound)
  const outboundBound = bound.filter(supportsOutbound)
  const boundIds = new Set(bound.map((entry) => entry.id))
  const unboundInbound = allConnectors.filter(
    (entry) => supportsInbound(entry) && !boundIds.has(entry.id),
  )
  const unboundOutbound = allConnectors.filter(
    (entry) => supportsOutbound(entry) && !boundIds.has(entry.id),
  )

  async function bindExisting(connector) {
    try {
      const replace = supportsOutbound(connector) && outboundBound.length > 0
      await supportApi.bindConnector(channelId, connector.id, { replace })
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

  async function testConnector(connector) {
    setTestingId(connector.id)
    try {
      const report = await supportApi.testConnector(connector.id)
      const failures = Object.entries(report || {})
        .filter(([, probe]) => !probe?.ok)
        .map(([key, probe]) => `${key}: ${probe?.error || t('chat.support.testFailed')}`)
      if (failures.length) toast.error(failures.join('; '))
      else toast.success(t('chat.support.testOk'))
      await reloadConnectors()
      onChanged?.()
    } catch (next) {
      toast.error(next.message)
    } finally {
      setTestingId('')
    }
  }

  async function addConnector(values) {
    if (!values || !wizardDirection) return
    const connector = await supportApi.createConnector(
      buildEmailConnectorPayload(wizardDirection, values),
    )
    try {
      const replace = wizardDirection === 'outbound' && outboundBound.length > 0
      await supportApi.bindConnector(channelId, connector.id, { replace })
    } catch (next) {
      // Do not leave a half-configured global connector behind when binding
      // fails; the operator can retry from the dialog.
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

  const agentDirty =
    JSON.stringify([form.agent, form.appearance]) !==
    JSON.stringify([baseline.agent, baseline.appearance])
  const basicDirty = JSON.stringify(form.basic) !== JSON.stringify(baseline.basic)
  const dirty = agentDirty || basicDirty

  function setAgent(patch) {
    setForm((current) => ({ ...current, agent: { ...current.agent, ...patch } }))
  }

  function setAppearance(patch) {
    setForm((current) => ({
      ...current,
      appearance: { ...current.appearance, ...patch },
    }))
  }

  function setBasic(patch) {
    setForm((current) => ({ ...current, basic: { ...current.basic, ...patch } }))
  }

  function resetChanges() {
    setForm(cloneForm(baseline))
  }

  async function saveChanges() {
    if (!channelId || saving || !canManage) return
    setSaving(true)
    try {
      let savedAny = false
      if (agentDirty) {
        const tools = form.agent.tools
          .split(',')
          .map((value) => value.trim())
          .filter(Boolean)
        await channelsApi.patchChannelAgent(channelId, {
          enabled: form.agent.enabled,
          system_prompt: form.agent.systemPrompt,
          tools: tools.length ? tools : null,
          model: form.agent.model.trim() || null,
          max_turns: Number(form.agent.maxTurns) || 6,
        })
        await channelsApi.patchChannelAppearance(channelId, {
          greeting: form.appearance.greeting,
          offline_message: form.appearance.offlineMessage,
          locale: form.appearance.locale,
        })
        setBaseline((current) => ({
          ...current,
          agent: { ...form.agent },
          appearance: { ...form.appearance },
        }))
        savedAny = true
      }
      if (basicDirty) {
        await channelsApi.updateChannel(channelId, {
          name: form.basic.name.trim() || undefined,
          icon: form.basic.icon || null,
          icon_color: form.basic.iconColor || null,
          topic: form.basic.topic,
        })
        await channelsApi.patchChannelSettings(channelId, {
          thread_silence_minutes: daysToMinutes(form.basic.windowDays),
        })
        setBaseline((current) => ({ ...current, basic: { ...form.basic } }))
        savedAny = true
      }
      if (savedAny) {
        toast.success(t('chat.support.saved'))
        onChanged?.()
      }
    } catch (next) {
      toast.error(next.message)
    } finally {
      setSaving(false)
    }
  }

  const fieldClass =
    'border-transparent bg-surface-2/60 focus:border-primary focus:bg-background'

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-3xl p-5">
          {!canManage ? (
            <div className="mb-6 rounded-md bg-surface-2/70 px-3 py-2 text-[12px] text-muted-foreground">
              {t('chat.support.readOnly')}
            </div>
          ) : null}

          <div className="divide-y divide-border/50">
          <Section
            className="pb-7"
            title={t('chat.support.connectorsTitle')}
            description={t('chat.support.connectorHint')}
            actions={
              <Button
                variant="ghost"
                size="icon-sm"
                title={t('chat.support.reload')}
                onClick={() => void reloadConnectors()}
                disabled={connectorsLoading}
              >
                {connectorsLoading ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <RefreshCw className="h-3.5 w-3.5" />
                )}
              </Button>
            }
          >
            {connectorsError ? (
              <div className="text-[12px] text-danger">{connectorsError}</div>
            ) : null}

            <div className="space-y-5">
              <div>
                <div className="mb-2 flex items-center gap-2">
                  <div className="min-w-0 flex-1">
                    <h4 className="text-[12px] font-semibold text-foreground">
                      {t('chat.support.inboundMailboxes')}
                    </h4>
                    <p className="mt-0.5 text-[11px] text-muted-foreground">
                      {t('chat.support.inboundMailboxesHint')}
                    </p>
                  </div>
                  {canManage ? (
                    <Button size="sm" variant="secondary" onClick={() => setWizardDirection('inbound')}>
                      <Plus className="h-3.5 w-3.5" />
                      {t('chat.support.addInboundMailbox')}
                    </Button>
                  ) : null}
                </div>
                {inboundBound.length ? (
                  <div className="divide-y divide-border/50">
                    {inboundBound.map((connector) => (
                      <ConnectorRow
                        key={`in-${connector.id}`}
                        connector={connector}
                        testing={testingId === connector.id}
                        canManage={canManage}
                        onTest={testConnector}
                        onRemove={unbind}
                        removeTitle={
                          inboundBound.length <= 1
                            ? t('chat.support.inboundRequired')
                            : t('chat.support.unbind')
                        }
                        removeDisabled={inboundBound.length <= 1 || supportsOutbound(connector)}
                      />
                    ))}
                  </div>
                ) : (
                  <p className="rounded-md bg-surface-2/60 px-2.5 py-2 text-[12px] text-warning">
                    {t('chat.support.inboundRequired')}
                  </p>
                )}
                {unboundInbound.length ? (
                  <div className="mt-3">
                    <div className="mb-1 text-[11px] font-medium text-muted-foreground">
                      {t('chat.support.availableConnectors')}
                    </div>
                    <div className="divide-y divide-border/50">
                      {unboundInbound.map((connector) => (
                        <div key={connector.id} className="flex items-center gap-2 py-1.5">
                          <span className="truncate text-[12px] text-foreground">
                            {connector.display_name || connector.provider}
                          </span>
                          <span className="truncate text-[11px] text-muted-foreground">
                            {connector.account_key || connector.id}
                          </span>
                          {canManage ? (
                            <Button
                              size="xs"
                              variant="ghost"
                              className="ml-auto text-primary-text"
                              onClick={() => void bindExisting(connector)}
                            >
                              {t('chat.support.bind')}
                            </Button>
                          ) : null}
                        </div>
                      ))}
                    </div>
                  </div>
                ) : null}
              </div>

              <div className="border-t border-border/50 pt-4">
                <div className="mb-2 flex items-center gap-2">
                  <div className="min-w-0 flex-1">
                    <h4 className="text-[12px] font-semibold text-foreground">
                      {t('chat.support.outboundMailbox')}
                    </h4>
                    <p className="mt-0.5 text-[11px] text-muted-foreground">
                      {t('chat.support.outboundMailboxHint')}
                    </p>
                  </div>
                  {canManage ? (
                    <Button size="sm" variant="secondary" onClick={() => setWizardDirection('outbound')}>
                      <Plus className="h-3.5 w-3.5" />
                      {outboundBound.length
                        ? t('chat.support.replaceOutboundMailbox')
                        : t('chat.support.addOutboundMailbox')}
                    </Button>
                  ) : null}
                </div>
                {outboundBound.length ? (
                  <div className="divide-y divide-border/50">
                    {outboundBound.map((connector) => (
                      <ConnectorRow
                        key={`out-${connector.id}`}
                        connector={connector}
                        testing={testingId === connector.id}
                        canManage={canManage}
                        onTest={testConnector}
                      />
                    ))}
                  </div>
                ) : (
                  <p className="rounded-md bg-surface-2/60 px-2.5 py-2 text-[12px] text-warning">
                    {t('chat.support.outboundRequired')}
                  </p>
                )}
                {unboundOutbound.length ? (
                  <div className="mt-3">
                    <div className="mb-1 text-[11px] font-medium text-muted-foreground">
                      {t('chat.support.availableOutboundConnectors')}
                    </div>
                    <div className="divide-y divide-border/50">
                      {unboundOutbound.map((connector) => (
                        <div key={connector.id} className="flex items-center gap-2 py-1.5">
                          <span className="truncate text-[12px] text-foreground">
                            {connector.display_name || connector.provider}
                          </span>
                          <span className="truncate text-[11px] text-muted-foreground">
                            {connector.account_key || connector.id}
                          </span>
                          {canManage ? (
                            <Button
                              size="xs"
                              variant="ghost"
                              className="ml-auto text-primary-text"
                              onClick={() => void bindExisting(connector)}
                            >
                              {outboundBound.length
                                ? t('chat.support.replace')
                                : t('chat.support.bind')}
                            </Button>
                          ) : null}
                        </div>
                      ))}
                    </div>
                  </div>
                ) : null}
              </div>
            </div>
          </Section>

          <Section
            className="py-7"
            title={t('chat.support.chatAi')}
            description={t('chat.support.chatAiHint')}
          >
            <div className="space-y-4">
              <label className="flex items-center gap-2 text-[12px] text-muted-foreground">
                <input
                  type="checkbox"
                  checked={form.agent.enabled}
                  disabled={!canManage}
                  onChange={(event) => setAgent({ enabled: event.target.checked })}
                />
                {t('chat.support.agentEnabled')}
              </label>
              <label className="block text-[12px] text-muted-foreground">
                {t('chat.support.systemPrompt')}
                <Textarea
                  disabled={!canManage}
                  className={`mt-1.5 min-h-[120px] ${fieldClass}`}
                  value={form.agent.systemPrompt}
                  onChange={(event) => setAgent({ systemPrompt: event.target.value })}
                />
              </label>
              <div className="grid grid-cols-2 gap-x-4 gap-y-3">
                <label className="block text-[12px] text-muted-foreground">
                  {t('chat.support.tools')}
                  <Input
                    disabled={!canManage}
                    className={`mt-1 ${fieldClass}`}
                    value={form.agent.tools}
                    onChange={(event) => setAgent({ tools: event.target.value })}
                  />
                </label>
                <label className="block text-[12px] text-muted-foreground">
                  {t('chat.support.model')}
                  <Input
                    disabled={!canManage}
                    className={`mt-1 ${fieldClass}`}
                    value={form.agent.model}
                    onChange={(event) => setAgent({ model: event.target.value })}
                  />
                </label>
                <label className="block text-[12px] text-muted-foreground">
                  {t('chat.support.maxTurns')}
                  <Input
                    disabled={!canManage}
                    className={`mt-1 ${fieldClass}`}
                    type="number"
                    min="1"
                    max="20"
                    value={form.agent.maxTurns}
                    onChange={(event) => setAgent({ maxTurns: event.target.value })}
                  />
                </label>
                <label className="block text-[12px] text-muted-foreground">
                  {t('chat.support.locale')}
                  <Input
                    disabled={!canManage}
                    className={`mt-1 ${fieldClass}`}
                    value={form.appearance.locale}
                    onChange={(event) => setAppearance({ locale: event.target.value })}
                  />
                </label>
                <label className="block text-[12px] text-muted-foreground">
                  {t('chat.support.greeting')}
                  <Input
                    disabled={!canManage}
                    className={`mt-1 ${fieldClass}`}
                    value={form.appearance.greeting}
                    onChange={(event) => setAppearance({ greeting: event.target.value })}
                  />
                </label>
                <label className="block text-[12px] text-muted-foreground">
                  {t('chat.support.offlineMessage')}
                  <Input
                    disabled={!canManage}
                    className={`mt-1 ${fieldClass}`}
                    value={form.appearance.offlineMessage}
                    onChange={(event) => setAppearance({ offlineMessage: event.target.value })}
                  />
                </label>
              </div>
            </div>
          </Section>

          <Section
            className="pt-7"
            title={t('chat.support.basic')}
            description={t('chat.support.basicHint')}
          >
            <div className="space-y-3">
              <div>
                <span className="block text-[12px] text-muted-foreground">
                  {t('channels.iconPicker.title')}
                </span>
                <div className="mt-1">
                  <ChannelIconPicker
                    kind={kind}
                    value={form.basic.icon}
                    color={form.basic.iconColor}
                    disabled={!canManage}
                    onChange={(icon) => setBasic({ icon })}
                    onColorChange={(iconColor) => setBasic({ iconColor })}
                  />
                </div>
              </div>
              <div className="grid grid-cols-2 gap-x-4 gap-y-3">
                <label className="block text-[12px] text-muted-foreground">
                  {t('channels.name')}
                  <Input
                    disabled={!canManage}
                    className={`mt-1 ${fieldClass}`}
                    value={form.basic.name}
                    onChange={(event) => setBasic({ name: event.target.value })}
                  />
                </label>
                <label className="block text-[12px] text-muted-foreground">
                  {t('chat.support.topic')}
                  <Input
                    disabled={!canManage}
                    className={`mt-1 ${fieldClass}`}
                    value={form.basic.topic}
                    onChange={(event) => setBasic({ topic: event.target.value })}
                  />
                </label>
              </div>
              <label className="block text-[12px] text-muted-foreground">
                {t('chat.support.threadWindowDays')}
                <Input
                  disabled={!canManage}
                  className={`mt-1 max-w-[160px] ${fieldClass}`}
                  type="number"
                  min="0"
                  value={form.basic.windowDays}
                  onChange={(event) => setBasic({ windowDays: event.target.value })}
                />
              </label>
            </div>
          </Section>
          </div>
        </div>
      </div>

      {dirty && canManage ? (
        <div className="flex shrink-0 items-center gap-2 border-t border-border bg-card px-4 py-2.5">
          <span className="text-[12px] text-muted-foreground">
            {t('chat.support.unsavedChanges')}
          </span>
          <div className="ml-auto flex items-center gap-2">
            <Button variant="ghost" size="sm" onClick={resetChanges} disabled={saving}>
              {t('chat.support.reset')}
            </Button>
            <Button size="sm" onClick={saveChanges} disabled={saving}>
              {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
              {t('chat.support.saveChanges')}
            </Button>
          </div>
        </div>
      ) : null}

      <ConnectorWizardDialog
        open={Boolean(wizardDirection)}
        direction={wizardDirection || 'inbound'}
        onClose={() => setWizardDirection(null)}
        onSubmit={addConnector}
      />
    </div>
  )
}
