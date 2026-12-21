import { useCallback, useEffect, useMemo, useState } from 'react'
import { ChevronDown, ChevronRight, Loader2, RefreshCw } from 'lucide-react'
import { getSessionEntries } from '../../lib/api'
import { useI18n } from '../../lib/i18n'
import { getToolResultText } from '../../lib/agent/message-display.js'
import { cn } from '../../lib/utils'

function summarizeEntry(entry) {
  if (!entry || typeof entry !== 'object') return ''
  const type = entry.type
  if (type === 'message') {
    const message = entry.message || {}
    const role = message.role || 'message'
    if (role === 'assistant') {
      const blocks = Array.isArray(message.content) ? message.content : []
      const texts = blocks
        .map((block) => {
          if (block?.type === 'text' && typeof block.text === 'string') return block.text.trim()
          if (block?.type === 'toolCall') return `→ ${block.toolName || block.name || 'tool'}`
          if (block?.type === 'thinking') return '[thinking]'
          return ''
        })
        .filter(Boolean)
      return texts.join(' · ')
    }
    if (role === 'toolResult') {
      const text = getToolResultText(message)
      return `${message.toolName || 'tool'}: ${text}`
    }
    if (typeof message.content === 'string') return message.content
    if (Array.isArray(message.content)) {
      return message.content
        .map((block) => (block?.type === 'text' ? block.text : (block?.type || '')))
        .filter(Boolean)
        .join(' · ')
    }
    return ''
  }
  if (type === 'custom_message') {
    const content = typeof entry.content === 'string'
      ? entry.content
      : JSON.stringify(entry.content ?? '')
    return `${entry.customType || 'custom'}: ${content}`
  }
  if (type === 'custom') {
    return `${entry.customType || 'custom'}: ${JSON.stringify(entry.data ?? {})}`
  }
  if (type === 'model_change') return `${entry.provider || ''}/${entry.modelId || ''}`
  if (type === 'thinking_level_change') return String(entry.thinkingLevel || '')
  if (type === 'session_info') return String(entry.name || '')
  return ''
}

function entryLabel(entry) {
  if (!entry || typeof entry !== 'object') return ''
  if (entry.type === 'message') {
    const role = entry.message?.role || 'message'
    if (role === 'toolResult') return `toolResult · ${entry.message?.toolName || 'tool'}`
    if (role === 'user') return 'user'
    if (role === 'assistant') return 'assistant'
    return role
  }
  if (entry.type === 'custom' || entry.type === 'custom_message') {
    return `${entry.type} · ${entry.customType || 'custom'}`
  }
  return entry.type || 'entry'
}

function TraceEntry({ entry, index }) {
  const [open, setOpen] = useState(false)
  const summary = summarizeEntry(entry)
  return (
    <div className="border-b border-border/50 py-2 last:border-b-0">
      <button
        type="button"
        onClick={() => setOpen((value) => !value)}
        className="flex w-full items-start gap-2 text-left"
      >
        <span className="mt-0.5 text-muted-foreground">
          {open ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
        </span>
        <span className="w-8 shrink-0 pt-0.5 text-right font-mono text-[10px] text-muted-foreground/70">
          {index + 1}
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="rounded bg-surface-2 px-1.5 py-0.5 font-mono text-[10px] text-foreground">
              {entryLabel(entry)}
            </span>
            {entry.timestamp ? (
              <span className="text-[10px] text-muted-foreground/70">{entry.timestamp}</span>
            ) : null}
          </div>
          {summary ? (
            <div className="mt-1 break-words text-[12px] text-muted-foreground">
              {summary.length > 240 ? `${summary.slice(0, 239)}…` : summary}
            </div>
          ) : null}
        </div>
      </button>
      {open ? (
        <pre className="mt-2 max-h-72 overflow-auto rounded-lg border border-border bg-surface-1 p-2.5 text-[11px] leading-5 text-foreground">
          {JSON.stringify(entry, null, 2)}
        </pre>
      ) : null}
    </div>
  )
}

export function SubagentTrace({ sessionId }) {
  const { t } = useI18n()
  const [entries, setEntries] = useState([])
  const [hasMore, setHasMore] = useState(false)
  const [nextAfter, setNextAfter] = useState(null)
  const [total, setTotal] = useState(0)
  const [loading, setLoading] = useState(true)
  const [loadingMore, setLoadingMore] = useState(false)
  const [error, setError] = useState('')

  const loadFirst = useCallback(async () => {
    if (!sessionId) return
    setLoading(true)
    setError('')
    try {
      const page = await getSessionEntries(sessionId, { limit: 200 })
      setEntries(Array.isArray(page?.entries) ? page.entries : [])
      setHasMore(Boolean(page?.hasMore))
      setNextAfter(page?.nextAfter || null)
      setTotal(Number(page?.total || 0))
    } catch (next) {
      setError(next?.message || t('chat.subagent.loadFailed'))
    } finally {
      setLoading(false)
    }
  }, [sessionId, t])

  useEffect(() => {
    void loadFirst()
  }, [loadFirst])

  const loadMore = async () => {
    if (!nextAfter || loadingMore) return
    setLoadingMore(true)
    setError('')
    try {
      const page = await getSessionEntries(sessionId, { after: nextAfter, limit: 200 })
      setEntries((current) => [
        ...current,
        ...(Array.isArray(page?.entries) ? page.entries : []),
      ])
      setHasMore(Boolean(page?.hasMore))
      setNextAfter(page?.nextAfter || null)
      setTotal(Number(page?.total || total))
    } catch (next) {
      setError(next?.message || t('chat.subagent.loadFailed'))
    } finally {
      setLoadingMore(false)
    }
  }

  const header = useMemo(() => (
    <div className="flex items-center gap-2 text-[11px] text-muted-foreground">
      <span>{t('chat.subagent.traceCount', { count: entries.length, total })}</span>
    </div>
  ), [entries.length, total, t])

  if (loading && entries.length === 0) {
    return (
      <div className="flex items-center justify-center gap-2 py-10 text-[12px] text-muted-foreground">
        <Loader2 className="h-4 w-4 animate-spin" />
        {t('common.loading')}
      </div>
    )
  }

  return (
    <div aria-label={t('chat.subagent.trace')}>
      <div className="mb-2 flex items-center justify-between gap-2">
        {header}
        <button
          type="button"
          onClick={() => void loadFirst()}
          className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
        >
          <RefreshCw className={cn('h-3 w-3', loading ? 'animate-spin' : '')} />
          {t('common.reload')}
        </button>
      </div>
      {error ? (
        <div className="mb-2 rounded-md border border-destructive/20 bg-destructive/5 px-2.5 py-2 text-[12px] text-destructive">
          {error}
        </div>
      ) : null}
      {entries.length === 0 ? (
        <div className="py-10 text-center text-[12px] text-muted-foreground">
          {t('chat.subagent.traceEmpty')}
        </div>
      ) : (
        <div className="rounded-lg border border-border bg-card px-3">
          {entries.map((entry, index) => (
            <TraceEntry
              key={entry?.id || `entry-${index}`}
              entry={entry}
              index={index}
            />
          ))}
        </div>
      )}
      {hasMore ? (
        <div className="mt-3 flex justify-center">
          <button
            type="button"
            onClick={() => void loadMore()}
            disabled={loadingMore}
            className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-surface-1 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-60"
          >
            {loadingMore ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
            {loadingMore ? t('chat.loadingEarlier') : t('chat.subagent.loadMore')}
          </button>
        </div>
      ) : null}
    </div>
  )
}

export default SubagentTrace
