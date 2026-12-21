import { memo, useEffect, useRef, useState } from 'react'
import { ChevronLeft, ChevronRight, List, Loader2 } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { extractMinimapOutline } from '../../lib/agent/minimap-outline.js'
import { cn } from '../../lib/utils'

export const MINIMAP_COLLAPSED_KEY = 'actforce:chat-minimap-collapsed:v1'
const OUTLINE_UPDATE_INTERVAL_MS = 180

function loadCollapsed() {
  try {
    if (typeof localStorage !== 'undefined') {
      return localStorage.getItem(MINIMAP_COLLAPSED_KEY) === '1'
    }
  } catch {
    // storage unavailable
  }
  return false
}

function saveCollapsed(value) {
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(MINIMAP_COLLAPSED_KEY, value ? '1' : '0')
    }
  } catch {
    // ignore storage errors
  }
}

function ChatMinimapComponent({
  messages = [],
  hasMore = false,
  loadingMore = false,
  onLoadEarlier = null,
  onJump = null,
}) {
  const { t } = useI18n()
  const [collapsed, setCollapsed] = useState(loadCollapsed)
  const [outline, setOutline] = useState(() => extractMinimapOutline(messages))
  const latestMessagesRef = useRef(messages)
  const lastComputeRef = useRef(Date.now())
  const timerRef = useRef(null)
  const messagesRef = useRef(messages)

  // Only reschedule when the settled message array changes; streaming token
  // updates leave the reference untouched and never trigger a recompute.
  useEffect(() => {
    if (messagesRef.current === messages) return undefined
    messagesRef.current = messages
    latestMessagesRef.current = messages
    const run = () => {
      lastComputeRef.current = Date.now()
      setOutline(extractMinimapOutline(latestMessagesRef.current))
    }
    const elapsed = Date.now() - lastComputeRef.current
    if (elapsed >= OUTLINE_UPDATE_INTERVAL_MS) {
      if (timerRef.current) {
        clearTimeout(timerRef.current)
        timerRef.current = null
      }
      run()
    } else if (!timerRef.current) {
      timerRef.current = setTimeout(() => {
        timerRef.current = null
        run()
      }, OUTLINE_UPDATE_INTERVAL_MS - elapsed)
    }
    return undefined
  }, [messages])

  useEffect(() => () => {
    if (timerRef.current) clearTimeout(timerRef.current)
  }, [])

  const toggleCollapsed = () => {
    setCollapsed((value) => {
      const next = !value
      saveCollapsed(next)
      return next
    })
  }

  if (collapsed) {
    return (
      <aside className="pointer-events-none absolute right-3 top-3 z-20 hidden lg:flex">
        <button
          type="button"
          onClick={toggleCollapsed}
          title={t('chat.minimap.expand')}
          aria-label={t('chat.minimap.expand')}
          className="pointer-events-auto grid h-8 w-8 place-items-center rounded-lg border border-border bg-card/95 text-muted-foreground shadow-popover backdrop-blur transition-colors hover:bg-surface-2 hover:text-foreground"
        >
          <List className="h-3.5 w-3.5" />
        </button>
      </aside>
    )
  }

  const earlierCount = Math.max(1, outline.turnCount)

  return (
    <aside
      className="pointer-events-none absolute right-3 top-3 z-20 hidden max-h-[calc(100%-1.5rem)] lg:flex"
      aria-label={t('chat.minimap.title')}
    >
      <div className="pointer-events-auto flex max-h-full w-[190px] flex-col overflow-hidden rounded-lg border border-border bg-card/95 shadow-popover backdrop-blur">
        <div className="flex h-8 shrink-0 items-center gap-1.5 border-b border-border/70 px-2.5">
          <List className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          <span className="min-w-0 flex-1 truncate text-[11px] font-medium uppercase tracking-[0.05em] text-muted-foreground">
            {t('chat.minimap.title')}
          </span>
          <button
            type="button"
            onClick={toggleCollapsed}
            title={t('chat.minimap.collapse')}
            aria-label={t('chat.minimap.collapse')}
            className="grid h-6 w-6 shrink-0 place-items-center rounded text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
          >
            <ChevronRight className="h-3.5 w-3.5" />
          </button>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto p-1">
          {hasMore ? (
            <button
              type="button"
              onClick={() => onLoadEarlier?.()}
              disabled={loadingMore}
              className="mb-1 flex w-full items-center gap-1.5 rounded-md border border-border/70 bg-surface-1 px-2 py-1.5 text-left text-[11px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-60"
            >
              {loadingMore
                ? <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                : <ChevronLeft className="h-3 w-3 shrink-0" />}
              <span className="truncate">
                {loadingMore
                  ? t('chat.loadingEarlier')
                  : t('chat.minimap.earlier', { count: earlierCount })}
              </span>
            </button>
          ) : null}
          {outline.items.length === 0 ? (
            <div className="px-2 py-1.5 text-[11px] text-muted-foreground">
              {t('chat.minimap.empty')}
            </div>
          ) : null}
          <div className="space-y-0.5">
            {outline.items.map((item) => (
              <button
                key={item.id}
                type="button"
                onClick={() => onJump?.(item)}
                title={item.label}
                className={cn(
                  'flex w-full items-start gap-1.5 rounded-md px-2 py-1 text-left text-[11px] leading-4 transition-colors hover:bg-surface-2 hover:text-foreground',
                  item.kind === 'user'
                    ? 'font-medium text-foreground'
                    : 'text-muted-foreground',
                  item.kind === 'heading' && item.level === 2 ? 'pl-3' : '',
                  item.kind === 'heading' && item.level === 3 ? 'pl-4' : '',
                )}
              >
                <span
                  className={cn(
                    'mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full',
                    item.kind === 'user' ? 'bg-primary' : 'bg-muted-foreground/40',
                  )}
                />
                <span className="min-w-0 flex-1 truncate">{item.label}</span>
              </button>
            ))}
          </div>
        </div>
      </div>
    </aside>
  )
}

export const ChatMinimap = memo(ChatMinimapComponent)
export default ChatMinimap
