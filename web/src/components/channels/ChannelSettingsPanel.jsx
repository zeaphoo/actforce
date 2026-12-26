import { useEffect, useMemo, useState } from 'react'
import { Loader2, Plus, Trash2 } from 'lucide-react'
import { Button } from '../ui/button'
import { Input } from '../ui/input'
import { useI18n } from '../../lib/i18n'
import * as channelsApi from '../../lib/channels/api'
import {
  addableParticipants,
  normalizeParticipantList,
  participantControls,
  participantInitial,
  participantRoleKey,
} from '../../lib/channels/workbench'
import { toast } from '../Toast'
import { ChannelIconPicker } from './ChannelIconPicker'

function readInfo(channel) {
  return {
    name: channel?.name || '',
    icon: channel?.icon || '',
    iconColor: channel?.icon_color || '',
    topic: channel?.topic || '',
  }
}

export function ChannelSettingsPanel({
  channel,
  canManage = false,
  identityId = '',
  identities = [],
  onChanged,
}) {
  const { t } = useI18n()
  const channelId = channel?.id
  const kind = channel?.kind

  const [info, setInfo] = useState(() => readInfo(channel))
  const [baseline, setBaseline] = useState(() => readInfo(channel))
  const [participants, setParticipants] = useState([])
  const [participantsLoading, setParticipantsLoading] = useState(true)
  const [participantsError, setParticipantsError] = useState('')
  const [reloadToken, setReloadToken] = useState(0)
  const [selectedCandidate, setSelectedCandidate] = useState('')
  const [busy, setBusy] = useState('')
  const [saving, setSaving] = useState(false)

  useEffect(() => {
    if (!channel) return
    const next = readInfo(channel)
    setInfo(next)
    setBaseline(next)
    setSelectedCandidate('')
  }, [channelId])

  useEffect(() => {
    if (!channelId) return undefined
    let cancelled = false
    setParticipantsLoading(true)
    setParticipantsError('')
    void (async () => {
      try {
        const list = await channelsApi.listParticipants(channelId)
        if (!cancelled) setParticipants(normalizeParticipantList(list))
      } catch (error) {
        if (!cancelled) {
          setParticipants([])
          setParticipantsError(
            error?.message || t('channels.work.participantsLoadFailed'),
          )
        }
      } finally {
        if (!cancelled) setParticipantsLoading(false)
      }
    })()
    return () => {
      cancelled = true
    }
  }, [channelId, reloadToken])

  const candidates = useMemo(
    () => addableParticipants(identities || [], participants),
    [identities, participants],
  )

  const dirty = JSON.stringify(info) !== JSON.stringify(baseline)

  function setField(patch) {
    setInfo((current) => ({ ...current, ...patch }))
  }

  function resetChanges() {
    setInfo({ ...baseline })
  }

  async function saveInfo() {
    if (!channelId || !canManage || saving || !dirty) return
    setSaving(true)
    try {
      await channelsApi.updateChannel(channelId, {
        name: info.name.trim() || undefined,
        icon: info.icon || null,
        icon_color: info.iconColor || null,
        topic: info.topic,
      })
      setBaseline({ ...info })
      toast.success(t('channels.saved'))
      onChanged?.()
    } catch (error) {
      toast.error(error?.message || t('channels.saveFailed'))
    } finally {
      setSaving(false)
    }
  }

  async function addMember() {
    if (!channelId || !canManage || !selectedCandidate || busy) return
    setBusy('add')
    try {
      await channelsApi.addParticipant(channelId, selectedCandidate)
      setSelectedCandidate('')
      setReloadToken((value) => value + 1)
      onChanged?.()
    } catch (error) {
      toast.error(error?.message || t('channels.work.addFailed'))
    } finally {
      setBusy('')
    }
  }

  async function removeMember(participant) {
    if (!channelId || !canManage || busy) return
    setBusy(`remove:${participant.identity_id}`)
    try {
      await channelsApi.removeParticipant(channelId, participant.identity_id)
      setReloadToken((value) => value + 1)
      onChanged?.()
    } catch (error) {
      toast.error(error?.message || t('channels.work.removeFailed'))
    } finally {
      setBusy('')
    }
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-3xl space-y-6 p-5">
          {!canManage ? (
            <div className="rounded-md bg-surface-2/70 px-3 py-2 text-[12px] text-muted-foreground">
              {t('chat.support.readOnly')}
            </div>
          ) : null}

          <section>
            <h3 className="mb-3 text-[13px] font-semibold text-foreground">
              {t('channels.settingsBasic')}
            </h3>
            <div className="space-y-3">
              <div>
                <span className="block text-[12px] text-muted-foreground">
                  {t('channels.iconPicker.title')}
                </span>
                <div className="mt-1">
                  <ChannelIconPicker
                    kind={kind}
                    value={info.icon}
                    color={info.iconColor}
                    disabled={!canManage}
                    onChange={(icon) => setField({ icon })}
                    onColorChange={(iconColor) => setField({ iconColor })}
                  />
                </div>
              </div>
              <div className="grid grid-cols-2 gap-x-4 gap-y-3">
                <label className="block text-[12px] text-muted-foreground">
                  {t('channels.name')}
                  <Input
                    disabled={!canManage}
                    className="mt-1"
                    value={info.name}
                    onChange={(event) => setField({ name: event.target.value })}
                  />
                </label>
                <label className="block text-[12px] text-muted-foreground">
                  {t('channels.settingsTopic')}
                  <Input
                    disabled={!canManage}
                    className="mt-1"
                    value={info.topic}
                    onChange={(event) => setField({ topic: event.target.value })}
                  />
                </label>
              </div>
            </div>
          </section>

          <section className="border-t border-border/60 pt-5">
            <div className="mb-2 flex items-center justify-between">
              <h3 className="text-[12px] font-semibold text-foreground">
                {t('channels.work.participants')}
              </h3>
              <span className="text-[10px] text-muted-foreground">
                {participants.length}
              </span>
            </div>
            {participantsLoading && !participants.length ? (
              <div className="flex items-center gap-1.5 py-1 text-[11px] text-muted-foreground">
                <Loader2 className="h-3 w-3 animate-spin" />
                {t('channels.work.participantsLoading')}
              </div>
            ) : participantsError && !participants.length ? (
              <div className="rounded-md border border-destructive/20 bg-destructive/5 px-2 py-1.5 text-[11px] text-destructive">
                {participantsError}
              </div>
            ) : participants.length ? (
              <div className="space-y-1">
                {participants.map((participant) => {
                  const controls = participantControls({
                    canManage,
                    participant,
                    currentIdentityId: identityId,
                  })
                  return (
                    <div
                      key={participant.identity_id}
                      className="flex items-center gap-2 rounded-md px-1 py-1 hover:bg-surface-2"
                    >
                      <span className="grid h-6 w-6 shrink-0 place-items-center rounded-full bg-surface-2 text-[10px] font-semibold text-muted-foreground">
                        {participantInitial(participant)}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-[12px] text-foreground">
                          {participant.display_name}
                          {participant.identity_id === identityId ? (
                            <span className="ml-1 text-[10px] text-muted-foreground">
                              ({t('channels.work.you')})
                            </span>
                          ) : null}
                        </div>
                        <div className="text-[10px] text-muted-foreground">
                          {t(participantRoleKey(participant.role))}
                        </div>
                      </div>
                      {controls.canRemove ? (
                        <Button
                          variant="ghost"
                          size="icon-sm"
                          title={t('channels.work.remove')}
                          disabled={Boolean(busy)}
                          onClick={() => void removeMember(participant)}
                        >
                          {busy === `remove:${participant.identity_id}` ? (
                            <Loader2 className="h-3.5 w-3.5 animate-spin" />
                          ) : (
                            <Trash2 className="h-3.5 w-3.5" />
                          )}
                        </Button>
                      ) : null}
                    </div>
                  )
                })}
              </div>
            ) : (
              <p className="text-[11px] text-muted-foreground">
                {t('channels.work.participantsEmpty')}
              </p>
            )}
            {canManage ? (
              <div className="mt-3 space-y-1.5">
                <select
                  value={selectedCandidate}
                  disabled={!candidates.length || busy === 'add'}
                  onChange={(event) => setSelectedCandidate(event.target.value)}
                  className="h-8 w-full rounded-md border border-input bg-background px-2 text-[12px] text-foreground outline-none focus:border-primary disabled:opacity-60"
                >
                  <option value="">
                    {candidates.length
                      ? t('channels.work.selectMember')
                      : t('channels.work.noCandidates')}
                  </option>
                  {candidates.map((candidate) => (
                    <option key={candidate.id} value={candidate.id}>
                      {candidate.display_name}
                    </option>
                  ))}
                </select>
                <Button
                  size="sm"
                  variant="secondary"
                  className="w-full"
                  disabled={!selectedCandidate || busy === 'add'}
                  onClick={() => void addMember()}
                >
                  {busy === 'add' ? (
                    <Loader2 className="mr-1 h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Plus className="mr-1 h-3.5 w-3.5" />
                  )}
                  {t('channels.work.add')}
                </Button>
              </div>
            ) : null}
          </section>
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
            <Button size="sm" onClick={saveInfo} disabled={saving}>
              {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
              {t('channels.save')}
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  )
}

export default ChannelSettingsPanel
