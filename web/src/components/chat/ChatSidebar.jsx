import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  Check,
  ChevronDown,
  ChevronRight,
  Hash,
  LifeBuoy,
  MessageSquare,
  Pencil,
  Plus,
  Search,
  Trash2,
  Users,
  X,
} from 'lucide-react'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '../ui/dropdown-menu'
import { updateConversationTitle } from '../../lib/api'
import { useAuth } from '../../lib/AuthContext'
import { useThreadIsRunning } from '../../lib/threadStore'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'
import { UserMenu } from '../../shell/UserMenu'

const SECTION_KEY = 'actforce:chat-sidebar:sections'

function RunningDot({ threadId }) {
  const { t } = useI18n()
  const isRunning = useThreadIsRunning(threadId)
  if (!isRunning) return null
  return <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-primary" title={t('chat.running')} />
}

function readCollapsed() {
  try {
    return JSON.parse(localStorage.getItem(SECTION_KEY) || '{}')
  } catch {
    return {}
  }
}

function SectionHeader({ id, label, count, collapsed, onToggle, onCreate, createLabel }) {
  return (
    <div className="group/section flex h-8 items-center gap-1 px-2">
      <button
        type="button"
        onClick={onToggle}
        className="flex min-w-0 flex-1 items-center gap-1.5 text-[12px] font-medium text-muted-foreground transition-colors hover:text-foreground"
        aria-expanded={!collapsed}
      >
        {collapsed ? (
          <ChevronRight className="h-3 w-3 shrink-0" />
        ) : (
          <ChevronDown className="h-3 w-3 shrink-0" />
        )}
        <span className="truncate">{label}</span>
        {count ? <span className="text-[11px] font-normal tabular-nums opacity-70">{count}</span> : null}
      </button>
      {onCreate ? (
        <button
          type="button"
          title={createLabel}
          aria-label={createLabel}
          onClick={onCreate}
          className="grid h-6 w-6 shrink-0 place-items-center rounded-md text-muted-foreground opacity-0 transition-colors hover:bg-surface-2 hover:text-foreground group-hover/section:opacity-100"
        >
          <Plus className="h-3.5 w-3.5" />
        </button>
      ) : null}
    </div>
  )
}

function UnreadBadge({ count }) {
  if (!count) return null
  return (
    <span className="ml-auto grid h-[18px] min-w-[18px] shrink-0 place-items-center rounded-full bg-primary px-1 text-[11px] font-semibold leading-none text-primary-foreground">
      {count > 99 ? '99+' : count}
    </span>
  )
}

function Row({ active, icon, label, trailing, onClick, children }) {
  return (
    <div
      role="button"
      tabIndex={0}
      onClick={onClick}
      onKeyDown={(event) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault()
          onClick?.()
        }
      }}
      className={cn(
        'group relative flex h-9 w-full items-center gap-2 rounded-md px-2.5 text-left text-[13px] transition-colors duration-150',
        active
          ? 'bg-surface-2 font-medium text-foreground'
          : 'text-muted-foreground hover:bg-surface-2/70 hover:text-foreground',
      )}
    >
      {active ? (
        <span className="absolute left-0 top-1/2 h-4 w-0.5 -translate-y-1/2 rounded-full bg-primary" />
      ) : null}
      {icon}
      {children || <span className="min-w-0 flex-1 truncate">{label}</span>}
      {trailing}
    </div>
  )
}

export function ChatSidebar({
  channels = [],
  unread = { channels: new Map(), threads: new Map() },
  identities = [],
  aiThreads = [],
  loadingAi = false,
  activeChannelId,
  activeChannelThreadId,
  activeAiThreadId,
  collapsed,
  mobileOpen,
  onCloseMobile,
  onCreateConversation,
  onCreateChannel,
  onCreateDm,
  onDeleteConversation,
  onSelectChannel,
  onSelectAiThread,
  onExpand,
  width = 280,
}) {
  const { t } = useI18n()
  const { user } = useAuth()
  const [query, setQuery] = useState('')
  const [searchOpen, setSearchOpen] = useState(false)
  const [editingId, setEditingId] = useState(null)
  const [editingValue, setEditingValue] = useState('')
  const [collapsedSections, setCollapsedSections] = useState(readCollapsed)
  const inputRef = useRef(null)
  const searchRef = useRef(null)

  useEffect(() => {
    if (editingId) inputRef.current?.focus()
  }, [editingId])
  useEffect(() => {
    if (searchOpen) searchRef.current?.focus()
  }, [searchOpen])

  const toggleSection = useCallback((id) => {
    setCollapsedSections((prev) => {
      const next = { ...prev, [id]: !prev[id] }
      try {
        localStorage.setItem(SECTION_KEY, JSON.stringify(next))
      } catch {
        // Storage can be blocked; the section simply forgets its state.
      }
      return next
    })
  }, [])

  const unreadForChannel = useCallback(
    (channelId) => {
      let total = unread.channels?.get(channelId) || 0
      for (const entry of unread.threads?.values() || []) {
        if (entry.channelId === channelId) total += entry.count
      }
      return total
    },
    [unread],
  )

  const identityName = useCallback(
    (identityId) => {
      const found = identities.find((entry) => entry.id === identityId)
      return found?.display_name || identityId.slice(-6)
    },
    [identities],
  )

  const myIdentity = user?.identity_id || null
  const dmLabel = useCallback(
    (channel) => {
      if (channel.name) return channel.name
      const others = (channel.recipients || []).filter((id) => id !== myIdentity)
      if (!others.length) return t('chat.dm.self')
      return others.map(identityName).join('、')
    },
    [identityName, myIdentity, t],
  )

  const titleOf = (thread) =>
    !thread.title || thread.title === '新对话' ? t('chat.untitled') : thread.title

  const q = query.trim().toLowerCase()
  const match = (text) => !q || String(text || '').toLowerCase().includes(q)

  const channelSection = useMemo(
    () => channels.filter((channel) => channel.kind !== 'dm' && channel.kind !== 'group_dm'),
    [channels],
  )
  const dmSection = useMemo(
    () => channels.filter((channel) => channel.kind === 'dm' || channel.kind === 'group_dm'),
    [channels],
  )

  const filteredChannels = channelSection.filter(
    (channel) => match(channel.name) || match(channel.topic),
  )
  const filteredDms = dmSection.filter((channel) => match(dmLabel(channel)))
  const filteredAi = aiThreads.filter((thread) => match(titleOf(thread)))

  const startRename = (event, thread) => {
    event.stopPropagation()
    setEditingId(thread.id)
    setEditingValue(thread.title || '')
  }

  const saveRename = async (thread) => {
    const title = editingValue.trim()
    setEditingId(null)
    if (!title || title === thread.title) return
    try {
      await updateConversationTitle(thread.id, title)
      window.dispatchEvent(
        new CustomEvent('thread-title-updated', { detail: { threadId: thread.id, title } }),
      )
    } catch (error) {
      console.error('Rename failed:', error)
    }
  }

  const select = (path) => {
    onCloseMobile?.()
    path()
  }

  if (collapsed) {
    return (
      <aside className="flex w-12 shrink-0 flex-col items-center border-r border-border bg-surface-1 py-2.5">
        <button
          type="button"
          onClick={onExpand}
          title={t('chat.expand')}
          aria-label={t('chat.expand')}
          className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground"
        >
          <ChevronRight className="h-4 w-4" />
        </button>
        <div className="mt-auto">
          <UserMenu />
        </div>
      </aside>
    )
  }

  return (
    <>
      {mobileOpen ? (
        <div className="fixed inset-0 z-30 bg-black/40 min-[900px]:hidden" onClick={onCloseMobile} />
      ) : null}
      <aside
        style={{ '--pane-w': `${width}px` }}
        className={cn(
          'flex h-full w-[280px] shrink-0 flex-col bg-surface-1 min-[900px]:w-[var(--pane-w)]',
          'max-[899px]:fixed max-[899px]:inset-y-0 max-[899px]:left-0 max-[899px]:z-40 max-[899px]:transition-transform',
          'min-[900px]:static min-[900px]:z-auto min-[900px]:translate-x-0',
          mobileOpen ? 'max-[899px]:translate-x-0' : 'max-[899px]:-translate-x-full',
        )}
      >
        <div className="flex flex-col gap-2 px-3 pb-2 pt-3">
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => onCreateConversation?.()}
              className="flex h-9 min-w-0 flex-1 items-center gap-2 rounded-lg border border-border bg-card px-3 text-[13px] font-medium text-foreground shadow-[0_1px_2px_hsl(0_0%_0%_/_0.04)] transition-colors duration-150 hover:border-border-strong hover:bg-surface-2"
            >
              <Plus className="h-4 w-4 shrink-0 text-muted-foreground" />
              <span className="truncate">{t('chat.new')}</span>
            </button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <button
                  type="button"
                  title={t('chat.newMenu')}
                  aria-label={t('chat.newMenu')}
                  className="grid h-9 w-7 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                >
                  <ChevronDown className="h-3.5 w-3.5" />
                </button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="start" className="w-44">
                <DropdownMenuItem className="h-8 cursor-pointer" onClick={() => onCreateConversation?.()}>
                  <MessageSquare className="h-4 w-4 text-muted-foreground" />
                  {t('chat.new')}
                </DropdownMenuItem>
                <DropdownMenuItem className="h-8 cursor-pointer" onClick={() => onCreateChannel?.()}>
                  <Hash className="h-4 w-4 text-muted-foreground" />
                  {t('chat.newChannel')}
                </DropdownMenuItem>
                <DropdownMenuItem className="h-8 cursor-pointer" onClick={() => onCreateDm?.()}>
                  <Users className="h-4 w-4 text-muted-foreground" />
                  {t('chat.newDm')}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
            <button
              type="button"
              onClick={() => {
                if (searchOpen) {
                  setSearchOpen(false)
                  setQuery('')
                } else {
                  setSearchOpen(true)
                }
              }}
              title={t('chat.search')}
              aria-label={t('chat.search')}
              aria-expanded={searchOpen}
              className={cn(
                'grid h-9 w-8 shrink-0 place-items-center rounded-md transition-colors hover:bg-surface-2 hover:text-foreground',
                searchOpen ? 'bg-surface-2 text-foreground' : 'text-muted-foreground',
              )}
            >
              <Search className="h-4 w-4" />
            </button>
            <button
              type="button"
              onClick={onCloseMobile}
              title={t('common.close')}
              aria-label={t('common.close')}
              className="grid h-9 w-9 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground min-[900px]:hidden"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
          {searchOpen ? (
            <div className="flex h-9 items-center gap-2 rounded-lg border border-border bg-card px-2.5 transition-[border-color,box-shadow] focus-within:border-primary focus-within:ring-2 focus-within:ring-primary/10">
              <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <input
                ref={searchRef}
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key !== 'Escape') return
                  event.preventDefault()
                  if (query) setQuery('')
                  else setSearchOpen(false)
                }}
                onBlur={() => {
                  if (!query.trim()) setSearchOpen(false)
                }}
                placeholder={t('chat.search')}
                className="min-w-0 flex-1 bg-transparent text-[13px] text-foreground outline-none placeholder:text-muted-foreground/70"
              />
              {query ? (
                <button
                  type="button"
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => {
                    setQuery('')
                    searchRef.current?.focus()
                  }}
                  title={t('chat.searchClear')}
                  aria-label={t('chat.searchClear')}
                  className="grid h-6 w-6 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground"
                >
                  <X className="h-3 w-3" />
                </button>
              ) : null}
            </div>
          ) : null}
        </div>

        <div className="min-h-0 flex-1 overflow-auto px-2 pb-2">
          {/* Channels */}
          <SectionHeader
            id="channels"
            label={t('chat.sections.channels')}
            count={filteredChannels.length || null}
            collapsed={Boolean(collapsedSections.channels)}
            onToggle={() => toggleSection('channels')}
            onCreate={onCreateChannel}
            createLabel={t('chat.newChannel')}
          />
          {!collapsedSections.channels ? (
            filteredChannels.length ? (
              filteredChannels.map((channel) => (
                <Row
                  key={channel.id}
                  active={channel.id === activeChannelId}
                  icon={
                    channel.kind === 'support' ? (
                      <LifeBuoy className="h-3.5 w-3.5 shrink-0 text-muted-foreground/70" />
                    ) : (
                      <Hash className="h-3.5 w-3.5 shrink-0 text-muted-foreground/70" />
                    )
                  }
                  label={channel.name || channel.id}
                  trailing={<UnreadBadge count={unreadForChannel(channel.id)} />}
                  onClick={() => select(() => onSelectChannel?.(channel.id))}
                />
              ))
            ) : (
              <p className="px-2.5 py-2 text-[12px] text-muted-foreground">{t('chat.empty.channels')}</p>
            )
          ) : null}

          {/* AI conversations */}
          <div className="mt-3">
            <SectionHeader
              id="ai"
              label={t('chat.sections.conversations')}
              count={filteredAi.length || null}
              collapsed={Boolean(collapsedSections.ai)}
              onToggle={() => toggleSection('ai')}
              onCreate={onCreateConversation}
              createLabel={t('chat.new')}
            />
            {!collapsedSections.ai ? (
              loadingAi ? (
                <div className="space-y-1 px-1 py-1">
                  {[0, 1, 2].map((index) => (
                    <div key={index} className="h-9 animate-pulse rounded-md bg-surface-2" />
                  ))}
                </div>
              ) : filteredAi.length ? (
                filteredAi.map((thread) => (
                  <Row
                    key={thread.id}
                    active={String(thread.id) === String(activeAiThreadId)}
                    icon={<MessageSquare className="h-3.5 w-3.5 shrink-0 text-muted-foreground/70" />}
                    onClick={() => select(() => onSelectAiThread?.(thread.id))}
                    trailing={
                      editingId === thread.id ? (
                        <button
                          type="button"
                          onClick={(event) => {
                            event.stopPropagation()
                            saveRename(thread)
                          }}
                          className="grid h-6 w-6 place-items-center rounded-md hover:bg-surface-2"
                          aria-label={t('common.save')}
                        >
                          <Check className="h-3 w-3" />
                        </button>
                      ) : (
                        <span className="hidden items-center gap-0.5 group-hover:flex">
                          <button
                            type="button"
                            onClick={(event) => startRename(event, thread)}
                            title={t('common.rename')}
                            aria-label={t('common.rename')}
                            className="grid h-6 w-6 place-items-center rounded-md hover:bg-card"
                          >
                            <Pencil className="h-3 w-3" />
                          </button>
                          <button
                            type="button"
                            onClick={(event) => {
                              event.stopPropagation()
                              onDeleteConversation?.(thread)
                            }}
                            title={t('common.delete')}
                            aria-label={t('common.delete')}
                            className="grid h-6 w-6 place-items-center rounded-md hover:bg-card hover:text-destructive"
                          >
                            <Trash2 className="h-3 w-3" />
                          </button>
                        </span>
                      )
                    }
                  >
                    {editingId === thread.id ? (
                      <input
                        ref={inputRef}
                        value={editingValue}
                        onChange={(event) => setEditingValue(event.target.value)}
                        onClick={(event) => event.stopPropagation()}
                        onKeyDown={(event) => {
                          if (event.key === 'Enter') saveRename(thread)
                          if (event.key === 'Escape') setEditingId(null)
                        }}
                        className="h-6 min-w-0 flex-1 rounded-md border border-border bg-background px-1.5 text-[12px] outline-none focus:border-primary"
                      />
                    ) : (
                      <span className="min-w-0 flex-1 truncate">{titleOf(thread)}</span>
                    )}
                    <RunningDot threadId={thread.id} />
                  </Row>
                ))
              ) : (
                <p className="px-2.5 py-2 text-[12px] text-muted-foreground">
                  {q ? t('chat.searchEmpty') : t('chat.empty.conversations')}
                </p>
              )
            ) : null}
          </div>

          <div className="mt-3">
          {/* Direct messages */}
          <div className="mt-3">
            <SectionHeader
              id="dms"
              label={t('chat.sections.dms')}
              count={filteredDms.length || null}
              collapsed={Boolean(collapsedSections.dms)}
              onToggle={() => toggleSection('dms')}
              onCreate={onCreateDm}
              createLabel={t('chat.newDm')}
            />
            {!collapsedSections.dms ? (
              filteredDms.length ? (
              filteredDms.map((channel) => {
                  const others = (channel.recipients || []).filter((id) => id !== myIdentity)
                  const label = dmLabel(channel)
                  return (
                    <Row
                      key={channel.id}
                      active={channel.id === activeChannelId}
                      icon={
                        channel.kind === 'group_dm' ? (
                          <Users className="h-3.5 w-3.5 shrink-0 text-muted-foreground/70" />
                        ) : (
                          <span className="grid h-5 w-5 shrink-0 place-items-center rounded-full bg-surface-2 text-[10px] font-semibold text-muted-foreground">
                            {(label || '?').slice(0, 1).toUpperCase()}
                          </span>
                        )
                      }
                      label={label}
                      trailing={<UnreadBadge count={unreadForChannel(channel.id)} />}
                      onClick={() => select(() => onSelectChannel?.(channel.id))}
                    />
                  )
                })
              ) : (
                <p className="px-2.5 py-2 text-[12px] text-muted-foreground">{t('chat.empty.dms')}</p>
              )
            ) : null}
          </div>

          </div>
        </div>

        <div className="flex h-14 shrink-0 items-center gap-2 border-t border-border px-3">
          <UserMenu />
          <span className="truncate text-[12px] text-muted-foreground">
            {user?.display_name || user?.login_id || t('auth.account')}
          </span>
          <button
            type="button"
            onClick={onExpand}
            title={t('chat.collapse')}
            aria-label={t('chat.collapse')}
            className="ml-auto grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
          >
            <ChevronRight className="h-4 w-4 rotate-180" />
          </button>
        </div>
      </aside>
    </>
  )
}
