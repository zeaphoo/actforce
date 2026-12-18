import { useEffect, useMemo, useRef, useState } from 'react'
import {
  Archive,
  ArchiveRestore,
  ChevronLeft,
  Loader2,
  Lock,
  MessageSquarePlus,
  PanelLeft,
  PanelLeftOpen,
  Plus,
  Send,
  Settings,
  Unlock,
} from 'lucide-react'
import { Button } from '../ui/button'
import { Input, Textarea } from '../ui/input'
import { Modal } from '../ui/modal'
import { getStoredIdentity } from '../../lib/auth'
import { useChannelsStore } from '../../lib/channels/useChannels'
import * as supportApi from '../../lib/support'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'
import { ChannelIcon } from './ChannelIcon'
import { ChannelSettingsDialog } from './ChannelSettingsDialog'
import { toast } from '../Toast'

function formatTime(value) {
  if (!value) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleString()
}

function threadNameFrom(message) {
  const text = String(message?.content || '').trim().replace(/\s+/g, ' ')
  return text ? text.slice(0, 40) : undefined
}

function MessageList({ messages, canOpenThread, onOpenThread }) {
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
        <div key={message.id} className="group flex gap-3">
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
              {message.edited_at ? (
                <span className="text-[10px] text-muted-foreground">(edited)</span>
              ) : null}
              {canOpenThread && !message.thread_id ? (
                <button
                  type="button"
                  onClick={() => onOpenThread(message)}
                  className="ml-auto hidden items-center gap-1 rounded-sm px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-surface-2 hover:text-foreground group-hover:flex"
                >
                  <MessageSquarePlus className="h-3 w-3" />
                  {t('channels.openThread')}
                </button>
              ) : null}
            </div>
            <p className="mt-0.5 whitespace-pre-wrap break-words text-[13px] leading-relaxed text-foreground">
              {message.content}
            </p>
            {message.attachments?.length ? (
              <ul className="mt-1 space-y-0.5">
                {message.attachments.map((attachment, index) => (
                  <li key={`${message.id}-att-${index}`}>
                    <a
                      href={attachment.url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="text-[12px] text-primary-text hover:underline"
                    >
                      {attachment.filename || attachment.url}
                    </a>
                  </li>
                ))}
              </ul>
            ) : null}
          </div>
        </div>
      ))}
    </div>
  )
}

function Composer({ disabled, placeholder, onSend }) {
  const { t } = useI18n()
  const [value, setValue] = useState('')
  const [busy, setBusy] = useState(false)
  const ref = useRef(null)

  async function submit() {
    const content = value.trim()
    if (!content || busy) return
    setBusy(true)
    try {
      await onSend(content)
      setValue('')
      ref.current?.focus()
    } catch (error) {
      toast.error(error.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="border-t border-border p-3">
      <div className="flex items-end gap-2">
        <Textarea
          ref={ref}
          rows={1}
          value={value}
          disabled={disabled}
          placeholder={placeholder || t('channels.composerPlaceholder')}
          onChange={(event) => setValue(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.shiftKey) {
              event.preventDefault()
              void submit()
            }
          }}
          className="max-h-32 min-h-8 resize-y"
        />
        <Button size="icon-lg" disabled={disabled || busy || !value.trim()} onClick={submit}>
          <Send />
        </Button>
      </div>
    </div>
  )
}

function ThreadCard({ thread, unread = 0, onOpen }) {
  return (
    <button
      type="button"
      onClick={() => onOpen(thread)}
      className="w-full rounded-md border border-border bg-card p-3 text-left hover:bg-surface-2"
    >
      <div className="flex items-center gap-2">
        <span className="truncate text-[13px] font-medium text-foreground">
          {thread.name || thread.id}
        </span>
        {thread.is_private ? <Lock className="h-3.5 w-3.5 text-muted-foreground" /> : null}
        {thread.archived ? <Archive className="h-3.5 w-3.5 text-muted-foreground" /> : null}
        {unread ? (
          <span className="ml-auto grid h-[18px] min-w-[18px] place-items-center rounded-full bg-primary px-1 text-[11px] font-semibold leading-none text-primary-foreground">
            {unread > 99 ? '99+' : unread}
          </span>
        ) : (
          <span className="ml-auto text-[11px] text-muted-foreground">
            {thread.message_count || 0}
          </span>
        )}
      </div>
      <div className="mt-1 text-[11px] text-muted-foreground">{formatTime(thread.updated_at)}</div>
    </button>
  )
}

function CaseCard({ entry, unread = 0, onOpen }) {
  const { t } = useI18n()
  const closed = entry.status === 'closed'
  return (
    <button
      type="button"
      onClick={onOpen}
      className="w-full rounded-md border border-border bg-card p-3 text-left hover:bg-surface-2"
    >
      <div className="flex items-center gap-2">
        <span
          className={cn(
            'h-1.5 w-1.5 shrink-0 rounded-full',
            closed ? 'bg-muted-foreground/40' : 'bg-success',
          )}
        />
        <span className="truncate text-[13px] font-medium text-foreground">
          {entry.subject || entry.contact_name || entry.thread_id}
        </span>
        <span className="ml-auto shrink-0 text-[11px] text-muted-foreground">
          {closed ? t('chat.support.statusClosed') : t('chat.support.statusOpen')}
        </span>
        {unread ? (
          <span className="grid h-[18px] min-w-[18px] place-items-center rounded-full bg-primary px-1 text-[11px] font-semibold leading-none text-primary-foreground">
            {unread > 99 ? '99+' : unread}
          </span>
        ) : null}
      </div>
      <div className="mt-1 flex items-center gap-2 text-[11px] text-muted-foreground">
        <span className="truncate">{entry.contact_name || entry.contact_email || ''}</span>
        <span className="ml-auto shrink-0">{formatTime(entry.last_activity_at)}</span>
      </div>
    </button>
  )
}

export function ChannelView({
  channelId,
  threadId,
  collapsed,
  onToggleSidebar,
  onOpenThread,
  onCloseThread,
}) {
  const { t } = useI18n()
  const [state, store] = useChannelsStore()
  const [createThreadOpen, setCreateThreadOpen] = useState(false)
  const [threadName, setThreadName] = useState('')
  const [cases, setCases] = useState(null)
  const [activeCase, setActiveCase] = useState(null)
  const [caseStatus, setCaseStatus] = useState('open')
  const [caseRefresh, setCaseRefresh] = useState(0)
  const [caseForm, setCaseForm] = useState({ subject: '', email: '', name: '' })
  const [noteMode, setNoteMode] = useState(false)
  const [settingsOpen, setSettingsOpen] = useState(false)

  const channel = channelId ? store.findChannel(channelId) : null
  const kinds = Array.isArray(state.kinds) ? state.kinds : []
  const kindInfo = channel ? kinds.find((entry) => entry.kind === channel.kind) : null
  const capabilities = kindInfo?.capabilities
  const presentation = capabilities?.presentation || 'timeline'
  const channelPolicy = capabilities?.channel_messages || 'allowed'
  const threadPolicies = capabilities?.threads || []

  const isSupport = channel?.kind === 'support'
  const thread = threadId ? store.findThread(threadId) : null
  const currentCase = isSupport && threadId
    ? activeCase?.thread_id === threadId
      ? activeCase
      : cases?.find((entry) => entry.thread_id === threadId) || null
    : null
  const threads = channel ? store.channelThreads(channel.id) : []
  const timeline = channel ? store.messagesFor(`ch:${channel.id}`) : null
  const threadMessages = threadId ? store.messagesFor(`th:${threadId}`) : null

  const identityId = useMemo(() => getStoredIdentity(), [])
  const canManageThread = Boolean(
    thread &&
      (thread.owner_identity_id === identityId || channel?.owner_identity_id === identityId),
  )

  useEffect(() => {
    if (!channelId) return undefined
    let cancelled = false
    // Load the messages first: marking read with an empty list would advance the
    // cursor past content the user has not actually seen.
    void (async () => {
      if (presentation === 'timeline') await store.ensureScope({ channelId })
      if (threadId) await store.ensureScope({ channelId, threadId, support: isSupport })
      if (cancelled) return
      store.setActiveScope(threadId ? `th:${threadId}` : `ch:${channelId}`)
    })()
    return () => {
      cancelled = true
      store.setActiveScope(null)
    }
  }, [channelId, threadId, presentation, isSupport, store])

  useEffect(() => {
    if (state.error) toast.error(state.error)
  }, [state.error])

  useEffect(() => {
    if (!isSupport || !channelId) return undefined
    let cancelled = false
    void (async () => {
      try {
        const list = await supportApi.listCases(channelId, {
          status: caseStatus === 'all' ? undefined : caseStatus,
          limit: 100,
        })
        if (!cancelled) setCases(Array.isArray(list) ? list : [])
      } catch (error) {
        if (!cancelled) {
          setCases([])
          toast.error(error.message)
        }
      }
    })()
    return () => {
      cancelled = true
    }
  }, [isSupport, channelId, caseStatus, caseRefresh, state.unread])

  // A closed ticket may be outside the current status filter; fetch it so the
  // panel always knows the ticket state and never falls back to the generic
  // thread composer (which the backend rejects for support threads).
  useEffect(() => {
    if (!isSupport || !threadId) {
      setActiveCase(null)
      return undefined
    }
    let cancelled = false
    void supportApi
      .getCase(threadId)
      .then((entry) => {
        if (!cancelled) setActiveCase(entry)
      })
      .catch(() => {
        if (!cancelled) setActiveCase(null)
      })
    return () => {
      cancelled = true
    }
  }, [isSupport, threadId, caseRefresh])

  // Support tickets are threads too; load them so the thread panel can render.
  useEffect(() => {
    if (!isSupport || !channelId) return
    if (store.channelThreads(channelId).length) return
    void store.loadThreads(channelId).catch(() => {})
  }, [isSupport, channelId, store])

  async function openThreadFromMessage(message) {
    if (!channel) return
    try {
      const created = await store.createThreadFromMessage(channel.id, message.id, {
        name: threadNameFrom(message),
      })
      onOpenThread(created.id)
    } catch (error) {
      if (error.code === 'thread_exists') {
        const existing = store
          .channelThreads(channel.id, { includeArchived: true })
          .find((entry) => entry.root_message_id === message.id)
        if (existing) onOpenThread(existing.id)
        return
      }
      toast.error(error.message)
    }
  }

  async function createThread(event) {
    event.preventDefault()
    if (!channel) return
    try {
      const created = await store.createThread(channel.id, {
        name: threadName.trim() || undefined,
      })
      setCreateThreadOpen(false)
      setThreadName('')
      onOpenThread(created.id)
    } catch (error) {
      toast.error(error.message)
    }
  }

  async function createSupportCase(event) {
    event.preventDefault()
    if (!channel) return
    const subject = caseForm.subject.trim()
    const email = caseForm.email.trim()
    try {
      const created = await supportApi.createCase(channel.id, {
        subject: subject || undefined,
        contact_external_key: email ? `email:${email.toLowerCase()}` : undefined,
        contact_email: email || undefined,
        contact_name: caseForm.name.trim() || undefined,
      })
      await store.loadThreads(channel.id)
      setCreateThreadOpen(false)
      setCaseForm({ subject: '', email: '', name: '' })
      setCaseRefresh((value) => value + 1)
      onOpenThread(created.thread_id)
    } catch (error) {
      toast.error(error.message)
    }
  }

  async function changeCaseStatus(status) {
    if (!thread) return
    try {
      await supportApi.updateCase(thread.id, { status })
      setCaseRefresh((value) => value + 1)
    } catch (error) {
      toast.error(error.message)
    }
  }

  async function sendSupport(content) {
    if (!thread) return
    try {
      await store.sendMessage({
        channelId: channel.id,
        threadId: thread.id,
        content,
        support: true,
        note: noteMode,
      })
      setCaseRefresh((value) => value + 1)
    } catch (error) {
      toast.error(error.message)
    }
  }

  async function toggleThread(patch) {
    if (!thread) return
    try {
      await store.updateThread(thread.id, patch)
    } catch (error) {
      toast.error(error.message)
    }
  }

  if (!channel) {
    return (
      <div className="flex flex-1 items-center justify-center text-xs text-muted-foreground">
        {state.loading ? <Loader2 className="mr-2 h-4 w-4 animate-spin" /> : null}
      </div>
    )
  }

  return (
    <div className="flex h-full min-h-0 w-full">
      <section
        className={cn(
          'flex min-w-0 flex-1 flex-col',
          threadId ? 'max-[899px]:hidden' : null,
        )}
      >
        <header className="flex h-pageheader shrink-0 items-center gap-2 border-b border-border px-4">
          <button
            type="button"
            onClick={onToggleSidebar}
            title={collapsed ? t('chat.expand') : t('chat.collapse')}
            aria-label={collapsed ? t('chat.expand') : t('chat.collapse')}
            className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground min-[900px]:hidden"
          >
            {collapsed ? <PanelLeftOpen className="h-4 w-4" /> : <PanelLeft className="h-4 w-4" />}
          </button>
          <ChannelIcon
            kind={channel.kind}
            icon={channel.icon}
            color={channel.icon_color}
            size="md"
          />
          <span className="text-[14px] font-medium tracking-[-0.01em] text-foreground">
            {channel.name || channel.id}
          </span>
          {channel.topic ? (
            <span className="truncate text-[12px] text-muted-foreground">{channel.topic}</span>
          ) : null}
          <span className="ml-auto flex items-center gap-1">
            {threadPolicies.includes('posts') ? (
              <Button size="sm" variant="secondary" onClick={() => setCreateThreadOpen(true)}>
                <Plus />
                {isSupport ? t('chat.support.newTicket') : t('channels.newThread')}
              </Button>
            ) : null}
            {channel.owner_identity_id === identityId ? (
              <Button
                variant="ghost"
                size="icon-sm"
                title={t('chat.support.settings')}
                onClick={() => setSettingsOpen(true)}
              >
                <Settings />
              </Button>
            ) : null}
            <span className="rounded-sm bg-surface-2 px-1.5 py-0.5 text-[10px] uppercase text-muted-foreground">
              {isSupport ? 'support' : channel.kind}
            </span>
          </span>
        </header>

        {presentation === 'timeline' ? (
          <>
            <MessageList
              messages={timeline}
              canOpenThread={!threadId && threadPolicies.includes('public')}
              onOpenThread={openThreadFromMessage}
            />
            {channelPolicy === 'allowed' ? (
              <Composer
                onSend={(content) => store.sendMessage({ channelId: channel.id, content })}
              />
            ) : (
              <div className="border-t border-border p-3 text-[12px] text-muted-foreground">
                {t('channels.threadsOnlyHint')}
              </div>
            )}
          </>
        ) : null}

        {presentation === 'thread_list' && isSupport ? (
          <div className="flex flex-1 flex-col overflow-hidden">
            <div className="flex gap-1 px-3 pt-2">
              {['open', 'closed', 'all'].map((status) => (
                <button
                  key={status}
                  type="button"
                  onClick={() => setCaseStatus(status)}
                  className={cn(
                    'rounded-sm px-2 py-1 text-[11px]',
                    caseStatus === status
                      ? 'bg-surface-2 text-foreground'
                      : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
                  )}
                >
                  {t(`chat.support.status${status[0].toUpperCase()}${status.slice(1)}`)}
                </button>
              ))}
            </div>
            <div className="flex-1 space-y-2 overflow-y-auto p-4">
              {cases === null ? (
                <div className="flex items-center gap-2 text-[12px] text-muted-foreground">
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  {t('chat.support.loadingTickets')}
                </div>
              ) : cases.length ? (
                cases.map((entry) => (
                  <CaseCard
                    key={entry.thread_id}
                    entry={entry}
                    unread={state.unread.threads.get(entry.thread_id)?.count || 0}
                    onOpen={() => onOpenThread(entry.thread_id)}
                  />
                ))
              ) : (
                <p className="text-[12px] text-muted-foreground">{t('chat.support.noTickets')}</p>
              )}
            </div>
          </div>
        ) : null}

        {presentation === 'thread_list' && !isSupport ? (
          <div className="flex-1 space-y-2 overflow-y-auto p-4">
            {threads.map((entry) => (
              <ThreadCard
                key={entry.id}
                thread={entry}
                unread={state.unread.threads.get(entry.id)?.count || 0}
                onOpen={(next) => onOpenThread(next.id)}
              />
            ))}
            {!threads.length ? (
              <p className="text-[12px] text-muted-foreground">{t('channels.noThreads')}</p>
            ) : null}
          </div>
        ) : null}

        {presentation !== 'timeline' && presentation !== 'thread_list' ? (
          <div className="flex flex-1 items-center justify-center px-6 text-center text-[12px] text-muted-foreground">
            {t('channels.presentationSoon').replace('{kind}', presentation)}
          </div>
        ) : null}
      </section>

      {thread ? (
        <section className="flex w-96 shrink-0 flex-col border-l border-border bg-surface-1 max-[899px]:w-full">
          <header className="flex h-pageheader shrink-0 items-center gap-2 border-b border-border px-4">
            <Button
              variant="ghost"
              size="icon-sm"
              title={t('channels.back')}
              onClick={onCloseThread}
            >
              <ChevronLeft />
            </Button>
            <span className="truncate text-[13px] font-medium text-foreground">
              {currentCase?.subject || thread.name || thread.id}
            </span>
            {currentCase ? (
              <span
                className={cn(
                  'rounded-sm px-1.5 py-0.5 text-[10px]',
                  currentCase.status === 'closed'
                    ? 'bg-surface-2 text-muted-foreground'
                    : 'bg-success/15 text-success',
                )}
              >
                {currentCase.status === 'closed'
                  ? t('chat.support.statusClosed')
                  : t('chat.support.statusOpen')}
              </span>
            ) : null}
            {thread.locked ? <Lock className="h-3.5 w-3.5 text-muted-foreground" /> : null}
            {currentCase ? (
              <span className="ml-auto flex items-center gap-1">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => changeCaseStatus(currentCase.status === 'closed' ? 'open' : 'closed')}
                >
                  {currentCase.status === 'closed'
                    ? t('chat.support.reopen')
                    : t('chat.support.close')}
                </Button>
              </span>
            ) : canManageThread ? (
              <span className="ml-auto flex items-center gap-1">
                <Button
                  variant="ghost"
                  size="icon-sm"
                  title={thread.locked ? t('channels.unlock') : t('channels.lock')}
                  onClick={() => toggleThread({ locked: !thread.locked })}
                >
                  {thread.locked ? <Unlock /> : <Lock />}
                </Button>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  title={thread.archived ? t('channels.unarchive') : t('channels.archive')}
                  onClick={() => toggleThread({ archived: !thread.archived })}
                >
                  {thread.archived ? <ArchiveRestore /> : <Archive />}
                </Button>
              </span>
            ) : null}
          </header>
          <MessageList messages={threadMessages} canOpenThread={false} />
          {isSupport ? (
            <div className="border-t border-border">
              <label className="flex items-center gap-1.5 px-3 pt-2 text-[11px] text-muted-foreground">
                <input
                  type="checkbox"
                  checked={noteMode}
                  onChange={(event) => setNoteMode(event.target.checked)}
                />
                {t('chat.support.noteMode')}
              </label>
              <Composer
                placeholder={
                  noteMode
                    ? t('chat.support.notePlaceholder')
                    : t('channels.composerPlaceholder')
                }
                onSend={sendSupport}
              />
            </div>
          ) : (
            <Composer
              disabled={thread.locked}
              placeholder={
                thread.locked ? t('channels.threadLocked') : t('channels.composerPlaceholder')
              }
              onSend={(content) =>
                store.sendMessage({ channelId: thread.channel_id, threadId: thread.id, content })
              }
            />
          )}
        </section>
      ) : null}

      <Modal
        open={createThreadOpen}
        onClose={() => setCreateThreadOpen(false)}
        title={isSupport ? t('chat.support.newTicket') : t('channels.newThread')}
        footer={
          <div className="flex justify-end gap-2">
            <Button variant="secondary" onClick={() => setCreateThreadOpen(false)}>
              {t('channels.cancel')}
            </Button>
            <Button onClick={isSupport ? createSupportCase : createThread}>
              {t('channels.create')}
            </Button>
          </div>
        }
      >
        {isSupport ? (
          <form className="space-y-3 p-4" onSubmit={createSupportCase}>
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.ticketSubject')}
              <Input
                autoFocus
                className="mt-1"
                value={caseForm.subject}
                onChange={(event) => setCaseForm({ ...caseForm, subject: event.target.value })}
              />
            </label>
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.contactEmail')}
              <Input
                className="mt-1"
                value={caseForm.email}
                onChange={(event) => setCaseForm({ ...caseForm, email: event.target.value })}
              />
            </label>
            <label className="block text-[12px] text-muted-foreground">
              {t('chat.support.contactName')}
              <Input
                className="mt-1"
                value={caseForm.name}
                onChange={(event) => setCaseForm({ ...caseForm, name: event.target.value })}
              />
            </label>
          </form>
        ) : (
          <form className="space-y-3 p-4" onSubmit={createThread}>
            <label className="block text-[12px] text-muted-foreground">
              {t('channels.threadName')}
              <Input
                autoFocus
                value={threadName}
                onChange={(event) => setThreadName(event.target.value)}
                className="mt-1"
              />
            </label>
          </form>
        )}
      </Modal>

      <ChannelSettingsDialog
        open={settingsOpen}
        channel={channel}
        onClose={() => setSettingsOpen(false)}
        onChanged={() => setCaseRefresh((value) => value + 1)}
      />
    </div>
  )
}
