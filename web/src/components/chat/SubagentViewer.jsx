import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  Clock,
  Cpu,
  ExternalLink,
  Lightbulb,
  ListTree,
  Loader2,
  MessageSquare,
  RefreshCw,
  Wrench,
} from 'lucide-react'
import { getSessionContext } from '../../lib/api'
import { useI18n } from '../../lib/i18n'
import {
  collectToolResultMap,
  getToolResultImages,
  getToolResultText,
  isHiddenCustomMessage,
  toolResultStatus,
} from '../../lib/agent/message-display.js'
import {
  extractSubagentFromToolStep,
  formatDurationMs,
  isSubagentNotificationMessage,
  normalizeSubagentStatus,
  parseSubagentNotification,
} from '../../lib/subagent.js'
import { SubagentReport, SubagentStatusPill } from './SubagentReport'
import { MarkdownBody } from './MarkdownBody'
import { SubagentTrace } from './SubagentTrace'
import useUiStore from '../../lib/uiStore'
import { cn } from '../../lib/utils'

const PAGE_TAIL = 100

function enrichMessages(context) {
  const messages = Array.isArray(context?.messages) ? context.messages : []
  const entryIds = Array.isArray(context?.entryIds) ? context.entryIds : []
  return messages.map((message, index) => {
    if (!message || typeof message !== 'object') return message
    if (message._entryId === undefined && entryIds[index]) {
      return { ...message, _entryId: entryIds[index] }
    }
    return message
  })
}

function blockText(content) {
  if (typeof content === 'string') return content
  if (!Array.isArray(content)) return ''
  return content
    .map((block) => {
      if (typeof block === 'string') return block
      if (block?.type === 'text' && typeof block.text === 'string') return block.text
      return ''
    })
    .filter(Boolean)
    .join('\n')
}

function MessageImages({ content }) {
  if (!Array.isArray(content)) return null
  const images = content.filter((block) => block?.type === 'image')
  if (!images.length) return null
  return (
    <div className="mt-1.5 flex flex-wrap gap-2">
      {images.map((block, index) => {
        const src = block.url
          || (block.data ? `data:${block.mediaType || block.mimeType || 'image/png'};base64,${block.data}` : '')
          || block.source?.url
          || (block.source?.data ? `data:${block.source.media_type || block.source.mediaType || 'image/png'};base64,${block.source.data}` : '')
        if (!src) return null
        return (
          <img
            key={`img-${index}`}
            src={src}
            alt={block.name || 'image'}
            className="max-h-60 max-w-full rounded-md border border-border object-contain"
          />
        )
      })}
    </div>
  )
}

function ToolResultImages({ result }) {
  const { t } = useI18n()
  const openArtifact = useUiStore((state) => state.openArtifact)
  const images = getToolResultImages(result)
  if (images.length === 0) return null
  return (
    <div className="mt-1.5 flex flex-wrap gap-2">
      {images.map((image, index) => (
        <button
          key={`${image.url.slice(0, 32)}-${index}`}
          type="button"
          onClick={() => openArtifact({
            name: image.name || `tool-result-${index + 1}.png`,
            url: image.url,
            mime: image.mime,
            kind: 'image',
          })}
          title={t('chat.tool.openImage')}
          className="max-w-full overflow-hidden rounded-md border border-border bg-background"
        >
          <img
            src={image.url}
            alt={image.name || t('chat.tool.image')}
            loading="lazy"
            className="max-h-60 max-w-full object-contain"
          />
        </button>
      ))}
    </div>
  )
}

function ToolCallCard({ block, result, onOpenSubagent }) {
  const { t } = useI18n()
  const toolName = block.toolName || block.name || 'tool'
  const input = block.input || block.arguments || {}
  const status = toolResultStatus(result)
  const resultText = getToolResultText(result)
  const subagent = extractSubagentFromToolStep({
    toolName,
    input,
    result,
    status,
  })
  const args = Object.keys(input || {}).length ? JSON.stringify(input) : ''
  const canOpen = Boolean(subagent?.childSessionId && onOpenSubagent)
  return (
    <div className="my-1 rounded-lg border border-border bg-card px-2.5 py-2 text-[12px]">
      <div className="flex flex-wrap items-center gap-2">
        <Wrench className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        <span className="font-mono text-[11px] font-medium text-foreground">{toolName}</span>
        {subagent ? (
          <>
            <SubagentStatusPill status={subagent.status} />
            {subagent.profile ? (
              <span className="rounded bg-surface-2 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                {subagent.profile}
              </span>
            ) : null}
            {subagent.durationMs !== null ? (
              <span className="inline-flex items-center gap-1 text-[10px] tabular-nums text-muted-foreground">
                <Clock className="h-3 w-3" />
                {formatDurationMs(subagent.durationMs)}
              </span>
            ) : null}
          </>
        ) : (
          <span
            className={cn(
              'text-[10px]',
              status === 'error'
                ? 'text-destructive'
                : status === 'interrupted'
                  ? 'text-warning'
                  : 'text-muted-foreground',
            )}
          >
            {t(`chat.subagent.toolStatus_${status}`)}
          </span>
        )}
        {canOpen ? (
          <button
            type="button"
            onClick={() => onOpenSubagent({
              sessionId: subagent.childSessionId,
              description: subagent.description,
              profile: subagent.profile,
              status: subagent.status,
            })}
            className="ml-auto inline-flex h-6 items-center gap-1 rounded border border-border bg-surface-1 px-1.5 text-[10px] text-foreground hover:bg-surface-2"
          >
            <ExternalLink className="h-3 w-3" />
            {t('chat.subagent.openSession')}
          </button>
        ) : null}
      </div>
      {subagent?.description || subagent?.task ? (
        <div className="mt-1 text-[11px] text-muted-foreground">
          {subagent.description || subagent.task}
        </div>
      ) : null}
      {args ? (
        <pre className="mt-1 max-h-28 overflow-auto whitespace-pre-wrap break-all rounded bg-surface-1 px-2 py-1 font-mono text-[10px] text-muted-foreground">
          {args}
        </pre>
      ) : null}
      {resultText ? (
        <pre
          className={cn(
            'mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded px-2 py-1 text-[11px]',
            status === 'error'
              ? 'bg-destructive/5 text-destructive'
              : 'bg-surface-1 text-muted-foreground',
          )}
        >
          {resultText}
        </pre>
      ) : null}
      <ToolResultImages result={result} />
    </div>
  )
}

function ViewerMessage({ message, toolResults, pairedToolCallIds, onOpenSubagent }) {
  const { t } = useI18n()
  if (!message || typeof message !== 'object') return null
  if (message.role === 'system') return null
  if (message.role === 'custom' && isHiddenCustomMessage(message)) return null

  if (message.role === 'user') {
    const text = blockText(message.content)
    return (
      <div className="flex justify-end">
        <div className="max-w-[85%] rounded-xl bg-surface-2 px-3 py-2 text-[13px] leading-6 text-foreground">
          <div className="whitespace-pre-wrap break-words">{text}</div>
          <MessageImages content={message.content} />
        </div>
      </div>
    )
  }

  if (message.role === 'assistant') {
    const blocks = Array.isArray(message.content) ? message.content : []
    return (
      <div className="space-y-1.5">
        {blocks.map((block, index) => {
          if (!block || typeof block !== 'object') return null
          if (block.type === 'thinking') {
            const thinking = typeof block.thinking === 'string' ? block.thinking : ''
            if (!thinking.trim()) return null
            return (
              <details
                key={`thinking-${index}`}
                className="rounded-md border border-border/60 bg-surface-1/60 px-2 py-1.5 text-[12px] text-muted-foreground"
              >
                <summary className="flex cursor-pointer items-center gap-1.5 text-[11px]">
                  <Lightbulb className="h-3 w-3" />
                  {t('chat.processing.thinking')}
                  {block.deferred ? (
                    <span className="text-[10px] opacity-70">
                      ({t('chat.subagent.thinkingPreview')})
                    </span>
                  ) : null}
                </summary>
                <div className="mt-1 whitespace-pre-wrap break-words">
                  {thinking}
                </div>
              </details>
            )
          }
          if (block.type === 'toolCall') {
            const id = block.toolCallId || block.id || ''
            const result = id ? toolResults.get(id) : undefined
            return (
              <ToolCallCard
                key={`tool-${id || index}`}
                block={block}
                result={result}
                onOpenSubagent={onOpenSubagent}
              />
            )
          }
          if (block.type === 'text') {
            const text = typeof block.text === 'string' ? block.text : ''
            if (!text.trim()) return null
            return (
              <div key={`text-${index}`} className="prose prose-sm max-w-none text-[13px] leading-6">
                <MarkdownBody text={text} />
              </div>
            )
          }
          if (block.type === 'image') {
            return <MessageImages key={`image-${index}`} content={[block]} />
          }
          return null
        })}
        {message.stopReason === 'error' && message.errorMessage ? (
          <div className="rounded-md border border-destructive/20 bg-destructive/5 px-2.5 py-1.5 text-[12px] text-destructive">
            {message.errorMessage}
          </div>
        ) : null}
      </div>
    )
  }

  if (message.role === 'toolResult') {
    const id = message.toolCallId || ''
    if (id && pairedToolCallIds.has(id)) return null
    const status = toolResultStatus(message)
    const text = getToolResultText(message)
    return (
      <div
        className={cn(
          'rounded-lg border px-2.5 py-2 text-[12px]',
          status === 'error'
            ? 'border-destructive/20 bg-destructive/5 text-destructive'
            : 'border-border bg-surface-1 text-muted-foreground',
        )}
      >
        <div className="mb-1 font-mono text-[10px]">
          {message.toolName || 'toolResult'}
        </div>
        <div className="whitespace-pre-wrap break-words">{text}</div>
        <ToolResultImages result={message} />
      </div>
    )
  }

  if (message.role === 'custom') {
    if (isSubagentNotificationMessage(message)) {
      const notification = parseSubagentNotification(message)
      if (notification) {
        return (
          <SubagentReport
            notification={notification}
            onOpenSubagent={onOpenSubagent}
            className="max-w-none px-0"
          />
        )
      }
    }
    const text = blockText(message.content) || (typeof message.content === 'string' ? message.content : '')
    if (!text.trim()) return null
    if (message.display === false) return null
    return (
      <div className="rounded-lg border border-border/60 bg-surface-1 px-2.5 py-2 text-[12px] text-muted-foreground">
        <div className="mb-0.5 font-mono text-[10px] opacity-70">
          {message.customType || 'custom'}
        </div>
        <div className="whitespace-pre-wrap break-words">{text}</div>
      </div>
    )
  }

  if (message.role === 'bashExecution') {
    return (
      <div className="rounded-lg border border-border bg-surface-1 px-2.5 py-2 font-mono text-[11px] text-muted-foreground">
        <div>$ {message.command}</div>
        <pre className="mt-1 whitespace-pre-wrap break-words">{message.output}</pre>
      </div>
    )
  }
  return null
}

export function SubagentViewer({
  sessionId,
  meta = null,
  onOpenSubagent,
}) {
  const { t } = useI18n()
  const sessionRef = useRef(sessionId)
  sessionRef.current = sessionId
  const [view, setView] = useState('transcript')
  const [baseMessages, setBaseMessages] = useState([])
  const [baseHasMore, setBaseHasMore] = useState(false)
  const [baseOldestId, setBaseOldestId] = useState(null)
  const [older, setOlder] = useState({
    messages: [],
    hasMore: false,
    oldestEntryId: null,
    loaded: false,
  })
  const olderRef = useRef(older)
  olderRef.current = older
  const [info, setInfo] = useState(null)
  const [contextMeta, setContextMeta] = useState({ model: null, thinkingLevel: null })
  const [runningFlag, setRunningFlag] = useState(false)
  const [loading, setLoading] = useState(true)
  const [refreshing, setRefreshing] = useState(false)
  const [loadingEarlier, setLoadingEarlier] = useState(false)
  const [error, setError] = useState('')

  const applyLatest = useCallback((response) => {
    const context = response?.context || {}
    setBaseMessages(enrichMessages(context))
    setBaseHasMore(Boolean(context.hasMore))
    setBaseOldestId(context.oldestEntryId || null)
    setContextMeta({
      model: context.model || null,
      thinkingLevel: context.thinkingLevel || null,
    })
    if (response?.info) setInfo(response.info)
    setRunningFlag(Boolean(response?.running || response?.info?.running))
  }, [])

  const loadLatest = useCallback(async ({ silent = false } = {}) => {
    if (!sessionId) return
    if (!silent) setLoading(true)
    else setRefreshing(true)
    try {
      // Keep enough of the latest tail to cover already loaded older pages.
      const olderExtra = olderRef.current.loaded
        ? Math.min(900, olderRef.current.messages.length * 3)
        : 0
      const response = await getSessionContext(sessionId, {
        tail: Math.min(1000, PAGE_TAIL + olderExtra),
        deferThinking: true,
        deferMedia: true,
      })
      if (sessionRef.current !== sessionId) return
      applyLatest(response)
      setError('')
    } catch (next) {
      if (sessionRef.current !== sessionId) return
      if (!silent) setError(next?.message || t('chat.subagent.loadFailed'))
    } finally {
      if (sessionRef.current !== sessionId) return
      setLoading(false)
      setRefreshing(false)
    }
  }, [applyLatest, sessionId, t])

  useEffect(() => {
    setView('transcript')
    setBaseMessages([])
    setBaseHasMore(false)
    setBaseOldestId(null)
    setOlder({ messages: [], hasMore: false, oldestEntryId: null, loaded: false })
    setInfo(null)
    setContextMeta({ model: null, thinkingLevel: null })
    setRunningFlag(false)
    setError('')
    void loadLatest({ silent: false })
  }, [sessionId, loadLatest])

  const relation = info?.relation && typeof info.relation === 'object' ? info.relation : null
  const profile = relation?.profile
    || meta?.profile
    || contextMeta.model?.profile
    || null
  const description = relation?.description
    || meta?.description
    || info?.name
    || null
  const rawStatus = relation?.status
    || info?.subagentStatus
    || meta?.status
    || ''
  const status = normalizeSubagentStatus(rawStatus)
  const isRunning = runningFlag || info?.running === true
    || ['queued', 'starting', 'running'].includes(status)

  useEffect(() => {
    if (!sessionId || !isRunning) return undefined
    const timer = setInterval(() => {
      void loadLatest({ silent: true })
    }, 2000)
    return () => clearInterval(timer)
  }, [isRunning, loadLatest, sessionId])

  const effectiveMessages = useMemo(
    () => [...older.messages, ...baseMessages],
    [older.messages, baseMessages],
  )
  const effectiveHasMore = older.loaded ? older.hasMore : baseHasMore
  const effectiveOldestId = older.loaded ? older.oldestEntryId : baseOldestId

  const { toolResults, pairedToolCallIds } = useMemo(() => {
    const results = collectToolResultMap(effectiveMessages)
    const paired = new Set()
    for (const message of effectiveMessages) {
      if (message?.role !== 'assistant' || !Array.isArray(message.content)) continue
      for (const block of message.content) {
        if (block?.type === 'toolCall') {
          const id = block.toolCallId || block.id
          if (id) paired.add(id)
        }
      }
    }
    return { toolResults: results, pairedToolCallIds: paired }
  }, [effectiveMessages])

  const loadEarlier = async () => {
    if (!sessionId || !effectiveOldestId || loadingEarlier) return
    setLoadingEarlier(true)
    try {
      const response = await getSessionContext(sessionId, {
        tail: PAGE_TAIL,
        before: effectiveOldestId,
        deferThinking: true,
        deferMedia: true,
      })
      if (sessionRef.current !== sessionId) return
      const context = response?.context || {}
      const pageMessages = enrichMessages(context)
      setOlder((current) => ({
        messages: [...pageMessages, ...current.messages],
        hasMore: Boolean(context.hasMore),
        oldestEntryId: context.oldestEntryId || effectiveOldestId,
        loaded: true,
      }))
      setError('')
    } catch (next) {
      setError(next?.message || t('chat.subagent.loadFailed'))
    } finally {
      setLoadingEarlier(false)
    }
  }

  const modelLabel = contextMeta.model
    ? [contextMeta.model.provider, contextMeta.model.modelId].filter(Boolean).join('/')
    : (info?.model ? [info.model.provider, info.model.modelId].filter(Boolean).join('/') : '')
  const statusSource = isRunning && !['queued', 'starting', 'running'].includes(status)
    ? 'running'
    : status
  const displayDuration = formatDurationMs(meta?.durationMs)

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="shrink-0 border-b border-border px-4 py-3">
        <div className="flex flex-wrap items-start gap-2">
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <h3 className="truncate text-[14px] font-semibold text-foreground">
                {description || t('chat.subagent.viewerTitle')}
              </h3>
              <SubagentStatusPill status={statusSource} />
              {profile ? (
                <span className="rounded bg-surface-2 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                  {profile}
                </span>
              ) : null}
            </div>
            <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-muted-foreground">
              <span className="inline-flex items-center gap-1 font-mono">
                <ListTree className="h-3 w-3" />
                {sessionId}
              </span>
              {modelLabel ? (
                <span className="inline-flex items-center gap-1">
                  <Cpu className="h-3 w-3" />
                  {modelLabel}
                </span>
              ) : null}
              {contextMeta.thinkingLevel ? (
                <span>
                  {t('chat.subagent.thinking')}: {contextMeta.thinkingLevel}
                </span>
              ) : null}
              {displayDuration ? (
                <span className="inline-flex items-center gap-1 tabular-nums">
                  <Clock className="h-3 w-3" />
                  {displayDuration}
                </span>
              ) : null}
            </div>
          </div>
          <button
            type="button"
            onClick={() => void loadLatest({ silent: true })}
            disabled={refreshing}
            title={t('common.reload')}
            className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-60"
          >
            <RefreshCw className={cn('h-3.5 w-3.5', refreshing ? 'animate-spin' : '')} />
          </button>
        </div>
        <div className="mt-2 flex items-center gap-1">
          {[
            { id: 'transcript', label: t('chat.subagent.transcript'), icon: MessageSquare },
            { id: 'trace', label: t('chat.subagent.trace'), icon: ListTree },
          ].map((tab) => {
            const Icon = tab.icon
            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => setView(tab.id)}
                className={cn(
                  'inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 text-[12px] transition-colors',
                  view === tab.id
                    ? 'bg-surface-2 font-medium text-foreground'
                    : 'text-muted-foreground hover:bg-surface-2/70 hover:text-foreground',
                )}
              >
                <Icon className="h-3.5 w-3.5" />
                {tab.label}
              </button>
            )
          })}
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-3">
        {view === 'trace' ? (
          <SubagentTrace sessionId={sessionId} />
        ) : loading && effectiveMessages.length === 0 ? (
          <div className="flex items-center justify-center gap-2 py-12 text-[12px] text-muted-foreground">
            <Loader2 className="h-4 w-4 animate-spin" />
            {t('common.loading')}
          </div>
        ) : error && effectiveMessages.length === 0 ? (
          <div className="mx-auto flex max-w-md flex-col items-center gap-3 py-10 text-center">
            <div className="grid h-10 w-10 place-items-center rounded-full bg-destructive/10 text-destructive">
              <AlertTriangle className="h-4 w-4" />
            </div>
            <div className="text-[13px] text-destructive">{error}</div>
            <button
              type="button"
              onClick={() => void loadLatest({ silent: false })}
              className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-card px-2.5 text-[12px] hover:bg-surface-2"
            >
              {t('common.retry')}
            </button>
          </div>
        ) : effectiveMessages.length === 0 ? (
          <div className="py-12 text-center text-[12px] text-muted-foreground">
            {t('chat.subagent.empty')}
          </div>
        ) : (
          <div className="space-y-3">
            {effectiveHasMore ? (
              <div className="flex justify-center">
                <button
                  type="button"
                  onClick={() => void loadEarlier()}
                  disabled={loadingEarlier}
                  className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-surface-1 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-60"
                >
                  {loadingEarlier ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
                  {loadingEarlier ? t('chat.loadingEarlier') : t('chat.loadEarlier')}
                </button>
              </div>
            ) : null}
            {error ? (
              <div className="rounded-md border border-destructive/20 bg-destructive/5 px-2.5 py-1.5 text-[12px] text-destructive">
                {error}
              </div>
            ) : null}
            {effectiveMessages.map((message, index) => (
              <ViewerMessage
                key={message?._entryId || `msg-${index}`}
                message={message}
                toolResults={toolResults}
                pairedToolCallIds={pairedToolCallIds}
                onOpenSubagent={onOpenSubagent}
              />
            ))}
            {isRunning ? (
              <div className="flex items-center justify-center gap-1.5 py-2 text-[11px] text-muted-foreground">
                <Loader2 className="h-3 w-3 animate-spin" />
                {t('chat.subagent.liveRefreshing')}
              </div>
            ) : null}
          </div>
        )}
      </div>
    </div>
  )
}

export default SubagentViewer
