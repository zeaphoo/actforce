import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ArrowUpDown,
  Check,
  ChevronDown,
  ChevronRight,
  Folder,
  Hash,
  MessageSquare,
  Pencil,
  Plus,
  Search,
  SlidersHorizontal,
  Trash2,
  Users,
  X,
} from 'lucide-react'
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '../ui/dropdown-menu'
import { updateConversationTitle } from '../../lib/api'
import { ChannelIcon } from '../channels/ChannelIcon'
import { useAppConfig } from '../../lib/AppConfigContext'
import { useAuth } from '../../lib/AuthContext'
import { useThreadIsRunning } from '../../lib/threadStore'
import { useI18n } from '../../lib/i18n'
import { projectBaseName } from '../../lib/projects'
import { cn } from '../../lib/utils'

const PREFS_KEY = 'actforce:chat-sidebar:prefs'

const DEFAULT_PREFS = {
  channels: { sort: 'default', unreadOnly: false },
  dms: { sort: 'default', unreadOnly: false },
  ai: { sort: 'recent', groupBy: 'time', showTime: true, projectFilter: 'all' },
}

function readPrefs() {
  try {
    const stored = JSON.parse(localStorage.getItem(PREFS_KEY) || '{}') || {}
    return {
      channels: { ...DEFAULT_PREFS.channels, ...(stored.channels || {}) },
      dms: { ...DEFAULT_PREFS.dms, ...(stored.dms || {}) },
      ai: { ...DEFAULT_PREFS.ai, ...(stored.ai || {}) },
    }
  } catch {
    return DEFAULT_PREFS
  }
}

function timestampOf(value) {
  if (!value) return 0
  if (typeof value === 'number') return Number.isFinite(value) ? value : 0
  const numeric = Number(value)
  if (Number.isFinite(numeric) && String(value).trim() !== '') return numeric
  const parsed = Date.parse(value)
  return Number.isFinite(parsed) ? parsed : 0
}

function channelOrder(a, b) {
  return (a.position ?? 0) - (b.position ?? 0) || String(a.id).localeCompare(String(b.id))
}

const SECTION_BUTTON =
  'grid h-6 w-6 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground'

function RunningDot({ threadId, running = false }) {
  const { t } = useI18n()
  const storeRunning = useThreadIsRunning(threadId)
  if (!running && !storeRunning) return null
  return <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-primary" title={t('chat.running')} />
}

function SectionHeader({ label, count, onCreate, createLabel, children }) {
  return (
    <div className="group/section flex h-7 items-center gap-1 pl-2 pr-2">
      <div className="flex min-w-0 flex-1 items-center gap-1.5">
        <span className="truncate text-[11px] font-semibold tracking-[0.05em] text-muted-foreground/80 transition-colors group-hover/section:text-muted-foreground">
          {label}
        </span>
        {count ? (
          <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-surface-2/80 px-1 text-[10px] font-medium leading-none tabular-nums text-muted-foreground/70">
            {count}
          </span>
        ) : null}
      </div>
      <div className="flex shrink-0 items-center gap-0.5 opacity-45 transition-opacity duration-150 group-hover/section:opacity-100 group-focus-within/section:opacity-100">
        {onCreate ? (
          <button
            type="button"
            title={createLabel}
            aria-label={createLabel}
            onClick={onCreate}
            className={SECTION_BUTTON}
          >
            <Plus className="h-3.5 w-3.5" />
          </button>
        ) : null}
        {children}
      </div>
    </div>
  )
}

function SortMenu({ value, options, onChange }) {
  const { t } = useI18n()
  const label = t('chat.sidebar.sort')
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" title={label} aria-label={label} className={SECTION_BUTTON}>
          <ArrowUpDown className="h-3.5 w-3.5" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-44">
        <DropdownMenuLabel>{label}</DropdownMenuLabel>
        <DropdownMenuRadioGroup value={value} onValueChange={onChange}>
          {options.map((option) => (
            <DropdownMenuRadioItem
              key={option.value}
              value={option.value}
              className="h-8 cursor-pointer"
            >
              {option.label}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function DisplayMenu({ children }) {
  const { t } = useI18n()
  const label = t('chat.sidebar.display')
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button type="button" title={label} aria-label={label} className={SECTION_BUTTON}>
          <SlidersHorizontal className="h-3.5 w-3.5" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-48">
        <DropdownMenuLabel>{label}</DropdownMenuLabel>
        {children}
      </DropdownMenuContent>
    </DropdownMenu>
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
  projects = [],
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
  onRenameConversation,
  onSelectChannel,
  onSelectAiThread,
  onExpand,
  width = 280,
}) {
  const { t, locale } = useI18n()
  const { singleUserMode } = useAppConfig()
  const { user } = useAuth()
  const [query, setQuery] = useState('')
  const [searchOpen, setSearchOpen] = useState(false)
  const [editingId, setEditingId] = useState(null)
  const [editingValue, setEditingValue] = useState('')
  const [prefs, setPrefs] = useState(readPrefs)
  const inputRef = useRef(null)
  const searchRef = useRef(null)

  useEffect(() => {
    if (editingId) inputRef.current?.focus()
  }, [editingId])
  useEffect(() => {
    if (searchOpen) searchRef.current?.focus()
  }, [searchOpen])

  const updatePref = useCallback((section, patch) => {
    setPrefs((prev) => {
      const next = { ...prev, [section]: { ...prev[section], ...patch } }
      try {
        localStorage.setItem(PREFS_KEY, JSON.stringify(next))
      } catch {
        // Storage can be blocked; the preference simply falls back to its default.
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
    !thread.title || thread.title === '新会话' ? t('chat.untitled') : thread.title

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

  const filteredChannels = useMemo(() => {
    let list = channelSection.filter((channel) => match(channel.name) || match(channel.topic))
    if (prefs.channels.unreadOnly) list = list.filter((channel) => unreadForChannel(channel.id) > 0)
    const sorted = [...list]
    if (prefs.channels.sort === 'name') {
      sorted.sort((a, b) => String(a.name || a.id).localeCompare(String(b.name || b.id)))
    } else if (prefs.channels.sort === 'unread') {
      sorted.sort((a, b) => unreadForChannel(b.id) - unreadForChannel(a.id))
    } else {
      sorted.sort(channelOrder)
    }
    return sorted
  }, [channelSection, q, prefs.channels, unreadForChannel])

  const filteredDms = useMemo(() => {
    let list = dmSection.filter((channel) => match(dmLabel(channel)))
    if (prefs.dms.unreadOnly) list = list.filter((channel) => unreadForChannel(channel.id) > 0)
    const sorted = [...list]
    if (prefs.dms.sort === 'name') {
      sorted.sort((a, b) => dmLabel(a).localeCompare(dmLabel(b)))
    } else if (prefs.dms.sort === 'unread') {
      sorted.sort((a, b) => unreadForChannel(b.id) - unreadForChannel(a.id))
    } else {
      sorted.sort(channelOrder)
    }
    return sorted
  }, [dmSection, q, prefs.dms, unreadForChannel, dmLabel])

  const defaultProjectId = useMemo(
    () => projects.find((project) => project.is_default)?.id || null,
    [projects],
  )

  const projectKeyOf = useCallback(
    (thread) => {
      if (thread.projectId) return thread.projectId
      if (thread.cwd) {
        const matched = projects.find((project) => project.root_dir === thread.cwd)
        if (matched) return matched.id
        return `cwd:${thread.cwd}`
      }
      return defaultProjectId || 'none'
    },
    [defaultProjectId, projects],
  )

  const projectLabelOf = useCallback(
    (thread) => {
      if (thread.projectName) return thread.projectName
      const key = projectKeyOf(thread)
      const matched = projects.find((project) => project.id === key)
      if (matched) return matched.name
      if (thread.cwd) return projectBaseName(thread.cwd) || thread.cwd
      return t('chat.project.none')
    },
    [projectKeyOf, projects, t],
  )

  const sortedAi = useMemo(() => {
    let list = aiThreads.filter((thread) => match(titleOf(thread)))
    if (prefs.ai.projectFilter && prefs.ai.projectFilter !== 'all') {
      list = list.filter((thread) => projectKeyOf(thread) === prefs.ai.projectFilter)
    }
    const sorted = [...list]
    if (prefs.ai.sort === 'created') {
      sorted.sort((a, b) => timestampOf(b.createdAt) - timestampOf(a.createdAt))
    } else if (prefs.ai.sort === 'name') {
      sorted.sort((a, b) => titleOf(a).localeCompare(titleOf(b)))
    } else {
      sorted.sort(
        (a, b) =>
          timestampOf(b.updatedAt || b.createdAt) - timestampOf(a.updatedAt || a.createdAt),
      )
    }
    return sorted
  }, [aiThreads, q, prefs.ai.sort, prefs.ai.projectFilter, projectKeyOf, t])

  const aiGroups = useMemo(() => {
    if (prefs.ai.groupBy === 'project') {
      const groups = new Map()
      for (const thread of sortedAi) {
        const key = projectKeyOf(thread)
        if (!groups.has(key)) {
          groups.set(key, { key, label: projectLabelOf(thread), items: [] })
        }
        groups.get(key).items.push(thread)
      }
      return Array.from(groups.values())
    }
    if (prefs.ai.groupBy !== 'time') return [{ key: 'all', label: null, items: sortedAi }]
    const now = new Date()
    const startToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()
    const startWeek = startToday - 6 * 24 * 60 * 60 * 1000
    const today = []
    const week = []
    const earlier = []
    for (const thread of sortedAi) {
      const ts = timestampOf(thread.updatedAt || thread.createdAt)
      if (ts >= startToday) today.push(thread)
      else if (ts >= startWeek) week.push(thread)
      else earlier.push(thread)
    }
    return [
      { key: 'today', label: t('chat.sidebar.groupToday'), items: today },
      { key: 'week', label: t('chat.sidebar.groupWeek'), items: week },
      { key: 'earlier', label: t('chat.sidebar.groupEarlier'), items: earlier },
    ].filter((group) => group.items.length)
  }, [sortedAi, prefs.ai.groupBy, projectKeyOf, projectLabelOf, t])

  const channelSortOptions = [
    { value: 'default', label: t('chat.sidebar.sortDefault') },
    { value: 'name', label: t('chat.sidebar.sortName') },
    { value: 'unread', label: t('chat.sidebar.sortUnread') },
  ]
  const aiSortOptions = [
    { value: 'recent', label: t('chat.sidebar.sortRecent') },
    { value: 'created', label: t('chat.sidebar.sortCreated') },
    { value: 'name', label: t('chat.sidebar.sortName') },
  ]

  const formatThreadTime = (value) => {
    const ts = timestampOf(value)
    if (!ts) return ''
    const date = new Date(ts)
    const now = new Date()
    const startToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()
    if (ts >= startToday) {
      return new Intl.DateTimeFormat(locale, { hour: '2-digit', minute: '2-digit' }).format(date)
    }
    if (ts >= startToday - 24 * 60 * 60 * 1000) return t('time.yesterday')
    const sameYear = date.getFullYear() === now.getFullYear()
    return new Intl.DateTimeFormat(
      locale,
      sameYear
        ? { month: 'numeric', day: 'numeric' }
        : { year: 'numeric', month: 'numeric', day: 'numeric' },
    ).format(date)
  }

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
      if (onRenameConversation) {
        await onRenameConversation(thread.id, title)
      } else {
        await updateConversationTitle(thread.id, title)
      }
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
        <div className="flex flex-col gap-1.5 px-2 pb-2 pt-2">
          <div className="flex items-center gap-1">
            <div className="flex shrink-0 items-center rounded-lg bg-surface-2/70 p-0.5">
              <button
                type="button"
                onClick={() => onCreateConversation?.()}
                className="flex h-7 items-center gap-1.5 rounded-md px-2 text-[13px] font-medium text-foreground transition-colors hover:bg-card"
              >
                <Plus className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                <span className="truncate">{t('chat.new')}</span>
              </button>
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <button
                    type="button"
                    title={t('chat.newMenu')}
                    aria-label={t('chat.newMenu')}
                    className="grid h-7 w-6 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-card hover:text-foreground"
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
                  {!singleUserMode ? (
                    <DropdownMenuItem className="h-8 cursor-pointer" onClick={() => onCreateDm?.()}>
                      <Users className="h-4 w-4 text-muted-foreground" />
                      {t('chat.newDm')}
                    </DropdownMenuItem>
                  ) : null}
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
            <div className="flex-1" />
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
                'grid h-8 w-8 shrink-0 place-items-center rounded-md transition-colors hover:bg-surface-2 hover:text-foreground',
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
              className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground min-[900px]:hidden"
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

        <div
          className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-2 pb-2"
          style={{ scrollbarGutter: 'stable' }}
        >
          {/* AI conversations */}
          <div>
            <SectionHeader
              label={t('chat.sections.conversations')}
              count={sortedAi.length || null}
              onCreate={onCreateConversation}
              createLabel={t('chat.new')}
            >
              <SortMenu
                value={prefs.ai.sort}
                options={aiSortOptions}
                onChange={(value) => updatePref('ai', { sort: value })}
              />
              <DisplayMenu>
                <DropdownMenuLabel className="px-2.5 pb-1 pt-1 text-[11px] font-medium text-muted-foreground/80">
                  {t('chat.sidebar.groupBy')}
                </DropdownMenuLabel>
                <DropdownMenuRadioGroup
                  value={prefs.ai.groupBy}
                  onValueChange={(value) => updatePref('ai', { groupBy: value })}
                >
                  <DropdownMenuRadioItem value="time" className="h-8 cursor-pointer">
                    {t('chat.sidebar.groupTime')}
                  </DropdownMenuRadioItem>
                  <DropdownMenuRadioItem value="none" className="h-8 cursor-pointer">
                    {t('chat.sidebar.groupNone')}
                  </DropdownMenuRadioItem>
                  <DropdownMenuRadioItem value="project" className="h-8 cursor-pointer">
                    {t('chat.sidebar.groupProject')}
                  </DropdownMenuRadioItem>
                </DropdownMenuRadioGroup>
                <DropdownMenuSeparator />
                <DropdownMenuLabel className="px-2.5 pb-1 pt-1 text-[11px] font-medium text-muted-foreground/80">
                  {t('chat.sidebar.filterProject')}
                </DropdownMenuLabel>
                <DropdownMenuRadioGroup
                  value={prefs.ai.projectFilter || 'all'}
                  onValueChange={(value) => updatePref('ai', { projectFilter: value })}
                >
                  <DropdownMenuRadioItem value="all" className="h-8 cursor-pointer">
                    {t('chat.sidebar.allProjects')}
                  </DropdownMenuRadioItem>
                  {projects.map((project) => (
                    <DropdownMenuRadioItem
                      key={project.id}
                      value={project.id}
                      className="h-8 cursor-pointer"
                    >
                      {project.name}
                    </DropdownMenuRadioItem>
                  ))}
                </DropdownMenuRadioGroup>
                <DropdownMenuSeparator />
                <DropdownMenuCheckboxItem
                  className="h-8 cursor-pointer"
                  checked={prefs.ai.showTime}
                  onCheckedChange={(checked) =>
                    updatePref('ai', { showTime: Boolean(checked) })
                  }
                >
                  {t('chat.sidebar.showTime')}
                </DropdownMenuCheckboxItem>
              </DisplayMenu>
            </SectionHeader>
            {loadingAi ? (
              <div className="space-y-1 px-1 py-1">
                {[0, 1, 2].map((index) => (
                  <div key={index} className="h-9 animate-pulse rounded-md bg-surface-2" />
                ))}
              </div>
            ) : sortedAi.length ? (
              aiGroups.map((group) => (
                <div key={group.key}>
                  {group.label ? (
                    <div className="px-2.5 pb-1 pt-2 text-[11px] font-medium text-muted-foreground/75">
                      {group.label}
                    </div>
                  ) : null}
                  {group.items.map((thread) => {
                    const timeLabel = prefs.ai.showTime
                      ? formatThreadTime(thread.updatedAt || thread.createdAt)
                      : ''
                    return (
                      <Row
                        key={thread.id}
                        active={String(thread.id) === String(activeAiThreadId)}
                        icon={
                          <MessageSquare className="h-3.5 w-3.5 shrink-0 text-muted-foreground/70" />
                        }
                        onClick={() => select(() => onSelectAiThread?.(thread.id))}
                        trailing={
                          <>
                            {timeLabel && editingId !== thread.id ? (
                              <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground/70 group-hover:hidden">
                                {timeLabel}
                              </span>
                            ) : null}
                            {editingId === thread.id ? (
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
                            )}
                            <RunningDot threadId={thread.id} running={thread.running} />
                          </>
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
                          <span className="flex min-w-0 flex-1 items-center gap-1.5">
                            <span className="min-w-0 flex-1 truncate">{titleOf(thread)}</span>
                            {projectLabelOf(thread) ? (
                              <span
                                title={projectLabelOf(thread)}
                                className="flex max-w-[72px] shrink-0 items-center gap-0.5 truncate rounded bg-surface-2 px-1 py-0.5 text-[10px] leading-none text-muted-foreground"
                              >
                                <Folder className="h-2.5 w-2.5 shrink-0" />
                                <span className="truncate">{projectLabelOf(thread)}</span>
                              </span>
                            ) : null}
                          </span>
                        )}
                      </Row>
                    )
                  })}
                </div>
              ))
            ) : (
              <p className="px-2.5 py-2 text-[12px] text-muted-foreground">
                {q ? t('chat.searchEmpty') : t('chat.empty.conversations')}
              </p>
            )}
          </div>

          {/* Channels */}
          <div className="mt-2 border-t border-border/60 pt-2">
            <SectionHeader
              label={t('chat.sections.channels')}
              count={filteredChannels.length || null}
              onCreate={onCreateChannel}
              createLabel={t('chat.newChannel')}
            >
              <SortMenu
                value={prefs.channels.sort}
                options={channelSortOptions}
                onChange={(value) => updatePref('channels', { sort: value })}
              />
              <DisplayMenu>
                <DropdownMenuCheckboxItem
                  className="h-8 cursor-pointer"
                  checked={prefs.channels.unreadOnly}
                  onCheckedChange={(checked) =>
                    updatePref('channels', { unreadOnly: Boolean(checked) })
                  }
                >
                  {t('chat.sidebar.unreadOnly')}
                </DropdownMenuCheckboxItem>
              </DisplayMenu>
            </SectionHeader>
            {filteredChannels.length ? (
              filteredChannels.map((channel) => (
                <Row
                  key={channel.id}
                  active={channel.id === activeChannelId}
                  icon={
                    <ChannelIcon
                      kind={channel.kind}
                      icon={channel.icon}
                      color={channel.icon_color}
                    />
                  }
                  label={channel.name || channel.id}
                  trailing={<UnreadBadge count={unreadForChannel(channel.id)} />}
                  onClick={() => select(() => onSelectChannel?.(channel.id))}
                />
              ))
            ) : (
              <p className="px-2.5 py-2 text-[12px] text-muted-foreground">
                {q
                  ? t('chat.searchEmpty')
                  : prefs.channels.unreadOnly
                    ? t('chat.sidebar.noUnread')
                    : t('chat.empty.channels')}
              </p>
            )}

          </div>

          {!singleUserMode ? (
            <>
              {/* Direct messages */}
              <div className="mt-2 border-t border-border/60 pt-2">
                <SectionHeader
                  label={t('chat.sections.dms')}
                  count={filteredDms.length || null}
                  onCreate={onCreateDm}
                  createLabel={t('chat.newDm')}
                >
                  <SortMenu
                    value={prefs.dms.sort}
                    options={channelSortOptions}
                    onChange={(value) => updatePref('dms', { sort: value })}
                  />
                  <DisplayMenu>
                    <DropdownMenuCheckboxItem
                      className="h-8 cursor-pointer"
                      checked={prefs.dms.unreadOnly}
                      onCheckedChange={(checked) =>
                        updatePref('dms', { unreadOnly: Boolean(checked) })
                      }
                    >
                      {t('chat.sidebar.unreadOnly')}
                    </DropdownMenuCheckboxItem>
                  </DisplayMenu>
                </SectionHeader>
                {filteredDms.length ? (
                  filteredDms.map((channel) => {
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
                  <p className="px-2.5 py-2 text-[12px] text-muted-foreground">
                    {q
                      ? t('chat.searchEmpty')
                      : prefs.dms.unreadOnly
                        ? t('chat.sidebar.noUnread')
                        : t('chat.empty.dms')}
                  </p>
                )}
              </div>
            </>
          ) : null}


        </div>

      </aside>
    </>
  )
}
