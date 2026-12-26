import { useEffect, useMemo, useRef, useState } from 'react'
import {
  Archive,
  ArchiveRestore,
  Bot,
  ChevronLeft,
  FlaskConical,
  History,
  Info,
  Loader2,
  Lock,
  Mail,
  MessageSquare,
  MessageSquarePlus,
  MoreHorizontal,
  PanelLeft,
  PanelLeftOpen,
  PanelRight,
  PanelRightClose,
  Send,
  Settings,
  Unlock,
  X,
} from 'lucide-react'
import { Button } from '../ui/button'
import { Input, Textarea } from '../ui/input'
import { Modal } from '../ui/modal'
import { SplitHandle, useSplitWidth } from '../ui/splitter'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '../ui/dropdown-menu'
import { getStoredIdentity } from '../../lib/auth'
import { useAuth } from '../../lib/AuthContext'
import { useChannelsStore } from '../../lib/channels/useChannels'
import * as supportApi from '../../lib/support'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'
import { ChannelIcon } from './ChannelIcon'
import { ChannelSettingsPanel } from './ChannelSettingsPanel'
import { SupportSettingsPanel } from './SupportSettingsPanel'
import { WorkTimeline, WorkbenchView } from './WorkbenchView'
import { WorkExecutionPanel } from './WorkExecutionPanel'
import { isExecutionThread, isWorkChannel } from '../../lib/channels/workbench'
import { toast } from '../Toast'

function fixedTabsFor(kind) {
  if (kind === 'work') {
    return [
      { key: 'work:goal', type: 'work-goal', fixed: true },
      { key: 'settings', type: 'settings', fixed: true },
    ]
  }
  if (kind === 'support') {
    return [
      { key: 'settings', type: 'settings', fixed: true },
      { key: 'support:connectors', type: 'support-connectors', fixed: true },
      { key: 'support:agent', type: 'support-agent', fixed: true },
    ]
  }
  return [{ key: 'settings', type: 'settings', fixed: true }]
}

function dynamicTabFor(kind, threadId) {
  if (!threadId) return null
  if (kind === 'support') {
    return { key: `ticket:${threadId}`, type: 'ticket', threadId, fixed: false }
  }
  if (kind === 'work') {
    return { key: `exec:${threadId}`, type: 'exec', threadId, fixed: false }
  }
  if (kind === 'chat') {
    return { key: `thread:${threadId}`, type: 'thread', threadId, fixed: false }
  }
  return null
}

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
  const { user } = useAuth()
  const [state, store] = useChannelsStore()
  const [createThreadOpen, setCreateThreadOpen] = useState(false)
  const [cases, setCases] = useState(null)
  const [activeCase, setActiveCase] = useState(null)
  const [caseStatus, setCaseStatus] = useState('open')
  const [caseRefresh, setCaseRefresh] = useState(0)
  const [caseForm, setCaseForm] = useState({ subject: '', email: '', name: '' })
  const [noteMode, setNoteMode] = useState(false)
  const [rightTabs, setRightTabs] = useState([])
  const [activeTabKey, setActiveTabKey] = useState(null)
  const [rightPaneOpen, setRightPaneOpen] = useState(false)
  const tabScopeRef = useRef({ channelId: null, kind: null })
  const channelPaneSplit = useSplitWidth('channel.pane', {
    initial: 480,
    min: 360,
    max: 960,
    invert: true,
  })

  const channel = channelId ? store.findChannel(channelId) : null
  const kinds = Array.isArray(state.kinds) ? state.kinds : []
  const kindInfo = channel ? kinds.find((entry) => entry.kind === channel.kind) : null
  const capabilities = kindInfo?.capabilities
  const presentation = capabilities?.presentation || 'timeline'
  const channelPolicy = capabilities?.channel_messages || 'allowed'
  const threadPolicies = capabilities?.threads || []

  const isSupport = channel?.kind === 'support'
  const isWork = isWorkChannel(channel)
  const isChat = channel?.kind === 'chat'
  const activeTab = rightTabs.find((tab) => tab.key === activeTabKey) || null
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
  const canManageChannel = Boolean(
    channel &&
      (channel.owner_identity_id === identityId || user?.role === 'admin'),
  )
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
      if (presentation === 'timeline' || presentation === 'workbench') {
        await store.ensureScope({ channelId })
      }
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
    if (!channelId || !channel?.kind) return
    const currentScope = tabScopeRef.current
    if (currentScope.channelId === channelId && currentScope.kind === channel.kind) {
      return
    }
    tabScopeRef.current = { channelId, kind: channel.kind }
    const fixed = fixedTabsFor(channel.kind)
    const dynamic = dynamicTabFor(channel.kind, threadId)
    setRightTabs(dynamic ? [...fixed, dynamic] : fixed)
    if (dynamic) {
      setActiveTabKey(dynamic.key)
      setRightPaneOpen(true)
    } else if (channel.kind === 'support') {
      setActiveTabKey('support:connectors')
      setRightPaneOpen(true)
    } else if (channel.kind === 'work') {
      setActiveTabKey('work:goal')
      setRightPaneOpen(true)
    } else {
      setActiveTabKey('settings')
      setRightPaneOpen(false)
    }
  }, [channelId, channel?.kind, threadId])

  useEffect(() => {
    if (!channelId || !channel?.kind) return
    if (!threadId) {
      setActiveTabKey((current) => {
        if (!current) return current
        const dynamicActive =
          current.startsWith('ticket:') ||
          current.startsWith('exec:') ||
          current.startsWith('thread:')
        if (!dynamicActive) return current
        if (channel.kind === 'support') return 'support:connectors'
        if (channel.kind === 'work') return 'work:goal'
        return 'settings'
      })
      return
    }
    const tab = dynamicTabFor(channel.kind, threadId)
    if (!tab) return
    setRightTabs((current) =>
      current.some((entry) => entry.key === tab.key) ? current : [...current, tab],
    )
    setActiveTabKey(tab.key)
    setRightPaneOpen(true)
  }, [threadId, channelId, channel?.kind])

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

  function handleChannelChanged() {
    void store.reloadChannels().catch((error) => toast.error(error.message))
  }

  function handleSupportChanged() {
    setCaseRefresh((value) => value + 1)
  }

  function openSettingsTab() {
    setRightPaneOpen(true)
    setRightTabs((current) =>
      current.some((tab) => tab.key === 'settings')
        ? current
        : [{ key: 'settings', type: 'settings', fixed: true }, ...current],
    )
    setActiveTabKey('settings')
    if (threadId) onCloseThread()
  }

  function openDynamicTab(kind, id) {
    const tab = dynamicTabFor(kind, id)
    if (!tab) return
    setRightPaneOpen(true)
    setRightTabs((current) =>
      current.some((entry) => entry.key === tab.key) ? current : [...current, tab],
    )
    setActiveTabKey(tab.key)
    if (threadId !== id) onOpenThread(id)
  }

  function openTicketTab(id) {
    openDynamicTab('support', id)
  }

  function openExecutionTab(id) {
    openDynamicTab('work', id)
  }

  function toggleRightPane() {
    if (rightPaneOpen) {
      setRightPaneOpen(false)
      return
    }
    setRightPaneOpen(true)
    if (!activeTabKey || !rightTabs.some((tab) => tab.key === activeTabKey)) {
      setActiveTabKey(
        channel?.kind === 'support'
          ? 'support:connectors'
          : channel?.kind === 'work'
            ? 'work:goal'
            : 'settings',
      )
    }
  }

  function focusTab(tab) {
    setRightPaneOpen(true)
    setActiveTabKey(tab.key)
    if (tab.threadId) {
      if (tab.threadId !== threadId) onOpenThread(tab.threadId)
    } else if (threadId) {
      onCloseThread()
    }
  }

  function closeTab(key) {
    const index = rightTabs.findIndex((tab) => tab.key === key)
    if (index === -1) return
    const target = rightTabs[index]
    if (target.fixed) return
    const remaining = rightTabs.filter((tab) => tab.key !== key)
    setRightTabs(remaining)
    if (activeTabKey !== key) return
    const next = remaining.length
      ? remaining[Math.min(index, remaining.length - 1)]
      : null
    setActiveTabKey(next?.key || null)
    if (next?.threadId) {
      setRightPaneOpen(true)
      if (next.threadId !== threadId) onOpenThread(next.threadId)
    } else if (target.threadId) {
      onCloseThread()
    }
  }

  function executionTabLabel(id) {
    const threadEntry = store.findThread(id)
    const meta = threadEntry?.settings?.work_execution
    return (
      meta?.directive ||
      threadEntry?.name ||
      meta?.run_id ||
      threadEntry?.id ||
      t('channels.work.executionRecord')
    )
  }

  function ticketTabLabel(id) {
    const caseEntry = cases?.find((entry) => entry.thread_id === id)
    const threadEntry = store.findThread(id)
    return (
      caseEntry?.subject ||
      threadEntry?.name ||
      caseEntry?.contact_name ||
      t('chat.support.ticketTab')
    )
  }

  function tabLabel(tab) {
    switch (tab.type) {
      case 'settings':
        return t('channels.channelSettings')
      case 'work-goal':
        return t('channels.work.panelTab')
      case 'support-connectors':
        return t('chat.support.connectorsTitle')
      case 'support-agent':
        return t('chat.support.tabAgent')
      case 'ticket':
        return ticketTabLabel(tab.threadId)
      case 'exec':
        return executionTabLabel(tab.threadId)
      case 'thread':
        return store.findThread(tab.threadId)?.name || t('channels.threadTab')
      default:
        return ''
    }
  }

  function renderTabIcon(tab) {
    const className = 'h-3.5 w-3.5 shrink-0'
    if (tab.type === 'settings') return <Settings className={className} />
    if (tab.type === 'work-goal') return <Info className={className} />
    if (tab.type === 'support-connectors') return <Mail className={className} />
    if (tab.type === 'support-agent') return <Bot className={className} />
    if (tab.type === 'exec') return <History className={className} />
    return <MessageSquare className={className} />
  }

  if (!channel) {
    return (
      <div className="flex flex-1 items-center justify-center text-xs text-muted-foreground">
        {state.loading ? <Loader2 className="mr-2 h-4 w-4 animate-spin" /> : null}
      </div>
    )
  }

  const sidebarToggle = (
    <button
      type="button"
      onClick={onToggleSidebar}
      title={collapsed ? t('chat.expand') : t('chat.collapse')}
      aria-label={collapsed ? t('chat.expand') : t('chat.collapse')}
      className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground min-[900px]:hidden"
    >
      {collapsed ? <PanelLeftOpen className="h-4 w-4" /> : <PanelLeft className="h-4 w-4" />}
    </button>
  )

  const settingsButton = (
    <Button
      variant="ghost"
      size="icon-sm"
      title={t('channels.channelSettings')}
      aria-label={t('channels.channelSettings')}
      className={cn(
        rightPaneOpen && activeTabKey === 'settings' && 'bg-surface-2 text-foreground',
      )}
      onClick={openSettingsTab}
    >
      <Settings />
    </Button>
  )

  const paneToggle = (
    <Button
      variant="ghost"
      size="icon-sm"
      title={rightPaneOpen ? t('chat.support.closeSidebar') : t('chat.support.openSidebar')}
      aria-label={rightPaneOpen ? t('chat.support.closeSidebar') : t('chat.support.openSidebar')}
      aria-expanded={rightPaneOpen}
      className={cn(rightPaneOpen && 'bg-surface-2 text-foreground')}
      onClick={toggleRightPane}
    >
      <PanelRight />
    </Button>
  )

  const supportLeftHeader = (
    <header className="flex h-pageheader shrink-0 items-center gap-2 px-4">
      {sidebarToggle}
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
        <span className="hidden truncate text-[12px] text-muted-foreground lg:inline">
          {channel.topic}
        </span>
      ) : null}
      <div className="ml-2 flex shrink-0 items-center gap-1">
        {['open', 'closed', 'all'].map((status) => (
          <button
            key={status}
            type="button"
            onClick={() => setCaseStatus(status)}
            className={cn(
              'rounded-md px-2 py-1 text-[11px] transition-colors',
              caseStatus === status
                ? 'bg-surface-2 text-foreground'
                : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
            )}
          >
            {t(`chat.support.status${status[0].toUpperCase()}${status.slice(1)}`)}
          </button>
        ))}
      </div>
      <span className="ml-auto flex shrink-0 items-center gap-1">
        {canManageChannel ? (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="ghost" size="icon-sm" title={t('common.more')}>
                <MoreHorizontal />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem onSelect={() => setCreateThreadOpen(true)}>
                <FlaskConical />
                {t('chat.support.newTestTicket')}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        ) : null}
        {settingsButton}
        {paneToggle}
      </span>
    </header>
  )

  const channelLeftHeader = (
    <header className="flex h-pageheader shrink-0 items-center gap-2 px-4">
      {sidebarToggle}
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
        <span className="hidden truncate text-[12px] text-muted-foreground lg:inline">
          {channel.topic}
        </span>
      ) : null}
      <span className="ml-auto flex shrink-0 items-center gap-1">
        {settingsButton}
        {paneToggle}
      </span>
    </header>
  )

  const channelRightHeader = (
    <div className="flex h-pageheader shrink-0 items-center gap-2 px-3">
      <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto">
        {rightTabs.map((tab) => {
          const active = tab.key === activeTabKey
          return (
            <div
              key={tab.key}
              role="tab"
              aria-selected={active}
              tabIndex={0}
              onClick={() => focusTab(tab)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' || event.key === ' ') {
                  event.preventDefault()
                  focusTab(tab)
                }
              }}
              className={cn(
                'group flex min-w-0 max-w-[200px] shrink-0 cursor-pointer items-center gap-1.5 rounded-md px-2 py-1 text-[11px] transition-colors',
                active
                  ? 'bg-surface-2 text-foreground'
                  : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
              )}
            >
              {renderTabIcon(tab)}
              <span className="truncate">{tabLabel(tab)}</span>
              {!tab.fixed ? (
                <button
                  type="button"
                  title={t('common.close')}
                  aria-label={t('common.close')}
                  onClick={(event) => {
                    event.stopPropagation()
                    closeTab(tab.key)
                  }}
                  className="grid h-5 w-5 shrink-0 place-items-center rounded-sm text-muted-foreground/70 hover:bg-surface-2 hover:text-foreground"
                >
                  <X className="h-3 w-3" />
                </button>
              ) : null}
            </div>
          )
        })}
      </div>
      <span className="flex shrink-0 items-center gap-1">
        <Button
          variant="ghost"
          size="icon-sm"
          title={t('chat.support.closeSidebar')}
          aria-label={t('chat.support.closeSidebar')}
          onClick={() => setRightPaneOpen(false)}
        >
          <PanelRightClose />
        </Button>
      </span>
    </div>
  )

  const supportCaseList = (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex-1 space-y-2 overflow-y-auto p-3">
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
              onOpen={() => openTicketTab(entry.thread_id)}
            />
          ))
        ) : (
          <div className="flex flex-col items-center gap-2 px-2 py-8 text-center">
            <p className="text-[12px] text-muted-foreground">{t('chat.support.noTickets')}</p>
            <p className="text-[11px] text-muted-foreground">
              {t('chat.support.noTicketsHint')}
            </p>
            <Button size="sm" variant="secondary" onClick={openSettingsTab}>
              {t('chat.support.goToSettings')}
            </Button>
          </div>
        )}
      </div>
    </div>
  )

  const threadPanel = thread ? (
    <>
      <header className="flex h-pageheader shrink-0 items-center gap-2 border-b border-border px-4">
        <Button
          variant="ghost"
          size="icon-sm"
          title={t('channels.back')}
          onClick={() => closeTab(activeTabKey)}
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
    </>
  ) : null

  const timelineBody = (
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
  )

  const threadListBody = (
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
  )

  let channelLeftContent = null
  if (isSupport) {
    channelLeftContent = supportCaseList
  } else if (isWork) {
    channelLeftContent = <WorkTimeline channelId={channel.id} store={store} />
  } else if (isChat) {
    channelLeftContent = timelineBody
  } else if (presentation === 'timeline') {
    channelLeftContent = timelineBody
  } else if (presentation === 'thread_list') {
    channelLeftContent = threadListBody
  } else {
    channelLeftContent = (
      <div className="flex flex-1 items-center justify-center px-6 text-center text-[12px] text-muted-foreground">
        {t('channels.presentationSoon').replace('{kind}', presentation)}
      </div>
    )
  }

  let sidebarContent = null
  if (activeTab?.type === 'settings') {
    sidebarContent = (
      <ChannelSettingsPanel
        channel={channel}
        canManage={canManageChannel}
        identityId={identityId}
        identities={state.identities}
        onChanged={handleChannelChanged}
      />
    )
  } else if (activeTab?.type === 'support-connectors') {
    sidebarContent = (
      <SupportSettingsPanel
        channel={channel}
        canManage={canManageChannel}
        section="connectors"
        onChanged={handleSupportChanged}
      />
    )
  } else if (activeTab?.type === 'support-agent') {
    sidebarContent = (
      <SupportSettingsPanel
        channel={channel}
        canManage={canManageChannel}
        section="agent"
        onChanged={handleSupportChanged}
      />
    )
  } else if (activeTab?.type === 'work-goal') {
    sidebarContent = (
      <WorkbenchView
        channelId={channel.id}
        canManage={canManageChannel}
        state={state}
        store={store}
        onOpenThread={openExecutionTab}
      />
    )
  } else if ((activeTab?.type === 'ticket' || activeTab?.type === 'thread') && thread) {
    sidebarContent = threadPanel
  } else if (activeTab?.type === 'exec' && thread) {
    sidebarContent = isExecutionThread(thread) ? (
      <WorkExecutionPanel
        channel={channel}
        channelId={channel.id}
        thread={thread}
        threadId={activeTab.threadId}
        canManage={canManageChannel}
        onClose={() => closeTab(activeTab.key)}
        store={store}
      />
    ) : (
      <div className="flex flex-1 items-center justify-center px-6 text-center text-[12px] text-muted-foreground">
        {t('channels.work.readOnly')}
      </div>
    )
  } else {
    const emptyText = isSupport
      ? t('chat.support.selectTicket')
      : isWork
        ? t('channels.work.noActiveTab')
        : t('channels.selectThread')
    sidebarContent = (
      <div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 text-center">
        <MessageSquare className="h-6 w-6 text-muted-foreground/60" />
        <p className="text-[12px] text-muted-foreground">{emptyText}</p>
      </div>
    )
  }

  return (
    <div className="flex h-full min-h-0 w-full">
      <section
        className={cn(
          'flex min-h-0 min-w-0 flex-1 flex-col',
          rightPaneOpen && activeTab && 'max-[899px]:hidden',
        )}
      >
        {isSupport ? supportLeftHeader : channelLeftHeader}
        {channelLeftContent}
      </section>
      {rightPaneOpen ? (
        <>
          <SplitHandle
            className="max-[899px]:hidden"
            dragging={channelPaneSplit.dragging}
            onPointerDown={channelPaneSplit.onPointerDown}
            onReset={channelPaneSplit.reset}
          />
          <section
            style={{ '--pane-w': `${channelPaneSplit.width}px` }}
            className={cn(
              'flex w-[var(--pane-w)] shrink-0 flex-col bg-background max-[899px]:w-full max-[899px]:flex-1',
              !activeTab && 'max-[899px]:hidden',
            )}
          >
            {channelRightHeader}
            <div className="flex min-h-0 min-w-0 flex-1 flex-col">{sidebarContent}</div>
          </section>
        </>
      ) : null}

      <Modal
        open={createThreadOpen}
        onClose={() => setCreateThreadOpen(false)}
        title={t('chat.support.newTestTicket')}
        footer={
          <div className="flex justify-end gap-2">
            <Button variant="secondary" onClick={() => setCreateThreadOpen(false)}>
              {t('channels.cancel')}
            </Button>
            <Button onClick={createSupportCase}>{t('channels.create')}</Button>
          </div>
        }
      >
        <form className="space-y-3" onSubmit={createSupportCase}>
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
      </Modal>
    </div>
  )
}
