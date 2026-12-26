import { useEffect, useMemo, useRef, useState } from 'react'
import {
  Archive,
  Clock,
  History,
  Loader2,
  Play,
  RefreshCw,
  Send,
  Target,
  AlertTriangle,
  Pause,
  Square,
  RotateCcw,
} from 'lucide-react'
import { Button } from '../ui/button'
import { Input, Textarea } from '../ui/input'
import { useI18n } from '../../lib/i18n'
import * as channelsApi from '../../lib/channels/api'
import {
  canEditWorkSettings,
  createWorkbenchActions,
  executionRecordsView,
  normalizeExecutionStatus,
  validateThinkingInterval,
  workControlButtons,
} from '../../lib/channels/workbench'
import { toast } from '../Toast'
import { cn } from '../../lib/utils'

function formatTime(value) {
  if (!value) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return String(value)
  return date.toLocaleString()
}

function workStatusKey(status) {
  if (status === 'active') return 'channels.work.statusActive'
  if (status === 'paused') return 'channels.work.statusPaused'
  return 'channels.work.statusStopped'
}

function workStatusClass(status) {
  if (status === 'active') return 'bg-success/15 text-success'
  if (status === 'paused') return 'bg-warning/15 text-warning'
  return 'bg-surface-2 text-muted-foreground'
}

function executionStatusKey(status) {
  switch (status) {
    case 'running':
      return 'channels.work.statusRunning'
    case 'succeeded':
      return 'channels.work.statusSucceeded'
    case 'failed':
      return 'channels.work.statusFailed'
    case 'aborted':
      return 'channels.work.statusAborted'
    case 'interrupted':
      return 'channels.work.statusInterrupted'
    default:
      return 'channels.work.statusFailed'
  }
}

function executionStatusClass(status) {
  const normalized = normalizeExecutionStatus(status)
  if (normalized === 'running') return 'bg-primary/10 text-primary-text'
  if (normalized === 'succeeded') return 'bg-success/15 text-success'
  if (normalized === 'failed') return 'bg-danger/15 text-danger'
  if (normalized === 'aborted' || normalized === 'interrupted') {
    return 'bg-warning/15 text-warning'
  }
  return 'bg-surface-2 text-muted-foreground'
}

function controlIcon(action) {
  if (action === 'start') return <Play className="h-3.5 w-3.5" />
  if (action === 'pause') return <Pause className="h-3.5 w-3.5" />
  if (action === 'resume') return <RotateCcw className="h-3.5 w-3.5" />
  if (action === 'stop') return <Square className="h-3.5 w-3.5" />
  return null
}

function WorkMessageList({ messages }) {
  const { t } = useI18n()
  if (!messages) {
    return (
      <div className="flex flex-1 items-center justify-center text-xs text-muted-foreground">
        <Loader2 className="mr-2 h-3.5 w-3.5 animate-spin" />
        {t('channels.loading')}
      </div>
    )
  }
  if (!messages.length) {
    return (
      <div className="flex flex-1 items-center justify-center text-xs text-muted-foreground">
        {t('channels.noMessages')}
      </div>
    )
  }
  return (
    <div className="flex flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
      {messages.map((message) => (
        <div key={message.id} className="flex gap-3">
          <div className="mt-1 grid h-7 w-7 shrink-0 place-items-center rounded-full bg-surface-2 text-[11px] font-medium text-muted-foreground">
            {(message.sender_name || '?').slice(0, 1).toUpperCase()}
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <span className="text-[13px] font-medium text-foreground">
                {message.sender_name || message.sender_id}
              </span>
              <span className="text-[11px] text-muted-foreground">
                {formatTime(message.created_at)}
              </span>
            </div>
            <p className="mt-0.5 whitespace-pre-wrap break-words text-[13px] leading-relaxed text-foreground">
              {message.content}
            </p>
          </div>
        </div>
      ))}
    </div>
  )
}

function WorkComposer({ onSend }) {
  const { t } = useI18n()
  const [value, setValue] = useState('')
  const [busy, setBusy] = useState(false)

  async function submit() {
    const content = value.trim()
    if (!content || busy) return
    setBusy(true)
    try {
      await onSend(content)
      setValue('')
    } catch (error) {
      toast.error(error?.message || t('channels.work.controlFailed'))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="border-t border-border p-3">
      <div className="flex items-end gap-2">
        <Textarea
          rows={1}
          value={value}
          placeholder={t('channels.composerPlaceholder')}
          onChange={(event) => setValue(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.shiftKey) {
              event.preventDefault()
              void submit()
            }
          }}
          className="max-h-32 min-h-8 resize-y"
        />
        <Button size="icon-lg" disabled={busy || !value.trim()} onClick={submit}>
          <Send />
        </Button>
      </div>
    </div>
  )
}

export function WorkTimeline({ channelId, store }) {
  const messages = store.messagesFor(`ch:${channelId}`)
  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col">
      <WorkMessageList messages={messages} />
      <WorkComposer onSend={(content) => store.sendMessage({ channelId, content })} />
    </div>
  )
}

export function WorkbenchView({
  channelId,
  canManage,
  state,
  store,
  onOpenThread,
}) {
  const { t } = useI18n()
  const channelIdRef = useRef(channelId)
  channelIdRef.current = channelId
  const lastSeqRef = useRef(0)

  const [snapshot, setSnapshot] = useState(null)
  const [snapshotError, setSnapshotError] = useState('')
  const [loadingSnapshot, setLoadingSnapshot] = useState(true)
  const [includeArchived, setIncludeArchived] = useState(false)
  const [editing, setEditing] = useState(false)
  const [goalDraft, setGoalDraft] = useState('')
  const [rulesDraft, setRulesDraft] = useState('')
  const [savingRequirements, setSavingRequirements] = useState(false)
  const [intervalDraft, setIntervalDraft] = useState('')
  const [intervalError, setIntervalError] = useState('')
  const [intervalSaving, setIntervalSaving] = useState(false)
  const [controlBusy, setControlBusy] = useState('')

  const actions = useMemo(() => {
    const targetChannelId = channelId
    return createWorkbenchActions({
      api: channelsApi,
      store,
      channelId,
      canManage,
      onSnapshot: (next) => {
        if (channelIdRef.current !== targetChannelId) return
        setSnapshot(next)
        setSnapshotError('')
        setLoadingSnapshot(false)
      },
      onError: () => {},
    })
  }, [channelId, store, canManage])

  const updateSeq = state.workStateUpdates?.get(channelId)?.seq ?? 0

  useEffect(() => {
    lastSeqRef.current = updateSeq
    setLoadingSnapshot(true)
    setSnapshot(null)
    setSnapshotError('')
    setEditing(false)
    setIncludeArchived(false)
    setIntervalError('')
    void actions.loadSnapshot().catch((error) => {
      if (channelIdRef.current !== channelId) return
      setLoadingSnapshot(false)
      setSnapshotError(error?.message || t('channels.work.loadFailed'))
    })
    // updateSeq is only read to anchor the initial event cursor.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [channelId, actions])

  useEffect(() => {
    if (updateSeq === lastSeqRef.current) return
    lastSeqRef.current = updateSeq
    if (!updateSeq) return
    void actions.loadSnapshot().catch(() => {})
  }, [updateSeq, actions])

  useEffect(() => {
    if (!snapshot) return
    setIntervalDraft(String(snapshot.thinking_interval_secs ?? ''))
  }, [snapshot?.thinking_interval_secs])

  useEffect(() => {
    if (!includeArchived) return
    void store.loadThreads(channelId, { includeArchived: true }).catch(() => {})
  }, [includeArchived, channelId, store])

  const records = useMemo(
    () =>
      executionRecordsView({
        threads: store.channelThreads(channelId, { includeArchived }),
        currentExecution: snapshot?.current_execution || null,
        includeArchived,
      }),
    [store, channelId, includeArchived, snapshot?.current_execution, state.threads],
  )
  const controlButtons = workControlButtons({ snapshot, canManage })
  const editable = canEditWorkSettings(snapshot, canManage)
  const currentExecution = snapshot?.current_execution || null

  async function runControl(action) {
    if (!canManage || controlBusy) return
    setControlBusy(action)
    try {
      await actions[action]()
    } catch (error) {
      toast.error(error?.message || t('channels.work.controlFailed'))
    } finally {
      setControlBusy('')
    }
  }

  function beginEdit() {
    if (!editable) return
    setGoalDraft(snapshot?.goal || '')
    setRulesDraft((snapshot?.rules || []).join('\n'))
    setEditing(true)
  }

  async function submitRequirements(event) {
    event?.preventDefault()
    if (!editable || !snapshot || savingRequirements) return
    setSavingRequirements(true)
    try {
      const rules = rulesDraft
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean)
      await actions.saveRequirements({
        goal: goalDraft.trim(),
        rules,
        revision: snapshot.revision,
      })
      setEditing(false)
    } catch (error) {
      if (error?.status === 409 || error?.code === 'revision_conflict') {
        toast.error(t('channels.work.revisionConflict'))
      } else {
        toast.error(error?.message || t('channels.work.saveFailed'))
      }
    } finally {
      setSavingRequirements(false)
    }
  }

  async function submitInterval(event) {
    event?.preventDefault()
    if (!canManage || !snapshot || intervalSaving) return
    const value = validateThinkingInterval(intervalDraft)
    if (value === null) {
      setIntervalError(t('channels.work.intervalInvalid'))
      return
    }
    setIntervalSaving(true)
    setIntervalError('')
    try {
      await actions.saveInterval(value)
      await actions.loadSnapshot().catch(() => {})
      toast.success(t('channels.work.intervalSaved'))
    } catch (error) {
      const message = error?.message || t('channels.work.intervalSaveFailed')
      setIntervalError(message)
      toast.error(message)
    } finally {
      setIntervalSaving(false)
    }
  }

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-background">
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-3xl space-y-6 p-5">
          <section>
        {loadingSnapshot && !snapshot ? (
          <div className="flex items-center gap-2 text-[12px] text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
            {t('channels.work.loading')}
          </div>
        ) : snapshotError && !snapshot ? (
          <div className="flex flex-wrap items-center gap-2 rounded-md border border-destructive/20 bg-destructive/5 px-3 py-2 text-[12px] text-destructive">
            <AlertTriangle className="h-4 w-4" />
            <span>{snapshotError}</span>
            <Button
              size="sm"
              variant="secondary"
              className="ml-auto"
              onClick={() => {
                setLoadingSnapshot(true)
                setSnapshotError('')
                void actions.loadSnapshot().catch((error) => {
                  setLoadingSnapshot(false)
                  setSnapshotError(error?.message || t('channels.work.loadFailed'))
                })
              }}
            >
              <RefreshCw className="mr-1 h-3 w-3" />
              {t('channels.work.retry')}
            </Button>
          </div>
        ) : snapshot ? (
          <div className="space-y-3">
            <div className="flex flex-wrap items-start gap-2">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span
                    className={cn(
                      'rounded-sm px-1.5 py-0.5 text-[10px]',
                      workStatusClass(snapshot.status),
                    )}
                  >
                    {t(workStatusKey(snapshot.status))}
                  </span>
                  <span className="inline-flex items-center gap-1 text-[11px] font-medium text-muted-foreground">
                    <Target className="h-3.5 w-3.5" />
                    {t('channels.work.goal')}
                  </span>
                </div>
                {snapshot.goal ? (
                  <p className="mt-1 whitespace-pre-wrap break-words text-[13px] text-foreground">
                    {snapshot.goal}
                  </p>
                ) : (
                  <div className="mt-1">
                    <p className="text-[13px] text-foreground">{t('channels.work.noGoal')}</p>
                    <p className="text-[11px] text-muted-foreground">
                      {t('channels.work.noGoalHint')}
                    </p>
                  </div>
                )}
              </div>
              {editable ? (
                <div className="flex shrink-0 items-center gap-1">
                  <Button size="sm" variant="secondary" onClick={beginEdit}>
                    {t('channels.work.editGoalRules')}
                  </Button>
                </div>
              ) : null}
            </div>

            {snapshot.status === 'paused' ? (
              <div className="rounded-md border border-warning/20 bg-warning/10 px-2.5 py-1.5 text-[11px] text-warning">
                {t('channels.work.pausedHint')}
              </div>
            ) : null}

            {editing ? (
              <form
                className="space-y-2 rounded-md border border-border bg-card p-3"
                onSubmit={submitRequirements}
              >
                <label className="block text-[11px] text-muted-foreground">
                  {t('channels.work.goal')}
                  <Textarea
                    className="mt-1 min-h-[64px]"
                    value={goalDraft}
                    placeholder={t('channels.work.goalPlaceholder')}
                    onChange={(event) => setGoalDraft(event.target.value)}
                  />
                </label>
                <label className="block text-[11px] text-muted-foreground">
                  {t('channels.work.rules')}
                  <Textarea
                    className="mt-1 min-h-[64px]"
                    value={rulesDraft}
                    placeholder={t('channels.work.rulesPlaceholder')}
                    onChange={(event) => setRulesDraft(event.target.value)}
                  />
                </label>
                <div className="flex justify-end gap-2">
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    onClick={() => setEditing(false)}
                    disabled={savingRequirements}
                  >
                    {t('channels.work.cancel')}
                  </Button>
                  <Button type="submit" size="sm" disabled={savingRequirements}>
                    {savingRequirements
                      ? t('channels.work.saving')
                      : t('channels.work.save')}
                  </Button>
                </div>
              </form>
            ) : (
              <div className="grid gap-3">
                <div>
                  <div className="text-[11px] font-medium text-muted-foreground">
                    {t('channels.work.rules')}
                  </div>
                  {snapshot.rules.length ? (
                    <ul className="mt-1 list-disc space-y-0.5 pl-4 text-[12px] text-foreground">
                      {snapshot.rules.map((rule, index) => (
                        <li key={`${index}-${rule}`} className="break-words">
                          {rule}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="mt-1 text-[11px] text-muted-foreground">
                      {t('channels.work.noRules')}
                    </p>
                  )}
                </div>
                <div>
                  <div className="text-[11px] font-medium text-muted-foreground">
                    {t('channels.work.plan')}
                  </div>
                  {snapshot.plan.length ? (
                    <ul className="mt-1 list-disc space-y-0.5 pl-4 text-[12px] text-foreground">
                      {snapshot.plan.map((item, index) => (
                        <li key={`${index}-${item}`} className="break-words">
                          {item}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="mt-1 text-[11px] text-muted-foreground">
                      {t('channels.work.noPlan')}
                    </p>
                  )}
                </div>
              </div>
            )}

            <div className="flex flex-wrap items-start gap-4">
              <div>
                <div className="flex items-center gap-1 text-[11px] text-muted-foreground">
                  <Clock className="h-3 w-3" />
                  {t('channels.work.nextThink')}
                </div>
                <div className="mt-0.5 text-[12px] text-foreground">
                  {snapshot.next_think_at
                    ? formatTime(snapshot.next_think_at)
                    : t('channels.work.nextThinkNever')}
                </div>
              </div>
              <div>
                <div className="text-[11px] text-muted-foreground">
                  {t('channels.work.interval')}
                </div>
                {canManage ? (
                  <form className="mt-0.5 flex items-center gap-1.5" onSubmit={submitInterval}>
                    <Input
                      type="number"
                      min={5}
                      max={86400}
                      step={1}
                      className="h-7 w-24"
                      value={intervalDraft}
                      onChange={(event) => {
                        setIntervalDraft(event.target.value)
                        if (intervalError) setIntervalError('')
                      }}
                    />
                    <Button type="submit" size="sm" variant="secondary" disabled={intervalSaving}>
                      {intervalSaving ? (
                        <Loader2 className="h-3 w-3 animate-spin" />
                      ) : (
                        t('channels.work.intervalSave')
                      )}
                    </Button>
                  </form>
                ) : (
                  <div className="mt-0.5 text-[12px] text-foreground">
                    {snapshot.thinking_interval_secs}s
                  </div>
                )}
                {canManage ? (
                  <div className="mt-0.5 text-[10px] text-muted-foreground">
                    {t('channels.work.intervalHint')}
                  </div>
                ) : null}
                {intervalError ? (
                  <div className="mt-0.5 text-[11px] text-destructive">{intervalError}</div>
                ) : null}
              </div>
            </div>

            {canManage && controlButtons.length ? (
              <div className="flex flex-wrap items-center gap-1.5">
                {controlButtons.map((button) => (
                  <Button
                    key={button.action}
                    size="sm"
                    variant="secondary"
                    disabled={button.disabled || Boolean(controlBusy)}
                    onClick={() => void runControl(button.action)}
                  >
                    {controlBusy === button.action ? (
                      <Loader2 className="mr-1 h-3 w-3 animate-spin" />
                    ) : (
                      <span className="mr-1">{controlIcon(button.action)}</span>
                    )}
                    {t(button.labelKey)}
                  </Button>
                ))}
              </div>
            ) : null}

            {currentExecution ? (
              <div className="flex flex-wrap items-center gap-2 rounded-md border border-primary/20 bg-primary-soft px-3 py-2 text-[12px]">
                <Loader2 className="h-3.5 w-3.5 animate-spin text-primary-text" />
                <span className="font-medium text-foreground">
                  {t('channels.work.currentExecution')}
                </span>
                <span className="rounded-sm bg-card px-1.5 py-0.5 text-[10px] text-primary-text">
                  {t('channels.work.statusRunning')}
                </span>
                {currentExecution.run_id ? (
                  <span className="truncate font-mono text-[10px] text-muted-foreground">
                    {currentExecution.run_id}
                  </span>
                ) : null}
                <span className="ml-auto flex items-center gap-1">
                  {currentExecution.thread_id ? (
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => onOpenThread?.(currentExecution.thread_id)}
                    >
                      {t('channels.work.openExecution')}
                    </Button>
                  ) : null}
                  {canManage ? (
                    <Button
                      size="sm"
                      variant="secondary"
                      disabled={controlBusy === 'stop'}
                      onClick={() => void runControl('stop')}
                    >
                      {t('channels.work.stop')}
                    </Button>
                  ) : null}
                </span>
              </div>
            ) : null}
          </div>
        ) : null}
          </section>

          <section className="border-t border-border/60 pt-5">
            <div className="mb-2 flex items-center justify-between gap-2">
              <h3 className="flex items-center gap-1.5 text-[12px] font-semibold text-foreground">
                <History className="h-3.5 w-3.5 text-muted-foreground" />
                {t('channels.work.executionRecords')}
              </h3>
              <label className="flex items-center gap-1 text-[10px] text-muted-foreground">
                <input
                  type="checkbox"
                  checked={includeArchived}
                  onChange={(event) => setIncludeArchived(event.target.checked)}
                />
                {t('channels.work.includeArchived')}
              </label>
            </div>
            {records.length ? (
              <div className="space-y-1.5">
                {records.map((record) => (
                  <button
                    key={record.thread_id}
                    type="button"
                    onClick={() => onOpenThread?.(record.thread_id)}
                    className={cn(
                      'w-full rounded-md border p-2 text-left transition-colors hover:bg-surface-2',
                      record.pinned
                        ? 'border-primary/40 bg-primary-soft'
                        : 'border-border bg-card',
                    )}
                  >
                    <div className="flex items-center gap-1.5">
                      <span
                        className={cn(
                          'shrink-0 rounded-sm px-1.5 py-0.5 text-[10px]',
                          executionStatusClass(record.status),
                        )}
                      >
                        {t(executionStatusKey(record.status))}
                      </span>
                      {record.pinned ? (
                        <span className="shrink-0 rounded-sm bg-card px-1.5 py-0.5 text-[10px] text-primary-text">
                          {t('channels.work.pinned')}
                        </span>
                      ) : null}
                      {record.archived ? (
                        <span className="ml-auto inline-flex items-center gap-0.5 text-[10px] text-muted-foreground">
                          <Archive className="h-3 w-3" />
                          {t('channels.work.archived')}
                        </span>
                      ) : null}
                    </div>
                    <div className="mt-1 truncate text-[12px] font-medium text-foreground">
                      {record.directive || record.name || record.run_id || record.thread_id}
                    </div>
                    {record.summary ? (
                      <div className="mt-0.5 line-clamp-2 break-words text-[11px] text-muted-foreground">
                        {record.summary}
                      </div>
                    ) : null}
                    <div className="mt-1 text-[10px] text-muted-foreground">
                      {formatTime(record.started_at || record.updated_at)}
                    </div>
                  </button>
                ))}
              </div>
            ) : (
              <div className="rounded-md border border-dashed border-border px-3 py-4 text-center">
                <p className="text-[11px] text-muted-foreground">
                  {t('channels.work.noExecutionRecords')}
                </p>
                <p className="mt-0.5 text-[10px] text-muted-foreground">
                  {t('channels.work.noExecutionRecordsHint')}
                </p>
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  )
}

export default WorkbenchView
