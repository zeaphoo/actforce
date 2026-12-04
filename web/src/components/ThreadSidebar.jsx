import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Check, MessageSquare, Pencil, Plus, Search, Trash2, X } from 'lucide-react'
import {
  createConversation,
  deleteThreadMessages,
  getConversations,
  updateConversationTitle,
} from '../lib/api'
import { useThreadIsRunning, useThreadStore, openSharedWS, sendSharedWS, awaitSharedWSOpen } from '../lib/threadStore'
import { getStoredIdentity } from '../lib/auth'
import { useI18n } from '../lib/i18n'
import { cn } from '../lib/utils'

function RunningDot({ threadId }) {
  const { t } = useI18n()
  const isRunning = useThreadIsRunning(threadId)
  if (!isRunning) return null
  return <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-action" title={t('chat.running')} />
}

export function useThreads(identityId) {
  const [threads, setThreads] = useState([])
  const [loading, setLoading] = useState(true)

  const loadThreads = useCallback(async () => {
    setLoading(true)
    try {
      const conversations = await getConversations()
      const mapped = (conversations || []).map((conv) => ({
        id: String(conv.id),
        title: conv.title || '',
        createdAt: conv.created_at,
        updatedAt: conv.updated_at,
        llmModelId: conv.llm_model_id || null,
        effectiveModelId: conv.effective_model_id || null,
        effectiveModelName: conv.effective_model_name || null,
        modelFallback: Boolean(conv.model_fallback),
      }))
      setThreads(mapped)

      const running = (conversations || []).filter((conv) => conv.running)
      if (running.length > 0) {
        const identity = getStoredIdentity() || ''
        openSharedWS(identity)
        try {
          await awaitSharedWSOpen()
          for (const conv of running) {
            const threadId = String(conv.id)
            useThreadStore.getState().setThreadRunning(threadId, true, null)
            sendSharedWS({ type: 'sync', conversation_id: threadId })
          }
        } catch {
          // Reconnect will retry on the next visibility change.
        }
      }
    } catch (error) {
      console.error('Failed to load conversations:', error)
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    loadThreads()
    const onTitle = (event) => {
      const { threadId, title } = event.detail || {}
      if (!threadId) return
      setThreads((prev) => prev.map((thread) => (thread.id === threadId ? { ...thread, title } : thread)))
    }
    window.addEventListener('thread-title-updated', onTitle)
    return () => window.removeEventListener('thread-title-updated', onTitle)
  }, [identityId, loadThreads])

  const createThread = useCallback(async (llmModelId = null) => {
    const conversation = await createConversation(null, llmModelId)
    const thread = {
      id: String(conversation.id),
      title: conversation.title || '',
      createdAt: conversation.created_at,
      updatedAt: conversation.updated_at,
      llmModelId: conversation.llm_model_id || null,
      effectiveModelId: conversation.effective_model_id || null,
      effectiveModelName: conversation.effective_model_name || null,
      modelFallback: Boolean(conversation.model_fallback),
    }
    setThreads((prev) => [thread, ...prev.filter((item) => item.id !== thread.id)])
    return thread
  }, [])

  const addThread = useCallback((thread) => {
    if (!thread?.id) return
    setThreads((prev) => [thread, ...prev.filter((item) => item.id !== String(thread.id))])
  }, [])

  const updateThread = useCallback((threadId, patch) => {
    setThreads((prev) => prev.map((thread) => (
      String(thread.id) === String(threadId) ? { ...thread, ...patch } : thread
    )))
  }, [])

  const deleteThread = useCallback(async (threadId) => {
    await deleteThreadMessages(threadId)
    setThreads((prev) => prev.filter((thread) => thread.id !== threadId))
  }, [])

  return { threads, loading, reload: loadThreads, createThread, addThread, updateThread, deleteThread }
}

export function ThreadSidebar({
  threads = [],
  activeThreadId,
  loading,
  onSelect,
  onCreate,
  onDelete,
  collapsed,
  mobileOpen,
  onCloseMobile,
  width = 280,
}) {
  const { t } = useI18n()
  const [query, setQuery] = useState('')
  const [searchOpen, setSearchOpen] = useState(false)
  const [editingId, setEditingId] = useState(null)
  const [editingValue, setEditingValue] = useState('')
  const inputRef = useRef(null)
  const searchRef = useRef(null)

  useEffect(() => {
    if (editingId) inputRef.current?.focus()
  }, [editingId])

  useEffect(() => {
    if (searchOpen) searchRef.current?.focus()
  }, [searchOpen])

  const closeSearch = useCallback(() => {
    setSearchOpen(false)
    setQuery('')
  }, [])

  const titleOf = (thread) =>
    !thread.title || thread.title === '新对话' ? t('chat.untitled') : thread.title

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return threads
    return threads.filter((thread) => titleOf(thread).toLowerCase().includes(q))
  }, [query, t, threads])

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

  if (collapsed) {
    return null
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
        <div className="flex flex-col gap-2 px-2.5 pb-2 pt-3">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onCreate}
              className="flex h-8 flex-1 items-center gap-1.5 rounded-md border border-border bg-card px-2.5 text-[13px] font-medium transition-colors hover:bg-surface-2"
            >
              <Plus className="h-3.5 w-3.5" />
              {t('chat.new')}
            </button>
            {threads.length > 0 || query ? (
              <button
                type="button"
                onClick={() => {
                  if (searchOpen) closeSearch()
                  else setSearchOpen(true)
                }}
                title={t('chat.search')}
                aria-label={t('chat.search')}
                aria-expanded={searchOpen}
                className={cn(
                  'grid h-7 w-7 shrink-0 place-items-center rounded-md transition-colors hover:bg-surface-2 hover:text-foreground',
                  searchOpen ? 'bg-surface-2 text-foreground' : 'text-muted-foreground',
                )}
              >
                <Search className="h-4 w-4" />
              </button>
            ) : null}
            <button
              type="button"
              onClick={onCloseMobile}
              title={t('common.close')}
              aria-label={t('common.close')}
              className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground min-[900px]:hidden"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
          {searchOpen ? (
            <div className="flex h-8 items-center gap-1.5 rounded-md border border-border bg-card px-2 transition-colors focus-within:border-primary">
              <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <input
                ref={searchRef}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key !== 'Escape') return
                  e.preventDefault()
                  if (query) setQuery('')
                  else closeSearch()
                }}
                onBlur={() => {
                  if (!query.trim()) closeSearch()
                }}
                placeholder={t('chat.search')}
                className="min-w-0 flex-1 bg-transparent text-[12px] text-foreground outline-none placeholder:text-muted-foreground/70"
              />
              {query ? (
                <button
                  type="button"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => {
                    setQuery('')
                    searchRef.current?.focus()
                  }}
                  title={t('chat.searchClear')}
                  aria-label={t('chat.searchClear')}
                  className="grid h-5 w-5 shrink-0 place-items-center rounded-sm text-muted-foreground hover:bg-surface-2 hover:text-foreground"
                >
                  <X className="h-3 w-3" />
                </button>
              ) : null}
            </div>
          ) : null}
        </div>

        <div className="min-h-0 flex-1 overflow-auto px-1.5 pb-3">
          <div className="px-2 pb-1 pt-2 text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
            {t('chat.groups.direct')}
          </div>
          {loading ? (
            <div className="space-y-1 px-1 py-2">
              {[0, 1, 2].map((i) => (
                <div key={i} className="h-7 animate-pulse rounded-sm bg-surface-2" />
              ))}
            </div>
          ) : filtered.length === 0 ? (
            <div className="px-2 py-6 text-center text-[12px] text-muted-foreground">
              {query ? (
                <span className="flex flex-col items-center gap-1.5">
                  <span>{t('chat.searchEmpty')}</span>
                  <button
                    type="button"
                    onClick={() => {
                      setQuery('')
                      searchRef.current?.focus()
                    }}
                    className="text-[12px] text-primary-text hover:underline"
                  >
                    {t('chat.searchClear')}
                  </button>
                </span>
              ) : (
                t('chat.empty.subtitle')
              )}
            </div>
          ) : (
            filtered.map((thread) => {
              const active = String(thread.id) === String(activeThreadId)
              return (
                <div
                  key={thread.id}
                  role="button"
                  tabIndex={0}
                  onClick={() => {
                    onSelect?.(thread.id)
                    onCloseMobile?.()
                  }}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' || e.key === ' ') {
                      e.preventDefault()
                      onSelect?.(thread.id)
                      onCloseMobile?.()
                    }
                  }}
                  className={cn(
                    'group flex h-8 w-full items-center gap-1.5 rounded-sm px-2 text-left text-[13px] transition-colors',
                    active
                      ? 'bg-primary-soft font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
                  )}
                >
                  <MessageSquare className="h-3.5 w-3.5 shrink-0 text-muted-foreground/70" />
                  {editingId === thread.id ? (
                    <input
                      ref={inputRef}
                      value={editingValue}
                      onChange={(e) => setEditingValue(e.target.value)}
                      onClick={(e) => e.stopPropagation()}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') saveRename(thread)
                        if (e.key === 'Escape') setEditingId(null)
                      }}
                      className="h-5 min-w-0 flex-1 rounded-sm border border-border bg-background px-1 text-[12px] outline-none"
                    />
                  ) : (
                    <span className="min-w-0 flex-1 truncate">{titleOf(thread)}</span>
                  )}
                  <RunningDot threadId={thread.id} />
                  {editingId === thread.id ? (
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation()
                        saveRename(thread)
                      }}
                      className="grid h-5 w-5 place-items-center rounded-sm hover:bg-surface-2"
                      aria-label={t('common.save')}
                    >
                      <Check className="h-3 w-3" />
                    </button>
                  ) : (
                    <span className="hidden items-center gap-0.5 group-hover:flex">
                      <button
                        type="button"
                        onClick={(e) => startRename(e, thread)}
                        title={t('common.rename')}
                        aria-label={t('common.rename')}
                        className="grid h-5 w-5 place-items-center rounded-sm hover:bg-card"
                      >
                        <Pencil className="h-3 w-3" />
                      </button>
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation()
                          onDelete?.(thread)
                        }}
                        title={t('common.delete')}
                        aria-label={t('common.delete')}
                        className="grid h-5 w-5 place-items-center rounded-sm hover:bg-card hover:text-destructive"
                      >
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </span>
                  )}
                </div>
              )
            })
          )}
        </div>
      </aside>
    </>
  )
}
