import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  ArrowUp,
  ArrowDown,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  FileCode,
  FileText,
  Folder,
  GitBranch,
  Loader2,
  MoreHorizontal,
  Paperclip,
  Pencil,
  Plus,
  RotateCcw,
  Scissors,
  Search,
  Sparkles,
  Square,
  Star,
  X,
  Code,
  FileQuestion,
  Hash,
  Lightbulb,
} from 'lucide-react'
import { useThreadStore, createDefaultThread } from '../lib/threadStore'
import { useInferenceHealthContext } from '../lib/inferenceHealth'
import { useI18n } from '../lib/i18n'
import { UserAvatar } from './UserAvatar'
import { useAuth } from '../lib/AuthContext'
import { useNavigate } from 'react-router-dom'
import { useIsMobile } from '../hooks/useIsMobile'
import { composerMaxHeight } from '../lib/responsive.js'
import useUiStore from '../lib/uiStore'
import { getModelCatalog, onModelCatalogChanged } from '../lib/llm'
import { onModelsRefreshed, requestStaleModelRefresh } from '../lib/models/model-refresh'
import { getAgentTools } from '../lib/api'
import { useAppConfig } from '../lib/AppConfigContext'
import {
  insertAtCompletion,
  isBrowseQuery,
  joinBrowsePath,
  parseAtToken,
  splitBrowseQuery,
} from '../lib/at-path.js'
import { fuzzyFilter } from '../lib/file-fuzzy.js'
import {
  buildSlashCommands,
  filterSlashCommands,
  findSlashCommand,
  lastAssistantText,
  parseSlashCompletion,
  parseSlashInput,
} from '../lib/slash-commands.js'
import { cn } from '../lib/utils'
import { toast } from './Toast'
import { DirectoryPicker } from './DirectoryPicker'
import { projectBaseName } from '../lib/projects'
import {
  DRAFT_THREAD_KEY,
  MAX_IMAGE_BYTES,
  MAX_IMAGE_ATTACHMENTS,
  collectTurnFiles,
  filterIncomingFiles,
  mergeRecallText,
  modelSupportsImageInput,
  normalizeQueueState,
} from '../lib/agent/session-client.js'
import { THINKING_LEVELS, getBackendCapabilities } from '../lib/agent/types.js'
import {
  collapsesProcessDetails,
  collectToolResultMap,
  extractMessageAttachments,
  getAssistantErrorMessage,
  isAssistantTruncated,
  isHiddenCustomMessage,
  splitFinalAssistantBlocks,
} from '../lib/agent/message-display.js'
import { getFinalAnswerViews } from '../lib/agent/turn-views.js'
import { buildProcessItems, findFinalAssistantIndex } from '../lib/agent/turn-process.js'
import { getTurnDurationMs, formatTurnDuration } from '../lib/agent/turn-duration.js'
import { liveProcessState } from '../lib/agent/process-live-state.js'
import { processFoldKey } from '../lib/agent/process-fold.js'
import {
  streamRateKey,
  streamRateStart,
  streamTokensPerSecond,
  updateTokenEstimateCache,
} from '../lib/agent/token-estimate.js'
import { resolveAssistantModelName } from '../lib/agent/model-display.js'
import { formatUsageParts } from '../lib/agent/message-usage.js'
import { messageRenderKeys } from '../lib/agent/message-keys.js'
import { findMessageIndexForTarget, resolveLocateTarget } from '../lib/session-search.js'
import {
  captureScrollAnchor,
  computeRestoreScrollTop,
  isNearBottom,
  scrollPositions,
} from '../lib/agent/chat-scroll.js'
import { buildDraftKey, composerDraftStore } from '../lib/draft-store.js'
import {
  MAX_SESSION_REFERENCES,
  expandSessionReferencesDetailed,
  fetchSessionReference,
  findSessionReferences,
  matchSessionCandidates,
  messageSegments,
  parseHashToken,
  sessionReferenceToken,
} from '../lib/session-reference.js'
import { buildQuotedSelection, quoteSeparator } from '../lib/quoted-selection.js'
import { MessageAttachments } from './chat/MessageAttachments'
import { QuoteSelectionPopover } from './chat/QuoteSelectionPopover'
import { MarkdownBody } from './chat/MarkdownBody'
import { ProcessFold } from './chat/ProcessFold'
import { AssistantMessageHeader, AssistantMessageStats } from './chat/AssistantMessageHeader'
import { BlockImage } from './chat/BlockImage'
import { ChatMinimap } from './chat/ChatMinimap'
import { SubagentReport } from './chat/SubagentReport'
import {
  isSubagentNotificationMessage,
  parseSubagentNotification,
} from '../lib/subagent.js'
import { TurnFiles } from './chat/TurnFiles'
import { TurnChanges } from './chat/TurnChanges'
import {
  ContextUsageMeter,
  SessionVitalsDialog,
  ToolPresetPicker,
} from './chat/SessionVitals'
import {
  mergeToolsResult,
  normalizeToolPreset,
  normalizeToolsResponse,
} from '../lib/agent/vitals.js'
import { forkedSessionTitle } from '../lib/branch-tree.js'
import { ConfirmDialog } from './ConfirmDialog'
import { FilePreviewPane } from './preview/FilePreviewPane'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from './ui/dropdown-menu'

function BrandMark({ className, iconClassName }) {
  const { ui } = useAppConfig()
  const [failed, setFailed] = useState(false)
  const logoUrl = ui?.logo_url || '/actforce-logo-a0.svg'
  return (
    <div
      className={cn(
        'grid shrink-0 place-items-center overflow-hidden rounded-lg border border-border bg-card',
        className,
      )}
    >
      {failed ? (
        <Lightbulb className={cn('text-muted-foreground', iconClassName)} />
      ) : (
        <img
          src={logoUrl}
          alt=""
          className={cn('object-contain', iconClassName)}
          onError={() => setFailed(true)}
        />
      )}
    </div>
  )
}

function userTextOf(message) {
  if (!message) return ''
  if (typeof message.content === 'string') return message.content
  if (!Array.isArray(message.content)) return ''
  return message.content
    .map((block) => (block?.type === 'text' && typeof block.text === 'string' ? block.text : ''))
    .filter(Boolean)
    .join('\n')
}

function userTextBlockIndex(message) {
  if (typeof message?.content === 'string') return 0
  if (!Array.isArray(message?.content)) return 0
  const index = message.content.findIndex(
    (block) => block?.type === 'text' && typeof block.text === 'string',
  )
  return index >= 0 ? index : 0
}

function SessionReferenceBlock({ reference, onOpenSession }) {
  const { t } = useI18n()
  const [expanded, setExpanded] = useState(false)
  const title = (reference?.title || '').trim()
    || (reference?.id || '').slice(0, 8)
    || t('chat.reference.untitled')
  const project = reference?.cwd ? projectBaseName(reference.cwd) : ''
  return (
    <div
      className="my-1.5 overflow-hidden rounded-lg border border-border bg-surface-1"
      data-reference-id={reference?.id || undefined}
    >
      <div className="flex min-w-0 items-center gap-1.5 px-2.5 py-1.5">
        <button
          type="button"
          onClick={() => setExpanded((value) => !value)}
          aria-expanded={expanded}
          title={reference?.path || undefined}
          className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-[12px] text-muted-foreground transition-colors hover:text-foreground"
        >
          {expanded
            ? <ChevronDown className="h-3 w-3 shrink-0" />
            : <ChevronRight className="h-3 w-3 shrink-0" />}
          <span className="truncate font-medium text-primary-text">{title}</span>
          {reference?.truncated ? (
            <span className="shrink-0 rounded bg-warning/15 px-1 py-0.5 text-[10px] leading-none text-warning">
              {t('chat.reference.truncated')}
            </span>
          ) : null}
          {project ? (
            <span className="shrink-0 truncate text-[11px] text-muted-foreground/80">· {project}</span>
          ) : null}
        </button>
        {onOpenSession ? (
          <button
            type="button"
            onClick={() => onOpenSession(reference.id)}
            title={t('chat.reference.openSource')}
            aria-label={t('chat.reference.openSource')}
            className="shrink-0 rounded-md border border-border px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
          >
            {t('chat.reference.open')}
          </button>
        ) : null}
      </div>
      {expanded ? (
        <pre className="max-h-80 overflow-auto border-t border-border bg-background/40 px-2.5 py-2 font-mono text-[11.5px] leading-5 whitespace-pre-wrap break-words text-muted-foreground">
          {reference?.body || ''}
        </pre>
      ) : null}
    </div>
  )
}

const finalAnswerViewCache = new WeakMap()

function UserMessage({ message, onFillToInput, onOpenSession }) {
  // Edit-and-resend reuses the composer fill path so users can modify text
  // before sending.
  const { t } = useI18n()
  const { user } = useAuth()
  const [copied, setCopied] = useState(false)
  const text = userTextOf(message)
  const segments = useMemo(() => messageSegments(text), [text])
  const hasReferences = segments.some((segment) => segment.kind === 'reference')
  const entryId = message?.entryId || message?.id || null
  const blockIndex = userTextBlockIndex(message)
  const attachments = extractMessageAttachments(message)
  const copy = async (value, setFlag) => {
    if (!value) return
    try {
      await navigator.clipboard.writeText(value)
      setFlag(true)
      setTimeout(() => setFlag(false), 1500)
    } catch {
      // clipboard may be unavailable
    }
  }
  return (
    <div
      className="group mx-auto flex w-full max-w-[780px] items-start justify-end gap-3 px-1 py-5"
      data-entry-id={entryId || undefined}
      data-message-role="user"
    >
      <div className="max-w-[600px] space-y-1.5">
        <div
          className="rounded-xl border border-border bg-surface-1 px-4 py-2.5 text-[14px] leading-6 text-foreground"
          data-block-index={blockIndex}
        >
          {hasReferences ? (
            <div className="space-y-1.5">
              {segments.map((segment, index) => (
                segment.kind === 'reference' ? (
                  <SessionReferenceBlock
                    key={`reference-${index}`}
                    reference={segment.reference}
                    onOpenSession={onOpenSession}
                  />
                ) : (
                  <div key={`text-${index}`} className="whitespace-pre-wrap break-words">
                    {segment.text}
                  </div>
                )
              ))}
            </div>
          ) : (text ? <div className="whitespace-pre-wrap break-words">{text}</div> : null)}
        </div>
        {attachments.length > 0 ? (
          <div className="flex justify-end">
            <MessageAttachments attachments={attachments} />
          </div>
        ) : null}
        <div className="flex items-center justify-end gap-1 opacity-0 transition-opacity duration-150 group-hover:opacity-100 focus-within:opacity-100">
          <button
            type="button"
            onClick={() => void copy(text, setCopied)}
            className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
            title={t('chat.actions.copy')}
            aria-label={t('chat.actions.copy')}
          >
            {copied ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
          </button>
          {onFillToInput && text ? (
            <button
              type="button"
              onClick={() => onFillToInput(text)}
              className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
              title={t('chat.actions.editResend')}
              aria-label={t('chat.actions.editResend')}
            >
              <Pencil className="h-3.5 w-3.5" />
            </button>
          ) : null}
        </div>
      </div>
      <UserAvatar user={user} size="md" />
    </div>
  )
}

function AssistantAnswer({
  message,
  isStreaming,
  turnFiles,
  turnCheckpoint = null,
  sessionId = null,
  cwd,
  modelProviders = [],
  currentModel = null,
  sessionModel = null,
  effectiveModelName = null,
  turnDurationMs,
  onOpenArtifact,
  onRetry,
  onFork,
  onCompact,
  isCompacting = false,
  compactDisabled = false,
}) {
  const { t } = useI18n()
  const [copied, setCopied] = useState(false)
  const [copiedMarkdown, setCopiedMarkdown] = useState(false)
  const [tps, setTps] = useState(null)
  const tokenEstimateCacheRef = useRef(new Map())
  const streamStartRef = useRef(null)
  const entryId = message?.entryId || message?.id || null
  const split = splitFinalAssistantBlocks(message, { isStreaming })
  const answerBlocks = split.answerBlocks
  const errorMessage = getAssistantErrorMessage(message, { isStreaming })
  const truncated = isAssistantTruncated(message, { isStreaming })
  const attachments = extractMessageAttachments({ ...message, content: answerBlocks })
  const textContent = answerBlocks
    .filter((block) => block?.type === 'text')
    .map((block) => block.text)
    .join('\n')
  const modelName = useMemo(() => resolveAssistantModelName(message, {
    providers: modelProviders,
    currentModel,
    sessionModel,
    effectiveModelName,
  }), [
    message?.provider,
    message?.model,
    message?.responseModel,
    modelProviders,
    currentModel,
    sessionModel,
    effectiveModelName,
  ])
  const estimatedTokens = useMemo(() => {
    if (!isStreaming) {
      tokenEstimateCacheRef.current = new Map()
      return 0
    }
    const blocks = Array.isArray(message?.content) ? message.content : []
    const next = updateTokenEstimateCache(tokenEstimateCacheRef.current, blocks)
    tokenEstimateCacheRef.current = next.cache
    return next.total
  }, [message?.content, isStreaming])
  const estimatedTokensRef = useRef(estimatedTokens)
  estimatedTokensRef.current = estimatedTokens
  const rateKey = streamRateKey(message)
  const rateKeyRef = useRef(rateKey)
  rateKeyRef.current = rateKey

  useEffect(() => {
    if (!isStreaming) {
      streamStartRef.current = null
      setTps(null)
      return undefined
    }
    const tick = () => {
      const tokens = estimatedTokensRef.current
      if (tokens === 0) return
      const now = Date.now()
      streamStartRef.current ??= streamRateStart(rateKeyRef.current, tokens, now)
      const rate = streamTokensPerSecond(streamStartRef.current, tokens, now)
      if (rate !== null) setTps(rate)
    }
    tick()
    const timer = setInterval(tick, 300)
    return () => clearInterval(timer)
  }, [isStreaming])

  const usageParts = useMemo(() => formatUsageParts(message?.usage), [message?.usage])
  const messageDurationMs = typeof message?.durationMs === 'number'
    && Number.isFinite(message.durationMs)
    && message.durationMs >= 0
    ? message.durationMs
    : undefined
  const durationMs = turnDurationMs === null
    ? undefined
    : (turnDurationMs ?? messageDurationMs)
  const durationText = !isStreaming && typeof durationMs === 'number'
    ? t('chat.turnDuration', { time: formatTurnDuration(durationMs) })
    : ''
  const copy = async (value, setFlag) => {
    if (!value) return
    try {
      await navigator.clipboard.writeText(value)
      setFlag(true)
      setTimeout(() => setFlag(false), 1500)
    } catch {
      // ignore
    }
  }
  if (answerBlocks.length === 0 && !errorMessage && attachments.length === 0 && turnFiles.length === 0 && !turnCheckpoint) return null

  return (
    <div
      className="group mx-auto flex w-full max-w-[780px] items-start gap-3 px-1 py-4"
      data-entry-id={entryId || undefined}
      data-message-role="assistant"
    >
      <BrandMark className="h-7 w-7" iconClassName="h-5 w-5" />
      <div className="min-w-0 flex-1 space-y-2 pt-0.5">
        <AssistantMessageHeader
          modelName={modelName}
          estimatedTokens={isStreaming ? Math.round(estimatedTokens) : 0}
          tps={isStreaming ? tps : null}
        />
        {answerBlocks.map((block, index) => {
          const sourceIndex = Array.isArray(message?.content)
            ? message.content.indexOf(block)
            : -1
          const blockIndex = sourceIndex >= 0 ? sourceIndex : index
          if (block?.type === 'text') {
            return (
              <div
                key={`text-${index}`}
                className="prose prose-sm max-w-none text-[14px] leading-[1.7]"
                data-block-index={blockIndex}
              >
                <MarkdownBody text={block.text || ''} isStreaming={isStreaming} />
              </div>
            )
          }
          if (block?.type === 'image') {
            return (
              <div key={`image-${index}`} data-block-index={blockIndex}>
                <BlockImage block={block} />
              </div>
            )
          }
          return null
        })}
        {attachments.length > 0 ? <MessageAttachments attachments={attachments} /> : null}
        {errorMessage ? (
          <div className="flex items-start gap-1.5 rounded-md border border-destructive/20 bg-destructive/5 px-2.5 py-1.5 text-[12px] text-destructive">
            <span className="mt-0.5 h-1.5 w-1.5 shrink-0 rounded-full bg-destructive" />
            <div className="min-w-0 flex-1 space-y-1.5">
              <div className="break-words">{errorMessage}</div>
              {onRetry ? (
                <button
                  type="button"
                  onClick={onRetry}
                  className="inline-flex items-center gap-1 rounded-md border border-current/20 px-2 py-0.5 text-[11px] font-medium transition-colors hover:bg-destructive/10"
                >
                  <RotateCcw className="h-3 w-3" />
                  {t('chat.actions.retry')}
                </button>
              ) : null}
            </div>
          </div>
        ) : null}
        {truncated ? (
          <div className="flex items-start gap-2 rounded-md border border-warning/30 bg-warning/10 px-2.5 py-1.5 text-[12px] text-warning">
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <div className="min-w-0 flex-1 space-y-1">
              <div>{t('chat.hints.truncated')}</div>
              <div className="text-[11px] opacity-80">{t('chat.hints.truncatedHint')}</div>
              {onCompact ? (
                <button
                  type="button"
                  onClick={onCompact}
                  disabled={isCompacting || compactDisabled}
                  className="inline-flex items-center gap-1 rounded-md border border-current/25 bg-warning/10 px-2 py-0.5 text-[11px] font-medium transition-colors hover:bg-warning/20 disabled:cursor-not-allowed disabled:opacity-60"
                >
                  {isCompacting ? <Loader2 className="h-3 w-3 animate-spin" /> : <Scissors className="h-3 w-3" />}
                  {isCompacting ? t('chat.hints.compacting') : t('chat.hints.truncatedContinue')}
                </button>
              ) : null}
            </div>
          </div>
        ) : null}
        {turnCheckpoint ? (
          <TurnChanges
            checkpoint={turnCheckpoint}
            fallbackFiles={turnFiles}
            sessionId={sessionId}
            cwd={cwd}
            onOpenArtifact={onOpenArtifact}
          />
        ) : turnFiles.length > 0 ? (
          <TurnFiles files={turnFiles} cwd={cwd} onOpen={onOpenArtifact} />
        ) : null}
        {!isStreaming ? (
          <AssistantMessageStats usageParts={usageParts} durationText={durationText} />
        ) : null}
        {!isStreaming && answerBlocks.length > 0 ? (
          <div className="flex items-center gap-1 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100">
            {textContent ? (
              <>
                <button
                  type="button"
                  onClick={() => void copy(textContent, setCopied)}
                  className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
                  title={t('chat.actions.copy')}
                  aria-label={t('chat.actions.copy')}
                >
                  {copied ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
                </button>
                <button
                  type="button"
                  onClick={() => void copy(textContent, setCopiedMarkdown)}
                  className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
                  title={t('chat.actions.copyMarkdown')}
                  aria-label={t('chat.actions.copyMarkdown')}
                >
                  {copiedMarkdown ? <Check className="h-3.5 w-3.5 text-success" /> : <FileCode className="h-3.5 w-3.5" />}
                </button>
              </>
            ) : null}
            {onFork ? (
              <button
                type="button"
                onClick={onFork}
                className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
                title={t('chat.branch.forkFromHere')}
                aria-label={t('chat.branch.forkFromHere')}
              >
                <GitBranch className="h-3.5 w-3.5" />
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  )
}

function buildGroups({
  messages,
  allMessages = messages,
  streamingMessage,
  keys,
  cwd,
  turnCheckpoints,
  activeToolResults,
  activePhase,
  isRunning = false,
}) {
  const groups = []
  let current = null
  const ensureGroup = (seedKey = 'stream') => {
    if (!current) {
      current = {
        key: `group-leading-${seedKey}`,
        legacyKey: seedKey,
        messages: [],
        keys: [],
      }
      groups.push(current)
    }
    return current
  }
  messages.forEach((message, index) => {
    if (!message || typeof message !== 'object') return
    if (message.role === 'system' || isHiddenCustomMessage(message)) return
    const messageKey = keys[index] ?? `msg-${index}`
    if (message.role === 'user') {
      current = {
        key: `group-${messageKey}`,
        legacyKey: messageKey,
        messages: [message],
        keys: [messageKey],
      }
      groups.push(current)
      return
    }
    const group = ensureGroup(messageKey)
    group.messages.push(message)
    group.keys.push(messageKey)
  })
  if (streamingMessage) {
    const group = ensureGroup('live:stream')
    group.messages.push({ ...streamingMessage, _streaming: true })
    group.keys.push('live:stream')
  }

  const canonicalResults = collectToolResultMap(allMessages)
  const toolResultsMap = new Map([...(activeToolResults || new Map()), ...canonicalResults])
  const checkpointsByAfter = new Map()
  for (const checkpoint of turnCheckpoints || []) {
    if (checkpoint?.afterEntryId) checkpointsByAfter.set(checkpoint.afterEntryId, checkpoint)
  }
  const runningIds = activePhase?.kind === 'running_tools'
    ? new Set((activePhase.tools || []).map((tool) => tool.id))
    : new Set()

  return groups.map((group) => {
    const userEntries = []
    const assistantMessages = []
    const notifications = []
    group.messages.forEach((message, index) => {
      const key = group.keys[index]
      if (message.role === 'user') {
        userEntries.push({ message, key })
      } else if (message.role === 'assistant') {
        assistantMessages.push(message)
      } else if (isSubagentNotificationMessage(message)) {
        const notification = parseSubagentNotification(message)
        if (notification) notifications.push({ message, key, notification })
      }
    })

    const finalAssistantIndex = findFinalAssistantIndex(group.messages, -1, group.messages.length)
    const finalMessage = finalAssistantIndex >= 0 ? group.messages[finalAssistantIndex] : null
    const finalStreaming = finalMessage?._streaming === true
    const finalViews = finalMessage
      ? getFinalAnswerViews(finalAnswerViewCache, finalMessage, { isStreaming: finalStreaming })
      : null
    const answerMessage = finalViews?.answer ?? null
    const answerBlocks = answerMessage?.content ?? []
    const hasAnswer = collapsesProcessDetails(answerMessage)

    const {
      items,
      messageCount,
      toolCallCount,
      stepCount,
      processEntryIds,
    } = buildProcessItems(group.messages, {
      toolResultsMap,
      runningIds,
      activePhase,
      isThreadRunning: isRunning,
      finalAssistantIndex,
    })

    let checkpoint = null
    for (let i = group.messages.length - 1; i >= 0; i -= 1) {
      const message = group.messages[i]
      if (message?.role === 'assistant' && message.entryId && checkpointsByAfter.has(message.entryId)) {
        checkpoint = checkpointsByAfter.get(message.entryId)
        break
      }
    }
    const turnFiles = assistantMessages.length > 0
      ? collectTurnFiles(group.messages, checkpoint, cwd)
      : []

    const anchorMessage = userEntries[0]?.message || group.messages[0] || null
    const anchorKey = userEntries[0]?.key || group.keys[0] || group.legacyKey || group.key
    const turnId = anchorMessage?.entryId || anchorMessage?.id || anchorKey || group.key
    const anchorTimestamp = typeof anchorMessage?.timestamp === 'number'
      && Number.isFinite(anchorMessage.timestamp)
      ? anchorMessage.timestamp
      : null
    const durationMs = userEntries.length > 0
      ? getTurnDurationMs(group.messages, 0, group.messages.length)
      : undefined
    // Live and settled renders share this key: anchored turns keep their
    // message key (including a live alias across persistence), while a leading
    // partial turn falls back to its persisted group entry id.
    const processGroupKey = userEntries.length > 0
      ? group.key
      : (anchorMessage?.entryId ? `group-${anchorMessage.entryId}` : group.key)

    return {
      key: group.key,
      processGroupKey,
      legacyTurnKey: anchorKey,
      turnId,
      anchorTimestamp,
      userEntries,
      processItems: items,
      processEntryIds,
      messageCount,
      toolCallCount,
      stepCount,
      durationMs,
      hasAnswer,
      finalAnswer: finalMessage ? {
        message: finalMessage,
        key: group.keys[finalAssistantIndex],
        answerBlocks,
      } : null,
      turnFiles,
      turnCheckpoint: checkpoint,
      notifications,
    }
  })
}

const SuggestionCard = ({ icon, title, description, onClick }) => (
  <button
    onClick={onClick}
    className="group flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-left transition-[border-color,background-color] duration-150 hover:border-border-strong hover:bg-surface-1"
  >
    <div className="grid h-9 w-9 shrink-0 place-items-center rounded-lg bg-surface-2 text-foreground">
      {icon}
    </div>
    <div className="min-w-0 flex-1">
      <h3 className="text-[13px] font-medium text-foreground">{title}</h3>
      <p className="mt-1 line-clamp-2 text-[12px] leading-5 text-muted-foreground">{description}</p>
    </div>
  </button>
)

function ScrollToBottom({ onClick }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="absolute -top-12 left-1/2 grid h-11 w-11 -translate-x-1/2 place-items-center rounded-full border border-border bg-card text-muted-foreground shadow-popover transition-colors hover:bg-surface-2 hover:text-foreground sm:h-9 sm:w-9"
    >
      <ArrowDown className="h-4 w-4" />
    </button>
  )
}

const AttachmentPreview = ({ attachment, onRemove, onPreview }) => {
  const { t } = useI18n()
  const isImage = attachment.file?.type?.startsWith('image/')
  return (
    <div className="group relative">
      {isImage && attachment.previewUrl ? (
        <div
          className="relative h-16 w-16 cursor-pointer overflow-hidden rounded-lg border border-border transition-colors hover:border-border-strong"
          onClick={() => onPreview?.(attachment)}
        >
          <img src={attachment.previewUrl} alt={attachment.file.name} className="h-full w-full object-cover" />
        </div>
      ) : (
        <div
          className="flex cursor-pointer items-center gap-2 rounded-lg border border-border bg-surface-1 px-2.5 py-2 transition-colors hover:border-border-strong"
          onClick={() => onPreview?.(attachment)}
        >
          <FileText className="h-4 w-4 text-muted-foreground" />
          <span className="max-w-40 truncate text-[13px] text-foreground" title={attachment.file.name}>
            {attachment.file.name}
          </span>
        </div>
      )}
      <button
        type="button"
        onClick={(event) => {
          event.stopPropagation()
          onRemove()
        }}
        className="absolute -right-2 -top-2 grid h-7 w-7 place-items-center rounded-full bg-destructive text-destructive-foreground opacity-100 transition-opacity sm:-right-1.5 sm:-top-1.5 sm:h-4 sm:w-4 sm:opacity-0 sm:group-hover:opacity-100"
        aria-label={t('common.delete')}
      >
        <X className="h-3.5 w-3.5 sm:h-3 sm:w-3" />
      </button>
    </div>
  )
}

const COMPOSER_HISTORY_KEY = 'actforce:composer-history:v1'
const MAX_COMPOSER_HISTORY = 50
let composerHistoryMemory = []

function loadComposerHistory() {
  try {
    if (typeof localStorage !== 'undefined') {
      const raw = localStorage.getItem(COMPOSER_HISTORY_KEY)
      if (raw) {
        const parsed = JSON.parse(raw)
        if (Array.isArray(parsed)) {
          return parsed
            .filter((item) => typeof item === 'string' && item.trim())
            .slice(0, MAX_COMPOSER_HISTORY)
        }
      }
    }
  } catch {
    // fall back to memory
  }
  return composerHistoryMemory.slice(0, MAX_COMPOSER_HISTORY)
}

function addComposerHistory(text) {
  const value = String(text ?? '').trim()
  if (!value) return loadComposerHistory()
  const next = [value, ...loadComposerHistory().filter((item) => item !== value)]
    .slice(0, MAX_COMPOSER_HISTORY)
  composerHistoryMemory = next
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(COMPOSER_HISTORY_KEY, JSON.stringify(next))
    }
  } catch {
    // keep memory copy
  }
  return next
}

function continueMarkdownList(value, start, end) {
  const selected = value.slice(start, end)
  if (selected.includes('\n')) return null
  const lineStart = value.lastIndexOf('\n', start - 1) + 1
  const nextBreak = value.indexOf('\n', start)
  const lineEnd = nextBreak === -1 ? value.length : nextBreak
  const line = value.slice(lineStart, lineEnd)
  const match = line.match(/^(\s*)(?:([-*+])|(\d+)([.)]))(\s+)(\[[ xX]\]\s+)?(.*)$/)
  if (!match) return null
  const [, indent, bullet, number, delimiter, space, task, rest] = match
  if (!rest.trim()) {
    return {
      value: value.slice(0, lineStart) + indent + value.slice(lineEnd),
      start: lineStart + indent.length,
      end: lineStart + indent.length,
    }
  }
  const marker = bullet || `${Number(number) + 1}${delimiter}`
  const taskPrefix = task ? '[ ] ' : ''
  const insertion = `\n${indent}${marker}${space}${taskPrefix}`
  const caret = start + insertion.length
  return {
    value: value.slice(0, start) + insertion + value.slice(end),
    start: caret,
    end: caret,
  }
}

function applySelectionIndent(value, start, end, outdent) {
  const indent = '  '
  if (!outdent && start === end) {
    return {
      value: value.slice(0, start) + indent + value.slice(start),
      start: start + indent.length,
      end: start + indent.length,
    }
  }
  const lineStart = value.lastIndexOf('\n', start - 1) + 1
  let lineEnd = value.indexOf('\n', end)
  if (lineEnd === -1) lineEnd = value.length
  const lines = value.slice(lineStart, lineEnd).split('\n')
  let deltaFirst = 0
  let deltaTotal = 0
  const nextLines = lines.map((line, index) => {
    if (!outdent) {
      deltaTotal += indent.length
      if (index === 0) deltaFirst = indent.length
      return indent + line
    }
    const match = line.match(/^[ \t]{1,2}/)
    const removed = match ? match[0].length : 0
    deltaTotal -= removed
    if (index === 0) deltaFirst = -removed
    return removed ? line.slice(removed) : line
  })
  const nextValue = value.slice(0, lineStart) + nextLines.join('\n') + value.slice(lineEnd)
  if (start === end) {
    const caret = Math.max(lineStart, start + deltaFirst)
    return { value: nextValue, start: caret, end: caret }
  }
  const nextStart = Math.max(lineStart, start + deltaFirst)
  const nextEnd = Math.max(nextStart, end + deltaTotal)
  return { value: nextValue, start: nextStart, end: nextEnd }
}

function isImeKeyEvent(event) {
  return Boolean(
    event?.isComposing
    || event?.nativeEvent?.isComposing
    || event?.keyCode === 229
    || event?.nativeEvent?.keyCode === 229
  )
}

export const ChatComposer = ({
  onSend,
  placeholder,
  allowAttachments = true,
  draftKey = '',
  onAttachmentsChange,
  clearAttachmentsRef,
  fillToInputRef,
  disabled,
  running,
  isSending,
  onAbort,
  onCompact,
  canCompact,
  allowQueue = true,
  modelPicker,
  thinkingPicker,
  toolPicker,
  projectPicker,
  contextUsage = null,
  autoCompaction = null,
  isCompacting = false,
  onAbortCompaction,
  onToggleAutoCompaction,
  onOpenVitals,
  imageInputSupported = null,
  modelName = '',
  cwd = null,
  slashCommands = [],
  onExecuteCommand,
  sessionChoices = [],
  insertRef = null,
}) => {
  const { t } = useI18n()
  const isMobile = useIsMobile()
  const [text, setText] = useState('')
  const [attachments, setAttachments] = useState([])
  const [preview, setPreview] = useState(null)
  const [dragActive, setDragActive] = useState(false)
  const [confirmUnsupported, setConfirmUnsupported] = useState(false)
  const [moreOpen, setMoreOpen] = useState(false)
  const moreButtonRef = useRef(null)
  const morePanelRef = useRef(null)
  const [caret, setCaret] = useState(0)
  const [menuIndex, setMenuIndex] = useState(0)
  const [dismissedKey, setDismissedKey] = useState('')
  const [fileCandidates, setFileCandidates] = useState([])
  const [fileLoading, setFileLoading] = useState(false)
  const [fileError, setFileError] = useState('')
  const [deliveryMode, setDeliveryMode] = useState('followUp')
  const fileInputRef = useRef(null)
  const textareaRef = useRef(null)
  const draftKeyRef = useRef(draftKey)
  const textRef = useRef(text)
  const submittingRef = useRef(null)
  const historyModeRef = useRef(false)
  const historyIndexRef = useRef(-1)
  const composingRef = useRef(false)
  textRef.current = text

  const persistDraft = useCallback((value, key = draftKeyRef.current) => {
    if (!key) return
    composerDraftStore.saveDraft(key, value)
  }, [])

  useEffect(() => {
    if (!isMobile) setMoreOpen(false)
  }, [isMobile])

  useEffect(() => {
    if (!moreOpen) return undefined
    const onPointerDown = (event) => {
      const target = event.target
      if (moreButtonRef.current?.contains(target)) return
      if (morePanelRef.current?.contains(target)) return
      if (target?.closest?.('[data-radix-popper-content-wrapper], [role="menu"]')) return
      setMoreOpen(false)
    }
    const onKeyDown = (event) => {
      if (event.key === 'Escape') setMoreOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [moreOpen])

  const resetHistoryNavigation = useCallback(() => {
    historyModeRef.current = false
    historyIndexRef.current = -1
  }, [])

  useEffect(() => {
    if (!running) setDeliveryMode('followUp')
  }, [running])

  useEffect(() => {
    if (fillToInputRef) {
      fillToInputRef.current = (value, options = {}) => {
        const incoming = String(value ?? '')
        const next = options.merge ? mergeRecallText(textRef.current, incoming) : incoming
        textRef.current = next
        setText(next)
        setCaret(next.length)
        setDismissedKey('')
        persistDraft(next)
        resetHistoryNavigation()
        requestAnimationFrame(() => {
          const el = textareaRef.current
          if (!el) return
          el.focus()
          const end = el.value.length
          try {
            el.setSelectionRange(end, end)
          } catch {
            // ignore unsupported selection
          }
        })
      }
    }
  }, [fillToInputRef, persistDraft, resetHistoryNavigation])

  useEffect(() => {
    if (!insertRef) return undefined
    const insertAtCaret = (value, options = {}) => {
      const incoming = String(value ?? '')
      if (!incoming) return
      const ta = textareaRef.current
      const current = textRef.current
      const focused = ta && typeof document !== 'undefined' && document.activeElement === ta
      const start = focused ? (ta.selectionStart ?? current.length) : current.length
      const end = focused ? (ta.selectionEnd ?? start) : current.length
      const before = current.slice(0, start)
      const prefix = options.quote ? quoteSeparator(before) : ''
      const next = current.slice(0, start) + prefix + incoming + current.slice(end)
      const caretPos = start + prefix.length + incoming.length
      textRef.current = next
      setText(next)
      setCaret(caretPos)
      setDismissedKey('')
      persistDraft(next)
      resetHistoryNavigation()
      requestAnimationFrame(() => {
        const el = textareaRef.current
        if (!el) return
        el.focus()
        try {
          el.setSelectionRange(caretPos, caretPos)
        } catch {
          // ignore unsupported selection
        }
      })
    }
    const handle = {
      insertText: (value) => insertAtCaret(value),
      insertQuote: (value) => insertAtCaret(value, { quote: true }),
    }
    insertRef.current = handle
    return () => {
      if (insertRef.current === handle) insertRef.current = null
    }
  }, [insertRef, persistDraft, resetHistoryNavigation])

  useEffect(() => {
    const loaded = draftKey ? composerDraftStore.loadDraft(draftKey) : ''
    draftKeyRef.current = draftKey
    setText(loaded)
    setCaret(0)
    setDismissedKey('')
    setMenuIndex(0)
    resetHistoryNavigation()
    return () => {
      const pending = submittingRef.current
      let valueToSave = textRef.current
      if (!valueToSave && pending && pending.key === draftKey) valueToSave = pending.text
      if (draftKey) composerDraftStore.saveDraft(draftKey, valueToSave)
      if (draftKey) composerDraftStore.flush()
    }
  }, [draftKey, resetHistoryNavigation])

  useEffect(() => {
    if (typeof window === 'undefined') return undefined
    const flush = () => composerDraftStore.flush()
    const onVisibility = () => {
      if (typeof document !== 'undefined' && document.visibilityState === 'hidden') flush()
    }
    window.addEventListener('pagehide', flush)
    document.addEventListener('visibilitychange', onVisibility)
    return () => {
      window.removeEventListener('pagehide', flush)
      document.removeEventListener('visibilitychange', onVisibility)
      flush()
    }
  }, [])

  useEffect(() => {
    const el = textareaRef.current
    if (!el) return undefined
    const resize = () => {
      el.style.height = 'auto'
      const viewport = typeof window !== 'undefined' ? window.visualViewport : null
      const viewportHeight = viewport?.height || (typeof window !== 'undefined' ? window.innerHeight : 800)
      const maxHeight = composerMaxHeight(viewportHeight)
      const nextHeight = Math.min(el.scrollHeight || 0, maxHeight)
      el.style.height = `${Math.max(nextHeight, 28)}px`
      el.style.overflowY = (el.scrollHeight || 0) > maxHeight ? 'auto' : 'hidden'
    }
    resize()
    if (typeof window === 'undefined') return undefined
    const viewport = window.visualViewport || null
    window.addEventListener('resize', resize)
    viewport?.addEventListener('resize', resize)
    return () => {
      window.removeEventListener('resize', resize)
      viewport?.removeEventListener('resize', resize)
    }
  }, [text, draftKey])

  useEffect(() => {
    if (!clearAttachmentsRef) return
    clearAttachmentsRef.current = () => {
      setAttachments((previous) => {
        previous.forEach((attachment) => {
          if (attachment.previewUrl) URL.revokeObjectURL(attachment.previewUrl)
        })
        attachmentsRef.current = []
        return []
      })
      onAttachmentsChange?.([])
    }
  }, [clearAttachmentsRef, onAttachmentsChange])

  const attachmentsRef = useRef([])
  attachmentsRef.current = attachments
  useEffect(() => () => {
    attachmentsRef.current.forEach((attachment) => {
      if (attachment.previewUrl) URL.revokeObjectURL(attachment.previewUrl)
    })
  }, [])

  const notifyAttachments = useCallback((next) => {
    onAttachmentsChange?.(next.map((item) => ({
      name: item.file.name,
      type: item.file.type,
      size: item.file.size,
      file: item.file,
      previewUrl: item.previewUrl,
    })))
  }, [onAttachmentsChange])

  const addFiles = useCallback((incomingFiles) => {
    if (!allowAttachments) return
    const files = Array.from(incomingFiles || []).filter(Boolean)
    if (files.length === 0) return
    const current = attachmentsRef.current
    const { accepted, rejected } = filterIncomingFiles(
      current.map((item) => item.file),
      files,
    )
    let countRejected = false
    for (const rejection of rejected) {
      if (rejection.reason === 'image_count') {
        countRejected = true
      } else if (rejection.reason === 'image_too_large') {
        const maxMb = Math.round((rejection.maxBytes || MAX_IMAGE_BYTES) / (1024 * 1024))
        toast.error(t('chat.composer.imageTooLarge', {
          name: rejection.file?.name || 'image',
          max: maxMb,
        }))
      }
    }
    if (countRejected) {
      toast.error(t('chat.composer.imageLimit', { max: MAX_IMAGE_ATTACHMENTS }))
    }
    if (accepted.length === 0) return
    const nextItems = accepted.map((file, index) => {
      const isImage = String(file.type || '').startsWith('image/')
      const name = file.name || (isImage
        ? `pasted-image-${Date.now()}-${index}.png`
        : `file-${Date.now()}-${index}`)
      const normalizedFile = file.name
        ? file
        : new File([file], name, { type: file.type || 'application/octet-stream' })
      return {
        id: `${Date.now()}-${Math.random().toString(36).slice(2, 9)}`,
        file: normalizedFile,
        previewUrl: isImage ? URL.createObjectURL(normalizedFile) : null,
      }
    })
    const updated = [...current, ...nextItems]
    attachmentsRef.current = updated
    setAttachments(updated)
    notifyAttachments(updated)
  }, [allowAttachments, notifyAttachments, t])

  const handleFileSelect = useCallback((event) => {
    const files = Array.from(event.target.files || [])
    if (files.length === 0) return
    addFiles(files)
    if (fileInputRef.current) fileInputRef.current.value = ''
  }, [addFiles])

  const handlePaste = useCallback((event) => {
    if (disabled || !allowAttachments) return
    const items = event.clipboardData?.items
    if (!items || items.length === 0) return
    const files = []
    for (const item of items) {
      if (item?.kind !== 'file') continue
      const file = item.getAsFile?.()
      if (file) files.push(file)
    }
    if (files.length === 0) return
    event.preventDefault()
    addFiles(files)
  }, [addFiles, allowAttachments, disabled])

  const handleDragOver = useCallback((event) => {
    if (disabled || !allowAttachments) return
    if (!Array.from(event.dataTransfer?.types || []).includes('Files')) return
    event.preventDefault()
    event.dataTransfer.dropEffect = 'copy'
    setDragActive(true)
  }, [allowAttachments, disabled])

  const handleDragLeave = useCallback((event) => {
    if (event.currentTarget?.contains?.(event.relatedTarget)) return
    setDragActive(false)
  }, [])

  const handleDrop = useCallback((event) => {
    event.preventDefault()
    setDragActive(false)
    if (disabled || !allowAttachments) return
    const files = Array.from(event.dataTransfer?.files || [])
    if (files.length > 0) addFiles(files)
  }, [addFiles, allowAttachments, disabled])

  const removeAttachment = (id) => {
    const current = attachmentsRef.current
    const target = current.find((item) => item.id === id)
    if (target?.previewUrl) URL.revokeObjectURL(target.previewUrl)
    const updated = current.filter((item) => item.id !== id)
    attachmentsRef.current = updated
    setAttachments(updated)
    notifyAttachments(updated)
  }

  const hasImageAttachments = attachments.some((item) => (
    String(item.file?.type || '').startsWith('image/')
  ))
  const imageUnsupported = hasImageAttachments && imageInputSupported === false

  const doSubmit = () => {
    if (disabled || isSending) return
    if (textRef.current.startsWith('/')) {
      void executeSlashText()
      return
    }
    const value = text.trim()
    if (!value && attachments.length === 0) return
    const rawText = text
    const currentKey = draftKeyRef.current
    setText('')
    resetHistoryNavigation()
    submittingRef.current = { key: currentKey, text: rawText }
    let resultPromise
    try {
      const sendOptions = running ? { streamingBehavior: deliveryMode } : undefined
      resultPromise = sendOptions ? onSend?.(value, sendOptions) : onSend?.(value)
    } catch (error) {
      resultPromise = Promise.reject(error)
    }
    Promise.resolve(resultPromise).then((result) => {
      if (result && result.ok === false) {
        const restored = rawText || String(result.restoredText ?? '')
        if (draftKeyRef.current === currentKey) {
          setText((current) => (
            current === '' || current === String(result.restoredText ?? '')
              ? restored
              : current
          ))
        }
        if (currentKey) {
          composerDraftStore.saveDraft(currentKey, restored)
          composerDraftStore.flush()
        }
        return
      }
      if (currentKey) composerDraftStore.clearDraft(currentKey)
      if (value) addComposerHistory(value)
    }).catch(() => {
      if (draftKeyRef.current === currentKey) {
        setText((current) => (current ? current : rawText))
      }
      if (currentKey) {
        composerDraftStore.saveDraft(currentKey, rawText)
        composerDraftStore.flush()
      }
    }).finally(() => {
      if (submittingRef.current?.key === currentKey) submittingRef.current = null
    })
  }

  const submit = () => {
    if (disabled || isSending) return
    if (text.startsWith('/')) {
      void executeSlashText()
      return
    }
    const value = text.trim()
    if (!value && attachments.length === 0) return
    if (imageUnsupported) {
      setConfirmUnsupported(true)
      return
    }
    doSubmit()
  }

  const handleTextChange = (event) => {
    const next = event.target.value
    setText(next)
    const position = event.target.selectionStart
    setCaret(Number.isFinite(position) ? position : next.length)
    setDismissedKey('')
    persistDraft(next)
    resetHistoryNavigation()
  }

  const syncCaretFromEvent = (event) => {
    const position = event?.currentTarget?.selectionStart
    if (Number.isFinite(position)) setCaret(position)
  }

  const slashCompletion = useMemo(
    () => parseSlashCompletion(text, caret),
    [text, caret],
  )
  const atToken = useMemo(
    () => (slashCompletion ? null : parseAtToken(text, caret)),
    [text, caret, slashCompletion],
  )
  const hashToken = useMemo(
    () => (slashCompletion ? null : parseHashToken(text, caret)),
    [text, caret, slashCompletion],
  )
  const slashDismissKey = slashCompletion ? `slash:${slashCompletion.start}:${slashCompletion.raw}` : ''
  const atDismissKey = atToken ? `at:${atToken.start}:${atToken.end}:${atToken.raw}` : ''
  const hashDismissKey = hashToken
    ? `hash:${hashToken.start}:${hashToken.end}:${hashToken.raw}`
    : ''
  const slashMenuOpen = Boolean(
    slashCompletion && dismissedKey !== slashDismissKey,
  )
  const atMenuOpen = Boolean(
    !slashCompletion && atToken && dismissedKey !== atDismissKey,
  )
  const hashMenuOpen = Boolean(
    hashToken && dismissedKey !== hashDismissKey,
  )
  const visibleSlashCommands = useMemo(
    () => filterSlashCommands(slashCommands || [], slashCompletion?.query || ''),
    [slashCommands, slashCompletion?.query],
  )
  const hashMatches = useMemo(
    () => matchSessionCandidates(sessionChoices || [], hashToken?.query || '', { cwd, limit: 50 }),
    [sessionChoices, hashToken?.query, cwd],
  )

  useEffect(() => {
    setMenuIndex(0)
  }, [
    slashCompletion?.query,
    atToken?.query,
    atToken?.start,
    atToken?.end,
    hashToken?.query,
    hashToken?.start,
    hashToken?.end,
  ])

  useEffect(() => {
    if (!atMenuOpen || !cwd) {
      setFileCandidates([])
      setFileLoading(false)
      setFileError('')
      return undefined
    }
    const query = atToken?.query ?? ''
    const controller = new AbortController()
    setFileCandidates([])
    setFileError('')
    const timer = setTimeout(async () => {
      setFileLoading(true)
      try {
        if (isBrowseQuery(query)) {
          const parts = splitBrowseQuery(query)
          const params = new URLSearchParams({ cwd, path: parts.dir })
          const response = await fetch(`/api/file-index/browse?${params.toString()}`, {
            signal: controller.signal,
          })
          if (!response.ok) throw new Error(`HTTP ${response.status}`)
          const data = await response.json()
          const entries = Array.isArray(data?.entries) ? data.entries : []
          const candidates = entries.map((entry) => {
            const isDir = Boolean(entry.isDir || entry.type === 'dir')
            const name = String(entry.name || '')
            const path = joinBrowsePath(parts.baseDir, name, isDir)
            return {
              id: `browse:${path}`,
              path,
              name,
              isDir,
              source: 'browse',
            }
          })
          if (!controller.signal.aborted) {
            setFileCandidates(fuzzyFilter(candidates, parts.prefix, (item) => item.name))
          }
        } else {
          const params = new URLSearchParams({ cwd, q: query, limit: '50' })
          const response = await fetch(`/api/file-index?${params.toString()}`, {
            signal: controller.signal,
          })
          if (!response.ok) throw new Error(`HTTP ${response.status}`)
          const data = await response.json()
          const items = Array.isArray(data?.items) ? data.items : []
          const candidates = items.map((item) => {
            const isDir = Boolean(item.isDir || item.type === 'dir')
            const rawPath = String(item.path || '')
            const path = isDir && !rawPath.endsWith('/') ? `${rawPath}/` : rawPath
            const name = path.split('/').filter(Boolean).pop() || path
            return {
              id: `index:${path}`,
              path,
              name,
              isDir,
              source: 'index',
            }
          })
          if (!controller.signal.aborted) {
            setFileCandidates(fuzzyFilter(candidates, query, (item) => item.path))
          }
        }
      } catch (error) {
        if (error?.name === 'AbortError') return
        if (!controller.signal.aborted) {
          setFileCandidates([])
          setFileError(error?.message || '')
        }
      } finally {
        if (!controller.signal.aborted) setFileLoading(false)
      }
    }, 300)
    return () => {
      clearTimeout(timer)
      controller.abort()
    }
  }, [atMenuOpen, atToken?.query, atToken?.start, atToken?.end, cwd])

  const fileMenuVisible = Boolean(
    atMenuOpen && (
      fileLoading
      || fileCandidates.length > 0
      || fileError
      || Boolean(atToken?.query)
    ),
  )
  const slashMenuVisible = Boolean(
    slashMenuOpen && visibleSlashCommands.length > 0,
  )
  const hashMenuVisible = Boolean(
    hashMenuOpen && hashToken && !slashMenuVisible && !atMenuOpen,
  )
  const activeMenuItems = slashMenuVisible
    ? visibleSlashCommands
    : (hashMenuVisible ? hashMatches : (atMenuOpen ? fileCandidates : []))
  const safeMenuIndex = activeMenuItems.length > 0
    ? Math.max(0, Math.min(menuIndex, activeMenuItems.length - 1))
    : 0

  const applyTextEdit = (edit) => {
    setText(edit.value)
    setCaret(edit.start)
    setDismissedKey('')
    persistDraft(edit.value)
    resetHistoryNavigation()
    requestAnimationFrame(() => {
      const el = textareaRef.current
      if (!el) return
      el.focus()
      try {
        el.setSelectionRange(edit.start, edit.end)
      } catch {
        // ignore unsupported selection
      }
    })
  }

  const closeCompletionMenu = () => {
    if (slashCompletion) {
      setDismissedKey(`slash:${slashCompletion.start}:${slashCompletion.raw}`)
    } else if (atToken) {
      setDismissedKey(`at:${atToken.start}:${atToken.end}:${atToken.raw}`)
    } else if (hashToken) {
      setDismissedKey(`hash:${hashToken.start}:${hashToken.end}:${hashToken.raw}`)
    }
  }

  const applyCommandResult = (result, raw) => {
    if (!result) return
    if (result.fillText !== undefined) {
      const next = String(result.fillText ?? '')
      applyTextEdit({ value: next, start: next.length, end: next.length })
      return
    }
    if (result.keepInput) return
    if (result.ok !== false && textRef.current === raw) {
      applyTextEdit({ value: '', start: 0, end: 0 })
    }
  }

  const acceptSlashItem = async (item, options = {}) => {
    if (!item) return
    const execute = options.execute === true
    if (item.kind === 'prompt') {
      const next = item.insertText || ''
      applyTextEdit({ value: next, start: next.length, end: next.length })
      return
    }
    const parsed = parseSlashInput(textRef.current)
    if (execute && item.kind === 'builtin' && item.action) {
      if (parsed && parsed.name === item.name && !parsed.args && !item.requiresArgs) {
        const result = await onExecuteCommand?.({ ...parsed, item })
        applyCommandResult(result, parsed.raw)
        return
      }
      if (parsed && parsed.name === item.name && item.requiresArgs && !parsed.args) {
        const next = item.insertText || `/${item.name} `
        applyTextEdit({ value: next, start: next.length, end: next.length })
        setDismissedKey(`slash:0:${next}`)
        return
      }
    }
    const next = item.insertText || item.command || ''
    applyTextEdit({ value: next, start: next.length, end: next.length })
    if (!item.acceptsArgs && !next.endsWith(' ')) {
      setDismissedKey(`slash:0:${next}`)
    }
  }

  const acceptFileItem = (item) => {
    if (!item || !atToken) return
    const edit = insertAtCompletion(
      textRef.current,
      atToken,
      item.path,
      { appendSpace: !item.isDir },
    )
    applyTextEdit(edit)
  }

  const acceptHashItem = (item) => {
    if (!item || !hashToken) return
    const current = textRef.current
    const activeReferences = findSessionReferences(current).filter((reference) => !reference.protected)
    if (activeReferences.length >= MAX_SESSION_REFERENCES) {
      toast.error(t('chat.reference.limitReached', { max: MAX_SESSION_REFERENCES }))
      return
    }
    const token = sessionReferenceToken({
      id: item.id,
      title: item.title || item.id.slice(0, 8),
    })
    const before = current.slice(0, hashToken.start)
    const after = current.slice(hashToken.end)
    const trailing = /^\s/.test(after) ? '' : ' '
    const insertion = `${token}${trailing}`
    const next = `${before}${insertion}${after}`
    const caretPos = hashToken.start + insertion.length
    applyTextEdit({ value: next, start: caretPos, end: caretPos })
  }

  const executeSlashText = async () => {
    const source = textRef.current
    if (!source.startsWith('/')) return false
    const parsed = parseSlashInput(source)
    if (!parsed) {
      if (source.trim() === '/' && visibleSlashCommands.length > 0) {
        await acceptSlashItem(visibleSlashCommands[safeMenuIndex], { execute: false })
      } else {
        const rawName = source.slice(1).trim().split(/\s+/)[0] || ''
        toast.error(t('chat.slash.unknown', { name: rawName }))
      }
      return true
    }
    const item = findSlashCommand(slashCommands, parsed.name)
    if (!item) {
      toast.error(t('chat.slash.unknown', { name: parsed.name }))
      return true
    }
    if (item.kind === 'prompt') {
      const next = parsed.args
        ? `${item.insertText}\n${parsed.args}`
        : item.insertText
      applyTextEdit({ value: next, start: next.length, end: next.length })
      return true
    }
    const result = await onExecuteCommand?.({ ...parsed, item })
    applyCommandResult(result, source)
    return true
  }

  const handleHistoryKey = (event, direction) => {
    const history = loadComposerHistory()
    if (history.length === 0) return false
    if (direction === 'up') {
      if (!historyModeRef.current && text !== '') return false
      event.preventDefault()
      const nextIndex = historyIndexRef.current < 0
        ? 0
        : Math.min(historyIndexRef.current + 1, history.length - 1)
      historyIndexRef.current = nextIndex
      historyModeRef.current = true
      const nextText = history[nextIndex]
      setText(nextText)
      setCaret(nextText.length)
      setDismissedKey('')
      persistDraft(nextText)
      requestAnimationFrame(() => {
        const el = textareaRef.current
        if (!el) return
        const end = el.value.length
        try {
          el.setSelectionRange(end, end)
        } catch {
          // ignore
        }
      })
      return true
    }
    if (!historyModeRef.current) return false
    event.preventDefault()
    const nextIndex = historyIndexRef.current - 1
    if (nextIndex < 0) {
      resetHistoryNavigation()
      setText('')
      setCaret(0)
      setDismissedKey('')
      persistDraft('')
      return true
    }
    historyIndexRef.current = nextIndex
    const nextText = history[nextIndex]
    setText(nextText)
    setCaret(nextText.length)
    setDismissedKey('')
    persistDraft(nextText)
    return true
  }

  const handleKeyDown = (event) => {
    if (isImeKeyEvent(event) || composingRef.current) return
    const modifier = event.metaKey || event.ctrlKey
    const menuKind = slashMenuVisible
      ? 'slash'
      : (hashMenuVisible
        ? 'hash'
        : (atMenuOpen && fileCandidates.length > 0 ? 'file' : null))
    const menuCount = menuKind === 'slash'
      ? visibleSlashCommands.length
      : (menuKind === 'hash'
        ? hashMatches.length
        : (menuKind === 'file' ? fileCandidates.length : 0))

    if (event.key === 'Escape' && (slashMenuOpen || atMenuOpen || hashMenuOpen)) {
      event.preventDefault()
      closeCompletionMenu()
      return
    }
    if (menuKind && menuCount > 0 && !modifier) {
      if (event.key === 'ArrowDown') {
        event.preventDefault()
        setMenuIndex((index) => (Math.min(index, menuCount - 1) + 1) % menuCount)
        return
      }
      if (event.key === 'ArrowUp') {
        event.preventDefault()
        setMenuIndex((index) => (Math.min(index, menuCount - 1) - 1 + menuCount) % menuCount)
        return
      }
      if (event.key === 'Tab' && !event.shiftKey) {
        event.preventDefault()
        if (menuKind === 'slash') {
          void acceptSlashItem(visibleSlashCommands[safeMenuIndex], { execute: false })
        } else if (menuKind === 'hash') {
          acceptHashItem(hashMatches[safeMenuIndex])
        } else {
          acceptFileItem(fileCandidates[safeMenuIndex])
        }
        return
      }
      if (event.key === 'Enter' && !event.shiftKey) {
        event.preventDefault()
        if (menuKind === 'slash') {
          void acceptSlashItem(visibleSlashCommands[safeMenuIndex], { execute: true })
        } else if (menuKind === 'hash') {
          acceptHashItem(hashMatches[safeMenuIndex])
        } else {
          acceptFileItem(fileCandidates[safeMenuIndex])
        }
        return
      }
    }

    if (event.key === 'Enter') {
      if (modifier) {
        event.preventDefault()
        submit()
        return
      }
      if (event.shiftKey) return
      if (text.startsWith('/') && !slashMenuVisible) {
        event.preventDefault()
        void executeSlashText()
        return
      }
      const el = event.currentTarget
      const selectionStart = el?.selectionStart ?? text.length
      const selectionEnd = el?.selectionEnd ?? selectionStart
      const listEdit = continueMarkdownList(text, selectionStart, selectionEnd)
      if (listEdit) {
        event.preventDefault()
        applyTextEdit(listEdit)
        return
      }
      event.preventDefault()
      submit()
      return
    }
    if (event.key === 'Tab') {
      event.preventDefault()
      const el = event.currentTarget
      const selectionStart = el?.selectionStart ?? text.length
      const selectionEnd = el?.selectionEnd ?? selectionStart
      applyTextEdit(applySelectionIndent(text, selectionStart, selectionEnd, event.shiftKey))
      return
    }
    if (event.altKey || modifier || event.shiftKey) return
    if (event.key === 'ArrowUp') {
      handleHistoryKey(event, 'up')
    } else if (event.key === 'ArrowDown') {
      handleHistoryKey(event, 'down')
    }
  }

  const openPreview = (attachment) => {
    const url = attachment.previewUrl || URL.createObjectURL(attachment.file)
    setPreview({ name: attachment.file.name, url, mime: attachment.file.type })
  }

  return (
    <>
      <div
        onPaste={handlePaste}
        onDragOver={handleDragOver}
        onDragLeave={handleDragLeave}
        onDrop={handleDrop}
        className={cn(
          'relative mx-auto w-full max-w-[780px] rounded-xl border border-border bg-card shadow-composer transition-[border-color,box-shadow] focus-within:border-primary/60',
          dragActive ? 'border-primary ring-1 ring-primary/30' : '',
        )}
      >
        {slashMenuVisible ? (
          <div
            className="absolute bottom-full left-0 z-30 mb-2 w-full overflow-hidden rounded-lg border border-border bg-popover text-popover-foreground shadow-popover"
            style={{ maxWidth: 'min(560px, calc(100vw - 2rem))' }}
          >
            <div className="max-h-[min(320px,45vh)] overflow-y-auto p-1.5">
              {['builtin', 'skills', 'prompts'].map((group) => {
                const entries = visibleSlashCommands
                  .map((item, index) => ({ item, index }))
                  .filter(({ item }) => item.group === group)
                if (entries.length === 0) return null
                return (
                  <div key={group}>
                    <div className="px-2 py-1 text-[10px] font-medium uppercase tracking-[0.06em] text-muted-foreground">
                      {t(`chat.slash.groups.${group}`)}
                    </div>
                    {entries.map(({ item, index }) => (
                      <button
                        key={item.id}
                        type="button"
                        onMouseEnter={() => setMenuIndex(index)}
                        onMouseDown={(event) => event.preventDefault()}
                        onClick={() => void acceptSlashItem(item, {
                          execute: Boolean(item.action && !item.requiresArgs),
                        })}
                        className={cn(
                          'flex w-full items-start gap-2 rounded-md px-2 py-1.5 text-left transition-colors',
                          index === safeMenuIndex ? 'bg-surface-2' : 'hover:bg-surface-1',
                        )}
                      >
                        <div className="min-w-0 flex-1">
                          <div className="truncate font-mono text-[12px] text-foreground">{item.label}</div>
                          <div className="mt-0.5 truncate text-[11px] text-muted-foreground">
                            {item.descriptionKey ? t(item.descriptionKey) : item.description}
                          </div>
                        </div>
                        {index === safeMenuIndex ? (
                          <span className="mt-0.5 shrink-0 text-[10px] text-muted-foreground">↵</span>
                        ) : null}
                      </button>
                    ))}
                  </div>
                )
              })}
            </div>
          </div>
        ) : null}
        {hashMenuVisible ? (
          <div
            className="absolute bottom-full left-0 z-30 mb-2 w-full overflow-hidden rounded-lg border border-border bg-popover text-popover-foreground shadow-popover"
            style={{ maxWidth: 'min(560px, calc(100vw - 2rem))' }}
          >
            <div className="flex items-center justify-between gap-2 border-b border-border px-2.5 py-1.5 text-[11px] text-muted-foreground">
              <span>{t('chat.reference.title', { count: hashMatches.length })}</span>
              <span className="font-mono text-[10px]">Tab / Enter</span>
            </div>
            <div className="max-h-[min(320px,45vh)] overflow-y-auto p-1.5">
              {hashMatches.length === 0 ? (
                <div className="px-2 py-2 text-[12px] text-muted-foreground">
                  {t('chat.reference.noMatches')}
                </div>
              ) : null}
              {hashMatches.map((item, index) => {
                const project = item.cwd ? projectBaseName(item.cwd) : ''
                return (
                  <button
                    key={item.id}
                    type="button"
                    onMouseEnter={() => setMenuIndex(index)}
                    onMouseDown={(event) => event.preventDefault()}
                    onClick={() => acceptHashItem(item)}
                    className={cn(
                      'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors',
                      index === safeMenuIndex ? 'bg-surface-2' : 'hover:bg-surface-1',
                    )}
                  >
                    <Hash className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                    <span className="min-w-0 flex-1 truncate text-[12px] text-foreground">
                      {item.title || item.id.slice(0, 8)}
                    </span>
                    {project ? (
                      <span className="max-w-[40%] shrink-0 truncate text-[10px] text-muted-foreground">
                        {project}
                      </span>
                    ) : null}
                    {index === safeMenuIndex ? (
                      <span className="shrink-0 text-[10px] text-muted-foreground">↵</span>
                    ) : null}
                  </button>
                )
              })}
            </div>
          </div>
        ) : null}
        {fileMenuVisible ? (
          <div
            className="absolute bottom-full left-0 z-30 mb-2 w-full overflow-hidden rounded-lg border border-border bg-popover text-popover-foreground shadow-popover"
            style={{ maxWidth: 'min(560px, calc(100vw - 2rem))' }}
          >
            <div className="max-h-[min(320px,45vh)] overflow-y-auto p-1.5">
              {fileLoading && fileCandidates.length === 0 ? (
                <div className="flex items-center gap-2 px-2 py-2 text-[12px] text-muted-foreground">
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  <span>{t('chat.composer.atLoading')}</span>
                </div>
              ) : null}
              {!fileLoading && fileError ? (
                <div className="px-2 py-2 text-[12px] text-destructive">{fileError}</div>
              ) : null}
              {!fileLoading && !fileError && fileCandidates.length === 0 ? (
                <div className="px-2 py-2 text-[12px] text-muted-foreground">
                  {t('chat.composer.atNoMatches')}
                </div>
              ) : null}
              {fileCandidates.map((item, index) => (
                <button
                  key={item.id}
                  type="button"
                  onMouseEnter={() => setMenuIndex(index)}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => acceptFileItem(item)}
                  className={cn(
                    'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left transition-colors',
                    index === safeMenuIndex ? 'bg-surface-2' : 'hover:bg-surface-1',
                  )}
                >
                  {item.isDir ? (
                    <Folder className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                  ) : (
                    <FileText className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                  )}
                  <span className="min-w-0 flex-1 truncate font-mono text-[12px] text-foreground">
                    {item.path}
                  </span>
                  {index === safeMenuIndex ? (
                    <span className="shrink-0 text-[10px] text-muted-foreground">↵</span>
                  ) : null}
                </button>
              ))}
            </div>
          </div>
        ) : null}
        {attachments.length > 0 ? (
          <div className="px-4 pb-0 pt-3">
            <div className="flex flex-wrap gap-2">
              {attachments.map((attachment) => (
                <AttachmentPreview
                  key={attachment.id}
                  attachment={attachment}
                  onRemove={() => removeAttachment(attachment.id)}
                  onPreview={openPreview}
                />
              ))}
            </div>
            {imageUnsupported ? (
              <div className="mt-2 flex items-start gap-1.5 rounded-md border border-warning/25 bg-warning/10 px-2.5 py-1.5 text-[11px] text-warning">
                <span className="mt-0.5 h-1.5 w-1.5 shrink-0 rounded-full bg-warning" />
                <span>
                  {t('chat.composer.imageUnsupported', {
                    model: modelName || t('chat.model.none'),
                  })}
                </span>
              </div>
            ) : null}
          </div>
        ) : null}
        {running && allowQueue && !isMobile ? (
          <div className="flex flex-wrap items-center gap-2 px-3 pt-2">
            <div
              role="group"
              aria-label={t('chat.composer.deliveryMode')}
              className="inline-flex items-center rounded-md border border-border bg-surface-1 p-0.5"
            >
              <button
                type="button"
                aria-pressed={deliveryMode === 'followUp'}
                onClick={() => setDeliveryMode('followUp')}
                className={cn(
                  'h-6 rounded px-2 text-[11px] font-medium transition-colors',
                  deliveryMode === 'followUp'
                    ? 'bg-card text-foreground shadow-sm'
                    : 'text-muted-foreground hover:text-foreground',
                )}
              >
                {t('chat.composer.modeFollowUp')}
              </button>
              <button
                type="button"
                aria-pressed={deliveryMode === 'steer'}
                onClick={() => setDeliveryMode('steer')}
                className={cn(
                  'h-6 rounded px-2 text-[11px] font-medium transition-colors',
                  deliveryMode === 'steer'
                    ? 'bg-card text-foreground shadow-sm'
                    : 'text-muted-foreground hover:text-foreground',
                )}
              >
                {t('chat.composer.modeSteer')}
              </button>
            </div>
            <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
              {t(`chat.composer.modeHint.${deliveryMode}`)}
            </span>
          </div>
        ) : null}
        <div className="flex items-end gap-1 px-2 pb-2 pt-2 sm:gap-1.5 sm:px-2.5 sm:pt-2.5">
          {allowAttachments ? (
            <button
              type="button"
              onClick={() => fileInputRef.current?.click()}
              disabled={disabled}
              className="grid h-11 w-11 shrink-0 place-items-center rounded-lg text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-50 sm:h-8 sm:w-8 sm:rounded-md"
              title={t('chat.composer.attach')}
              aria-label={t('chat.composer.attach')}
            >
              <Paperclip className="h-4 w-4" />
            </button>
          ) : null}
          <textarea
            ref={textareaRef}
            rows={1}
            value={text}
            disabled={disabled}
            onChange={handleTextChange}
            onKeyDown={handleKeyDown}
            onKeyUp={syncCaretFromEvent}
            onClick={syncCaretFromEvent}
            onSelect={syncCaretFromEvent}
            onFocus={syncCaretFromEvent}
            onCompositionStart={() => { composingRef.current = true }}
            onCompositionEnd={() => { composingRef.current = false }}
            style={{ maxHeight: 'max(80px, calc(var(--app-viewport-height, 100dvh) * 0.3))' }}
            className="min-h-7 flex-1 resize-none overflow-y-hidden border-0 bg-transparent px-1.5 py-1.5 text-[16px] leading-6 text-foreground outline-none placeholder:text-muted-foreground/70 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50 sm:py-1 sm:text-[14px]"
            placeholder={placeholder || t('chat.composer.placeholder')}
          />
          {running ? (
            <button
              type="button"
              onClick={() => onAbort?.()}
              className="grid h-11 w-11 shrink-0 place-items-center rounded-lg border border-border text-muted-foreground transition-colors hover:bg-surface-2 hover:text-destructive sm:h-8 sm:w-8"
              title={t('chat.composer.stop')}
              aria-label={t('chat.composer.stop')}
            >
              <Square className="h-3.5 w-3.5" />
            </button>
          ) : null}
          <button
            type="button"
            onClick={submit}
            disabled={disabled || isSending || (!text.trim() && attachments.length === 0)}
            className="grid h-11 w-11 shrink-0 place-items-center rounded-lg bg-primary text-primary-foreground transition-colors duration-150 hover:bg-primary/90 disabled:cursor-not-allowed disabled:bg-surface-2 disabled:text-muted-foreground/60 sm:h-8 sm:w-8"
            title={t('chat.composer.send')}
            aria-label={t('chat.composer.send')}
          >
            {isSending ? <Loader2 className="h-4 w-4 animate-spin" /> : <ArrowUp className="h-4 w-4" />}
          </button>
        </div>
        {allowAttachments ? (
          <input
            ref={fileInputRef}
            type="file"
            multiple
            onChange={handleFileSelect}
            className="hidden"
          />
        ) : null}
      </div>

      {projectPicker || modelPicker || thinkingPicker || toolPicker || contextUsage || canCompact || (isMobile && running && allowQueue) ? (
        <div className="relative mx-auto mt-1.5 w-full max-w-[780px] px-1.5">
          {isMobile ? (
            <>
              <button
                ref={moreButtonRef}
                type="button"
                onClick={() => setMoreOpen((value) => !value)}
                aria-expanded={moreOpen}
                aria-label={t('chat.composer.moreControls')}
                className="flex h-11 w-full min-w-0 items-center justify-between gap-2 rounded-lg border border-border bg-surface-1 px-3 text-[12px] font-medium text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
              >
                <span className="flex min-w-0 items-center gap-1.5">
                  <MoreHorizontal className="h-4 w-4 shrink-0" />
                  <span className="truncate">{t('chat.composer.moreControls')}</span>
                </span>
                <ChevronDown className={cn(
                  'h-3.5 w-3.5 shrink-0 transition-transform',
                  moreOpen && 'rotate-180',
                )} />
              </button>
              {moreOpen ? (
                <div
                  ref={morePanelRef}
                  data-more-popover
                  className="absolute bottom-full right-0 z-40 mb-2 w-[min(20rem,calc(100vw-1rem))] overflow-hidden rounded-xl border border-border bg-popover text-popover-foreground shadow-popover"
                >
                  <div className="flex items-center justify-between gap-2 border-b border-border px-3 py-1.5">
                    <span className="min-w-0 truncate text-[12px] font-medium">
                      {t('chat.composer.moreControls')}
                    </span>
                    <button
                      type="button"
                      onClick={() => setMoreOpen(false)}
                      title={t('common.close')}
                      aria-label={t('common.close')}
                      className="grid h-11 w-11 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                    >
                      <X className="h-4 w-4" />
                    </button>
                  </div>
                  <div
                    className="space-y-1 overflow-y-auto p-2"
                    style={{ maxHeight: 'calc(var(--app-viewport-height, 100dvh) - 7rem)' }}
                  >
                    {[projectPicker, modelPicker, thinkingPicker, toolPicker].filter(Boolean).map((picker, index) => (
                      <div
                        key={`mobile-picker-${index}`}
                        className="w-full min-w-0 [&_button]:h-11 [&_button]:w-full [&_button]:max-w-none [&_button]:justify-between"
                      >
                        {picker}
                      </div>
                    ))}
                    {running && allowQueue ? (
                      <div className="border-t border-border pt-2">
                        <div className="px-1 pb-1 text-[11px] font-medium uppercase tracking-[0.05em] text-muted-foreground/80">
                          {t('chat.composer.deliveryMode')}
                        </div>
                        <div
                          role="group"
                          aria-label={t('chat.composer.deliveryMode')}
                          className="inline-flex w-full items-center rounded-lg border border-border bg-surface-1 p-0.5"
                        >
                          <button
                            type="button"
                            aria-pressed={deliveryMode === 'followUp'}
                            onClick={() => setDeliveryMode('followUp')}
                            className={cn(
                              'h-10 flex-1 rounded-md px-2 text-[12px] font-medium transition-colors',
                              deliveryMode === 'followUp'
                                ? 'bg-card text-foreground shadow-sm'
                                : 'text-muted-foreground hover:text-foreground',
                            )}
                          >
                            {t('chat.composer.modeFollowUp')}
                          </button>
                          <button
                            type="button"
                            aria-pressed={deliveryMode === 'steer'}
                            onClick={() => setDeliveryMode('steer')}
                            className={cn(
                              'h-10 flex-1 rounded-md px-2 text-[12px] font-medium transition-colors',
                              deliveryMode === 'steer'
                                ? 'bg-card text-foreground shadow-sm'
                                : 'text-muted-foreground hover:text-foreground',
                            )}
                          >
                            {t('chat.composer.modeSteer')}
                          </button>
                        </div>
                        <p className="px-1 pt-1 text-[11px] text-muted-foreground">
                          {t(`chat.composer.modeHint.${deliveryMode}`)}
                        </p>
                      </div>
                    ) : null}
                    {contextUsage ? (
                      <button
                        type="button"
                        onClick={() => {
                          setMoreOpen(false)
                          onOpenVitals?.()
                        }}
                        className="flex h-11 w-full items-center justify-between gap-2 rounded-md border-t border-border px-2 text-left text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                        title={t('chat.context.openStats')}
                      >
                        <span>{t('chat.vitals.context')}</span>
                        <ContextUsageMeter contextUsage={contextUsage} />
                      </button>
                    ) : null}
                    <CompactControl
                      canCompact={canCompact}
                      autoCompaction={autoCompaction}
                      isCompacting={isCompacting}
                      running={running}
                      isSending={isSending}
                      onCompact={() => {
                        setMoreOpen(false)
                        onCompact?.()
                      }}
                      onAbortCompaction={() => {
                        setMoreOpen(false)
                        onAbortCompaction?.()
                      }}
                      onToggleAutoCompaction={onToggleAutoCompaction}
                      fullWidth
                    />
                  </div>
                </div>
              ) : null}
            </>
          ) : (
            <div className="flex flex-wrap items-center gap-1">
              {projectPicker}
              {modelPicker}
              {thinkingPicker}
              {toolPicker}
              <div className="ml-auto flex min-w-0 flex-wrap items-center justify-end gap-1">
                {contextUsage ? (
                  <button
                    type="button"
                    onClick={() => onOpenVitals?.()}
                    className="hidden h-7 items-center rounded-md px-1.5 transition-colors hover:bg-surface-2 sm:flex"
                    title={t('chat.context.openStats')}
                  >
                    <ContextUsageMeter contextUsage={contextUsage} />
                  </button>
                ) : null}
                <CompactControl
                  canCompact={canCompact}
                  autoCompaction={autoCompaction}
                  isCompacting={isCompacting}
                  running={running}
                  isSending={isSending}
                  onCompact={onCompact}
                  onAbortCompaction={onAbortCompaction}
                  onToggleAutoCompaction={onToggleAutoCompaction}
                />
              </div>
            </div>
          )}
        </div>
      ) : null}

      {preview ? (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
          onClick={() => setPreview(null)}
        >
          <div
            className="flex h-[90vh] w-full max-w-5xl flex-col overflow-hidden rounded-xl border border-border bg-background shadow-dialog"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="flex h-12 shrink-0 items-center justify-between border-b border-border px-3">
              <h3 className="truncate text-[13px] font-semibold">{preview.name}</h3>
              <button
                type="button"
                onClick={() => setPreview(null)}
                title={t('common.close')}
                aria-label={t('common.close')}
                className="grid h-11 w-11 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground sm:h-7 sm:w-7"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="min-h-0 flex-1">
              <FilePreviewPane name={preview.name} url={preview.url} mime={preview.mime} />
            </div>
          </div>
        </div>
      ) : null}

      <ConfirmDialog
        isOpen={confirmUnsupported}
        onClose={() => setConfirmUnsupported(false)}
        onConfirm={doSubmit}
        title={t('chat.composer.imageUnsupportedTitle')}
        message={t('chat.composer.imageUnsupportedConfirm', {
          model: modelName || t('chat.model.none'),
        })}
        confirmText={t('chat.composer.sendAnyway')}
        cancelText={t('common.cancel')}
        variant="warning"
      />
    </>
  )
}

function ModelPicker({ providers, value, sessionModel, effectiveName, fallback, disabled, onChange, onOpen, isAdmin = false, onConfigure }) {
  const { t } = useI18n()
  const [query, setQuery] = useState('')
  const enabledProviders = (providers || []).filter((provider) => (
    provider && provider.is_enabled !== false && provider.enabled !== false
  ))
  const allModels = enabledProviders.flatMap((provider) => (
    (provider.models || [])
      .filter((model) => model && model.is_enabled !== false && model.enabled !== false)
      .map((model) => ({
        ...model,
        providerName: provider.name,
        providerId: provider.id,
      }))
  ))
  const current = allModels.find((model) => model.id === value)
    || (sessionModel
      ? allModels.find((model) => (
        model.model_id === sessionModel.modelId
        && (!sessionModel.provider || model.providerId === sessionModel.provider)
      ))
      : null)
  const label = current?.name || current?.model_id || sessionModel?.name || effectiveName || t('chat.model.none')
  const hasModels = allModels.length > 0
  const selectedId = current?.id || value
  const normalizedQuery = query.trim().toLowerCase()
  const visibleProviders = enabledProviders.map((provider) => {
    const providerMatches = !normalizedQuery
      || (provider.name || '').toLowerCase().includes(normalizedQuery)
      || (provider.id || '').toLowerCase().includes(normalizedQuery)
    const models = (provider.models || []).filter((model) => (
      model
      && model.is_enabled !== false
      && model.enabled !== false
      && (providerMatches
        || !normalizedQuery
        || (model.name || '').toLowerCase().includes(normalizedQuery)
        || (model.model_id || '').toLowerCase().includes(normalizedQuery))
    ))
    return { ...provider, models }
  }).filter((provider) => provider.models.length > 0)

  return (
    <div className="relative shrink-0">
      <DropdownMenu onOpenChange={(open) => { if (open) onOpen?.(); else setQuery('') }}>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            disabled={disabled}
            title={fallback ? t('chat.model.fallback') : t('chat.model.select')}
            className="flex h-7 max-w-[220px] items-center gap-1.5 rounded-md border border-transparent bg-transparent px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:border-border hover:bg-surface-2 hover:text-foreground focus-visible:border-border focus-visible:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50"
          >
            <span className="truncate">{label}</span>
            {fallback ? (
              <span className="shrink-0 rounded bg-warning/15 px-1 py-0.5 text-[9px] font-medium leading-none text-warning">
                {t('chat.model.fallbackShort')}
              </span>
            ) : null}
            <ChevronDown className="h-2.5 w-2.5 shrink-0" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="max-h-[360px] w-[280px] overflow-y-auto">
          {hasModels ? (
            <div className="sticky top-0 z-10 -mx-1.5 -mt-1.5 mb-1 border-b border-border bg-popover px-1.5 py-1.5">
              <div className="flex h-7 items-center gap-1.5 rounded-md border border-border bg-background px-2 focus-within:border-primary">
                <Search className="h-3 w-3 shrink-0 text-muted-foreground" />
                <input
                  value={query}
                  onChange={(event) => setQuery(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key !== 'Escape') event.stopPropagation()
                  }}
                  placeholder={t('chat.model.search')}
                  className="h-full min-w-0 flex-1 bg-transparent text-[12px] text-foreground outline-none placeholder:text-muted-foreground/70"
                />
              </div>
            </div>
          ) : null}
          {!hasModels ? (
            isAdmin ? (
              <div className="space-y-2 px-2.5 py-2">
                <p className="text-[12px] text-muted-foreground">{t('chat.model.emptyAdminHint')}</p>
                <DropdownMenuItem
                  onSelect={() => onConfigure?.()}
                  className="text-[12px] font-medium text-action-text"
                >
                  {t('chat.model.configureModels')}
                </DropdownMenuItem>
              </div>
            ) : (
              <div className="px-2.5 py-2 text-[12px] leading-5 text-muted-foreground">
                {t('chat.model.contactAdmin')}
              </div>
            )
          ) : visibleProviders.length === 0 ? (
            <div className="px-2.5 py-2 text-[12px] text-muted-foreground">{t('chat.model.noMatches')}</div>
          ) : null}
          {visibleProviders.map((provider) => (
            <div key={provider.id}>
              <DropdownMenuLabel className="text-[11px] uppercase tracking-[0.06em] text-muted-foreground">
                {provider.name}
              </DropdownMenuLabel>
              {provider.models.map((model) => (
                <DropdownMenuItem
                  key={model.id}
                  onSelect={() => onChange(model.id)}
                  className="text-[13px]"
                >
                  <span className="min-w-0 flex-1 truncate">{model.name || model.model_id}</span>
                  {model.reasoning ? <span className="rounded bg-surface-2 px-1 text-[9px] text-primary-text">T</span> : null}
                  {model.is_default ? <Star className="h-3 w-3 fill-current text-primary-text" /> : null}
                  {model.id === selectedId ? <Check className="h-3.5 w-3.5" /> : null}
                </DropdownMenuItem>
              ))}
            </div>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
      {fallback ? (
        <span className="absolute right-0 top-0 h-1.5 w-1.5 rounded-full bg-warning" title={t('chat.model.fallback')} />
      ) : null}
    </div>
  )
}

const THINKING_LEVEL_ORDER = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']

function supportedThinkingLevels(model) {
  if (!model) return THINKING_LEVEL_ORDER.slice()
  if (!model.reasoning) return ['off']
  const map = model.thinking_level_map && typeof model.thinking_level_map === 'object'
    ? model.thinking_level_map
    : {}
  return THINKING_LEVEL_ORDER.filter((level) => {
    if (Object.prototype.hasOwnProperty.call(map, level)) return map[level] !== null
    return level !== 'xhigh' && level !== 'max'
  })
}

function clampThinkingLevel(level, supported) {
  const levels = Array.isArray(supported) && supported.length > 0 ? supported : ['off']
  if (levels.includes(level)) return level
  const index = THINKING_LEVEL_ORDER.indexOf(level)
  if (index < 0) return levels[0]
  for (let i = index + 1; i < THINKING_LEVEL_ORDER.length; i += 1) {
    if (levels.includes(THINKING_LEVEL_ORDER[i])) return THINKING_LEVEL_ORDER[i]
  }
  for (let i = index - 1; i >= 0; i -= 1) {
    if (levels.includes(THINKING_LEVEL_ORDER[i])) return THINKING_LEVEL_ORDER[i]
  }
  return levels[0]
}

function ThinkingPicker({ value, levels, thinkingLevelMap, disabled, onChange }) {
  const { t } = useI18n()
  const offered = Array.isArray(levels) && levels.length > 0 ? levels : THINKING_LEVELS
  const current = offered.includes(value) ? value : clampThinkingLevel(value, offered)
  return (
    <div className="relative shrink-0">
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            disabled={disabled}
            title={t('chat.thinking.select')}
            className="flex h-7 max-w-[160px] items-center gap-1.5 rounded-md border border-transparent bg-transparent px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:border-border hover:bg-surface-2 hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50"
          >
            <span className="truncate">{t(`chat.thinking.${current}`)}</span>
            <ChevronDown className="h-2.5 w-2.5 shrink-0" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="w-[190px]">
          <DropdownMenuLabel className="text-[11px] uppercase tracking-[0.06em] text-muted-foreground">
            {t('chat.thinking.label')}
          </DropdownMenuLabel>
          {offered.map((level) => {
            const mapped = thinkingLevelMap?.[level]
            const showMapped = typeof mapped === 'string' && mapped !== level
            return (
              <DropdownMenuItem key={level} onSelect={() => onChange(level)} className="text-[13px]">
                <span className="min-w-0 flex-1 truncate">
                  {t(`chat.thinking.${level}`)}
                  {showMapped ? (
                    <span className="ml-1 font-mono text-[10px] text-muted-foreground">({mapped})</span>
                  ) : null}
                </span>
                {level === current ? <Check className="h-3.5 w-3.5" /> : null}
              </DropdownMenuItem>
            )
          })}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  )
}

function CompactControl({
  canCompact,
  autoCompaction,
  isCompacting,
  running,
  isSending,
  onCompact,
  onAbortCompaction,
  onToggleAutoCompaction,
  fullWidth = false,
}) {
  const { t } = useI18n()
  if (!canCompact) return null
  const hasAuto = autoCompaction !== null && autoCompaction !== undefined
  if (isCompacting) {
    return (
      <button
        type="button"
        onClick={() => onAbortCompaction?.()}
        className={cn(
          'flex h-7 items-center justify-center gap-1 rounded-md px-2 text-[12px] leading-none text-destructive transition-colors hover:bg-destructive/10',
          fullWidth && 'h-11 w-full justify-start px-2',
        )}
        title={t('chat.abortCompact')}
      >
        <Square className="h-3 w-3" />
        <span>{t('chat.abortCompact')}</span>
      </button>
    )
  }
  const autoStatus = t(autoCompaction ? 'chat.autoCompaction.on' : 'chat.autoCompaction.off')
  const compactTitle = hasAuto
    ? t('chat.composer.compactMenuTitle', { auto: autoStatus })
    : t('chat.compact')
  return (
    <div className={cn('inline-flex items-center', fullWidth && 'flex w-full')}>
      <button
        type="button"
        onClick={() => onCompact?.()}
        disabled={running || isSending || !onCompact}
        title={compactTitle}
        className={cn(
          'flex h-7 items-center gap-1 rounded-md px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50',
          fullWidth && 'h-11 flex-1 justify-start px-2',
        )}
      >
        <Scissors className="h-3 w-3 shrink-0" />
        <span>{t('chat.compact')}</span>
        {hasAuto && autoCompaction ? (
          <Sparkles
            className="h-3 w-3 shrink-0 text-primary-text"
            aria-label={t('chat.autoCompaction.label')}
          />
        ) : null}
      </button>
      {hasAuto ? (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              disabled={!onToggleAutoCompaction}
              title={t('chat.autoCompaction.title')}
              aria-label={t('chat.autoCompaction.label')}
              className={cn(
                'flex h-7 w-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50',
                fullWidth && 'h-11 w-11 shrink-0',
              )}
            >
              <ChevronDown className="h-3 w-3" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-[220px]">
            <DropdownMenuItem
              disabled={!onToggleAutoCompaction}
              onSelect={() => onToggleAutoCompaction?.(!autoCompaction)}
              className="text-[13px]"
            >
              <span className="min-w-0 flex-1">{t('chat.autoCompaction.label')}</span>
              <span className="rounded bg-surface-2 px-1 py-0.5 text-[10px]">
                {autoStatus}
              </span>
              {autoCompaction ? <Check className="h-3.5 w-3.5" /> : null}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      ) : null}
    </div>
  )
}

function ProjectPicker({ projects, cwd, disabled, onChange, onCreateRequest }) {
  const { t } = useI18n()
  const list = projects || []
  const current = list.find((project) => project.root_dir === cwd)
  const label = current?.name || (cwd ? projectBaseName(cwd) : t('chat.project.none'))
  return (
    <div className="relative min-w-0">
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            disabled={disabled}
            title={current ? `${label} (${current.root_dir})` : t('chat.project.select')}
            className="flex h-7 min-w-0 max-w-[min(180px,40vw)] items-center gap-1.5 rounded-md border border-transparent bg-transparent px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:border-border hover:bg-surface-2 hover:text-foreground focus-visible:border-border focus-visible:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50"
          >
            <Folder className="h-3 w-3 shrink-0" />
            <span className="min-w-0 truncate">{label}</span>
            <ChevronDown className="h-2.5 w-2.5 shrink-0" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="max-h-[360px] w-[min(300px,calc(100vw-1rem))] overflow-y-auto">
          <DropdownMenuLabel className="text-[11px] uppercase tracking-[0.06em] text-muted-foreground">
            {t('chat.project.directories')}
          </DropdownMenuLabel>
          {list.map((project) => (
            <DropdownMenuItem
              key={project.id}
              onSelect={() => onChange(project.root_dir)}
              className="items-start py-1.5 text-[13px]"
            >
              <Folder className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1">
                <span className="flex min-w-0 items-center gap-1">
                  <span className="truncate">{project.name}</span>
                  {project.is_default ? (
                    <span className="shrink-0 rounded-sm bg-surface-2 px-1 py-0.5 text-[10px] text-muted-foreground">
                      {t('projects.defaultBadge')}
                    </span>
                  ) : null}
                </span>
                <span className="mt-0.5 block truncate font-mono text-[10px] text-muted-foreground/75">
                  {project.root_dir}
                </span>
              </span>
              {project.root_dir === cwd ? <Check className="mt-0.5 h-3.5 w-3.5 shrink-0" /> : null}
            </DropdownMenuItem>
          ))}
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => onCreateRequest?.()} className="text-[13px]">
            <Plus className="h-3.5 w-3.5 text-muted-foreground" />
            {t('chat.project.newProject')}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  )
}

function QueueMessageItem({ text }) {
  const { t } = useI18n()
  const [expanded, setExpanded] = useState(false)
  const value = String(text ?? '').trim()
  if (!value) return null
  const expandable = value.length > 160 || value.includes('\n')
  return (
    <li className="rounded-md border border-border/60 bg-card px-2.5 py-1.5">
      <span
        className={cn(
          'block whitespace-pre-wrap break-words text-[12px] leading-5 text-foreground',
          !expanded && 'line-clamp-2',
          expanded && 'max-h-48 overflow-y-auto',
        )}
      >
        {value}
      </span>
      {expandable ? (
        <button
          type="button"
          onClick={() => setExpanded((current) => !current)}
          className="mt-0.5 text-[11px] font-medium text-muted-foreground transition-colors hover:text-foreground"
        >
          {expanded ? t('chat.queue.showLess') : t('chat.queue.showMore')}
        </button>
      ) : null}
    </li>
  )
}

function QueuePanel({ queued, onRecall, onClear, busy = false }) {
  const { t } = useI18n()
  const groups = [
    { key: 'steering', label: t('chat.queue.steering'), items: queued.steering },
    { key: 'followUp', label: t('chat.queue.followUp'), items: queued.followUp },
    { key: 'parked', label: t('chat.queue.parked'), items: queued.parked },
  ].filter((group) => group.items.length > 0)
  const total = groups.reduce((sum, group) => sum + group.items.length, 0)
  if (total === 0) return null
  return (
    <div className="mx-auto w-full max-w-[780px] overflow-hidden rounded-lg border border-border bg-surface-1 shadow-sm">
      <div className="flex flex-wrap items-center gap-2 border-b border-border/70 px-3 py-2">
        <span className="af-typing-dot" />
        <span className="min-w-0 flex-1 text-[12px] font-medium text-foreground">
          {t('chat.queue.title')} · {total}
        </span>
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => void onRecall?.()}
            disabled={busy}
            className="inline-flex h-6 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50"
            title={t('chat.queue.recallHint')}
          >
            <RotateCcw className="h-3 w-3" />
            <span>{t('chat.queue.recall')}</span>
          </button>
          <button
            type="button"
            onClick={() => void onClear?.()}
            disabled={busy}
            className="inline-flex h-6 items-center rounded-md px-2 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-2 hover:text-destructive disabled:cursor-not-allowed disabled:opacity-50"
            title={t('chat.queue.clearHint')}
          >
            {t('chat.queue.clear')}
          </button>
        </div>
      </div>
      <div className="max-h-[min(30vh,220px)] overflow-y-auto px-3 py-2 sm:max-h-[min(36vh,300px)]">
        <div className="space-y-2">
          {groups.map((group) => (
            <div key={group.key}>
              <div className="mb-1 flex items-center gap-1.5 text-[10px] font-medium uppercase tracking-[0.06em] text-muted-foreground">
                <span>{group.label}</span>
                <span>· {group.items.length}</span>
              </div>
              <ul className="space-y-1">
                {group.items.map((text, index) => (
                  <QueueMessageItem key={`${group.key}-${index}`} text={text} />
                ))}
              </ul>
            </div>
          ))}
        </div>
      </div>
    </div>
  )
}

const RENDER_WINDOW_INITIAL = 120
const RENDER_WINDOW_STEP = 80

function readScrollEntries(viewport) {
  if (!viewport || typeof viewport.querySelectorAll !== 'function') return []
  const entries = []
  const nodes = viewport.querySelectorAll('[data-entry-id]')
  for (const node of nodes) {
    const entryId = node.getAttribute('data-entry-id')
    if (!entryId) continue
    const rect = node.getBoundingClientRect()
    entries.push({ entryId, top: rect.top, bottom: rect.bottom })
  }
  return entries
}

export function ChatThread({
  threadId,
  onThreadCreated,
  onThreadRenamed,
  llmModelId,
  effectiveModelId,
  effectiveModelName,
  modelFallback: modelFallbackProp = false,
  onModelChanged,
  onModelSelected,
  cwd,
  projects = [],
  onCwdChanged,
  onCwdSelected,
  onProjectsChanged,
  locateTarget: locateTargetProp = null,
  sessionChoices = [],
  onOpenSession = null,
}) {
  const { t, locale } = useI18n()
  const { productName } = useAppConfig()
  const navigate = useNavigate()
  const { user } = useAuth()
  const isAdmin = user?.role === 'admin'
  const openArtifact = useUiStore((s) => s.openArtifact)
  const openSubagent = useUiStore((s) => s.openSubagent)
  const key = threadId || DRAFT_THREAD_KEY
  const fallbackThread = useMemo(() => createDefaultThread(key), [key])
  const thread = useThreadStore((state) => state.threads[key]) || fallbackThread
  const isRunning = thread.isRunning
  const backendCapabilities = getBackendCapabilities(thread.backend || 'quickpi')
  const [quickPrompts, setQuickPrompts] = useState([])
  const [skillCommands, setSkillCommands] = useState([])
  const [modelProviders, setModelProviders] = useState([])
  const [selectedModelId, setSelectedModelId] = useState(llmModelId || effectiveModelId || null)
  const [selectedThinking, setSelectedThinking] = useState(thread.thinkingLevel || 'off')
  const [projectPickerOpen, setProjectPickerOpen] = useState(false)
  const [changingCwd, setChangingCwd] = useState(false)
  const [projectPickerError, setProjectPickerError] = useState(null)
  const [queueBusy, setQueueBusy] = useState(false)
  const [toolsInfo, setToolsInfo] = useState({ all: [], active: [], preset: null })
  const [vitalsOpen, setVitalsOpen] = useState(false)
  const catalogRefreshTimerRef = useRef(null)
  const effectiveModelFallback = Boolean(
    thread.modelFallback
    || modelFallbackProp
    || thread.sessionModel?.fallback,
  )
  const pendingAttachmentsRef = useRef([])
  const clearAttachmentsRef = useRef(null)
  const fillToInputRef = useRef(null)
  const insertRef = useRef(null)
  const initialScrollRef = useRef(scrollPositions.get(key))
  const viewportRef = useRef(null)
  const stickToBottomRef = useRef(
    initialScrollRef.current ? initialScrollRef.current.atBottom !== false : true,
  )
  const loadingEarlierRef = useRef(false)
  const locateHandledRef = useRef('')
  const liveTurnKeysRef = useRef(new Set())
  const scrollRestoredRef = useRef(false)
  const scrollPersistRafRef = useRef(null)
  const pendingScrollPersistRef = useRef(null)
  const jumpHighlightTimerRef = useRef(null)
  const [renderWindow, setRenderWindow] = useState(RENDER_WINDOW_INITIAL)
  const renderWindowRef = useRef(renderWindow)

  useEffect(() => {
    renderWindowRef.current = renderWindow
  }, [renderWindow])

  useEffect(() => {
    const saved = scrollPositions.get(key)
    initialScrollRef.current = saved
    stickToBottomRef.current = saved ? saved.atBottom !== false : true
    scrollRestoredRef.current = false
    renderWindowRef.current = RENDER_WINDOW_INITIAL
    liveTurnKeysRef.current = new Set()
    setRenderWindow(RENDER_WINDOW_INITIAL)
  }, [key])

  useEffect(() => () => {
    if (jumpHighlightTimerRef.current) {
      clearTimeout(jumpHighlightTimerRef.current)
      jumpHighlightTimerRef.current = null
    }
  }, [])
  const locateTarget = useMemo(() => {
    const target = resolveLocateTarget(locateTargetProp)
    if (!target) return null
    if (threadId && String(target.sessionId) !== String(threadId)) return null
    return target
  }, [locateTargetProp, threadId])
  const locateRevealToken = useMemo(() => (
    locateTarget
      ? [locateTarget.entryId || 'title', locateTarget.blockIndex ?? 'x', locateTarget.nonce || ''].join(':')
      : null
  ), [locateTarget])
  const { isReady: inferenceReady, processState } = useInferenceHealthContext()

  const startingStates = ['starting', 'warming_up', 'restarting']
  const isInferenceStarting = startingStates.includes(String(processState || '').toLowerCase())
  const inferenceNotReady = isInferenceStarting && !selectedModelId

  useEffect(() => {
    if (!threadId) return undefined
    useThreadStore.getState().initThread(threadId)
    return () => {
      useThreadStore.getState().abortThread(threadId)
    }
  }, [threadId])

  useEffect(() => {
    setSelectedModelId(thread.llmModelId || llmModelId || effectiveModelId || null)
  }, [threadId, thread.llmModelId, llmModelId, effectiveModelId])

  const refreshTools = useCallback(async () => {
    if (!threadId) {
      setToolsInfo({ all: [], active: [], preset: null })
      return
    }
    try {
      const response = await getAgentTools(threadId)
      setToolsInfo(normalizeToolsResponse(response?.data ?? response))
    } catch {
      // Tool metadata is read-only UI sugar; leave the previous list intact.
    }
  }, [threadId])

  useEffect(() => {
    if (!threadId || !thread.initialized) return
    void refreshTools()
  }, [threadId, thread.initialized, refreshTools])

  useEffect(() => {
    if (!threadId) return
    const preset = normalizeToolPreset(thread.toolSelection?.preset)
    const active = Array.isArray(thread.toolSelection?.tools)
      ? thread.toolSelection.tools
      : null
    if (!preset && !active) return
    setToolsInfo((previous) => {
      const nextActive = active ?? previous.active
      const activeSet = new Set(nextActive)
      return {
        all: previous.all.map((tool) => ({ ...tool, active: activeSet.has(tool.name) })),
        active: [...activeSet],
        preset: preset ?? previous.preset,
      }
    })
  }, [threadId, thread.toolSelection])

  useEffect(() => {
    if (thread.thinkingLevel) setSelectedThinking(thread.thinkingLevel)
  }, [threadId, thread.thinkingLevel])

  const refreshModelCatalog = useCallback(async () => {
    try {
      const data = await getModelCatalog()
      setModelProviders(data?.providers || [])
    } catch {
      // keep the previous list on transient failures
    }
  }, [])

  const scheduleModelCatalogRefresh = useCallback(() => {
    if (catalogRefreshTimerRef.current) return
    catalogRefreshTimerRef.current = setTimeout(() => {
      catalogRefreshTimerRef.current = null
      void refreshModelCatalog()
    }, 0)
  }, [refreshModelCatalog])

  useEffect(() => {
    const unsubscribeCatalog = onModelCatalogChanged(scheduleModelCatalogRefresh)
    const unsubscribeRefreshed = onModelsRefreshed(scheduleModelCatalogRefresh)
    return () => {
      unsubscribeCatalog?.()
      unsubscribeRefreshed?.()
      if (catalogRefreshTimerRef.current) {
        clearTimeout(catalogRefreshTimerRef.current)
        catalogRefreshTimerRef.current = null
      }
    }
  }, [scheduleModelCatalogRefresh])

  useEffect(() => {
    let cancelled = false
    getModelCatalog()
      .then((data) => {
        if (cancelled) return
        const providers = data?.providers || []
        setModelProviders(providers)
        if (!threadId && !selectedModelId && !thread.sessionModel) {
          const models = providers.flatMap((provider) => provider.models || [])
          const fallback = models.find((model) => model.is_default) || models[0]
          if (fallback) {
            setSelectedModelId(fallback.id)
            onModelSelected?.(fallback.id)
          }
        }
      })
      .catch(() => {
        if (!cancelled) setModelProviders([])
      })
    return () => {
      cancelled = true
    }
  }, [])

  useEffect(() => {
    fetch('/api/quick-prompts/public')
      .then((res) => res.json())
      .then((data) => setQuickPrompts(data.prompts || []))
      .catch(() => {})
  }, [])

  useEffect(() => {
    let cancelled = false
    fetch('/api/skills?limit=100')
      .then((res) => (res.ok ? res.json() : []))
      .then((data) => {
        if (cancelled) return
        const list = Array.isArray(data) ? data : (Array.isArray(data?.skills) ? data.skills : [])
        setSkillCommands(list)
      })
      .catch(() => {})
    return () => {
      cancelled = true
    }
  }, [])

  const slashCommands = useMemo(() => {
    const items = buildSlashCommands({ skills: skillCommands, prompts: quickPrompts })
    if (backendCapabilities.compaction) return items
    return items.filter((item) => item.name !== 'compact' && item.name !== 'auto-compact')
  }, [skillCommands, quickPrompts, backendCapabilities.compaction])

  const currentModel = useMemo(() => {
    for (const provider of modelProviders || []) {
      const found = (provider.models || []).find((model) => (
        model.id === selectedModelId
        || (
          thread.sessionModel
          && model.model_id === thread.sessionModel.modelId
          && (!thread.sessionModel.provider || provider.id === thread.sessionModel.provider)
        )
      ))
      if (found) return found
    }
    return null
  }, [modelProviders, selectedModelId, thread.sessionModel])

  const availableThinkingLevels = useMemo(
    () => supportedThinkingLevels(currentModel),
    [currentModel],
  )
  const imageInputSupported = useMemo(
    () => modelSupportsImageInput(currentModel),
    [currentModel],
  )
  const effectiveThinking = useMemo(
    () => clampThinkingLevel(selectedThinking, availableThinkingLevels),
    [selectedThinking, availableThinkingLevels],
  )

  useEffect(() => {
    if (!currentModel) return
    if (effectiveThinking === selectedThinking) return
    setSelectedThinking(effectiveThinking)
    if (threadId) {
      void useThreadStore.getState().setThinkingLevel(threadId, effectiveThinking).catch(() => {})
    }
  }, [currentModel, effectiveThinking, selectedThinking, threadId])

  const messages = thread.sessionState.messages
  const streamingMessage = thread.streamingState.streamingMessage
  const entryIds = thread.sessionState.entryIds
  const aliases = thread.aliases
  const renderWindowStart = Math.max(0, messages.length - renderWindow)
  const hiddenMessageCount = renderWindowStart
  const windowedMessages = useMemo(
    () => (renderWindowStart > 0 ? messages.slice(renderWindowStart) : messages),
    [messages, renderWindowStart],
  )

  const fullRenderKeys = useMemo(
    () => messageRenderKeys(entryIds, messages.length, aliases),
    [entryIds, messages.length, aliases],
  )
  const renderKeys = useMemo(
    () => (renderWindowStart > 0 ? fullRenderKeys.slice(renderWindowStart) : fullRenderKeys),
    [fullRenderKeys, renderWindowStart],
  )
  const groups = useMemo(
    () => buildGroups({
      messages: windowedMessages,
      allMessages: messages,
      streamingMessage,
      keys: renderKeys,
      cwd: thread.cwd || cwd || null,
      turnCheckpoints: thread.turnCheckpoints,
      activeToolResults: thread.sessionState.activeToolResults,
      activePhase: thread.sessionState.agentPhase,
      isRunning: thread.isRunning,
    }),
    [
      windowedMessages,
      messages,
      streamingMessage,
      renderKeys,
      thread.cwd,
      cwd,
      thread.turnCheckpoints,
      thread.sessionState.activeToolResults,
      thread.sessionState.agentPhase,
      thread.isRunning,
    ],
  )

  const persistScrollNow = useCallback(() => {
    if (!scrollRestoredRef.current) return
    const el = viewportRef.current
    if (!el) return
    const viewportRect = el.getBoundingClientRect()
    const atBottom = isNearBottom({
      scrollTop: el.scrollTop,
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
    })
    const anchor = captureScrollAnchor({
      entries: readScrollEntries(el),
      viewportTop: viewportRect.top,
      viewportBottom: viewportRect.bottom,
      atBottom,
      scrollTop: el.scrollTop,
    })
    scrollPositions.set(key, anchor)
  }, [key])

  const scheduleScrollPersist = useCallback((el, atBottom) => {
    if (!scrollRestoredRef.current) return
    pendingScrollPersistRef.current = { el, atBottom }
    if (scrollPersistRafRef.current != null) return
    scrollPersistRafRef.current = requestAnimationFrame(() => {
      scrollPersistRafRef.current = null
      const pending = pendingScrollPersistRef.current
      pendingScrollPersistRef.current = null
      const target = pending?.el || viewportRef.current
      if (!target || !scrollRestoredRef.current) return
      const targetBottom = pending?.atBottom ?? isNearBottom({
        scrollTop: target.scrollTop,
        scrollHeight: target.scrollHeight,
        clientHeight: target.clientHeight,
      })
      const viewportRect = target.getBoundingClientRect()
      const anchor = captureScrollAnchor({
        entries: readScrollEntries(target),
        viewportTop: viewportRect.top,
        viewportBottom: viewportRect.bottom,
        atBottom: targetBottom,
        scrollTop: target.scrollTop,
      })
      scrollPositions.set(key, anchor)
    })
  }, [key])

  useEffect(() => () => {
    if (scrollPersistRafRef.current != null) {
      cancelAnimationFrame(scrollPersistRafRef.current)
      scrollPersistRafRef.current = null
    }
    pendingScrollPersistRef.current = null
    persistScrollNow()
  }, [key, persistScrollNow])

  useEffect(() => {
    if (scrollRestoredRef.current) return
    if (thread.isLoading) return
    if (locateTarget?.entryId) return
    const el = viewportRef.current
    if (!el) return
    const maxScrollTop = Math.max(0, el.scrollHeight - el.clientHeight)
    const saved = initialScrollRef.current
    if (!saved) {
      if (stickToBottomRef.current) el.scrollTop = maxScrollTop
      scrollRestoredRef.current = true
      scheduleScrollPersist(el, Boolean(stickToBottomRef.current))
      return
    }
    if (saved.atBottom) {
      stickToBottomRef.current = true
      el.scrollTop = maxScrollTop
      scrollRestoredRef.current = true
      scheduleScrollPersist(el, true)
      return
    }
    const entries = readScrollEntries(el)
    const target = computeRestoreScrollTop(saved, {
      scrollTop: el.scrollTop,
      viewportTop: el.getBoundingClientRect().top,
      entries,
      maxScrollTop,
    })
    if (target === null) {
      if (saved.entryId) {
        const currentThread = useThreadStore.getState().threads[key]
        const currentMessages = currentThread?.sessionState?.messages || []
        const currentIndex = findMessageIndexForTarget(
          currentMessages,
          currentThread?.sessionState?.entryIds || [],
          { entryId: saved.entryId },
        )
        if (currentIndex >= 0) {
          const required = currentMessages.length - currentIndex + 6
          if (required > renderWindowRef.current) {
            renderWindowRef.current = required
            setRenderWindow(required)
          }
          return
        }
        if (currentThread?.hasMore && !currentThread?.loadingMore) {
          // Older loaded anchor may live on a previous page; keep waiting for
          // the background refresh/load rather than snapping to the bottom.
          return
        }
      }
      if (saved.scrollTop !== null) {
        el.scrollTop = Math.min(saved.scrollTop, maxScrollTop)
      }
      scrollRestoredRef.current = true
      scheduleScrollPersist(el, false)
      return
    }
    stickToBottomRef.current = false
    el.scrollTop = target
    scrollRestoredRef.current = true
    scheduleScrollPersist(el, false)
  }, [
    key,
    thread.isLoading,
    thread.initialized,
    messages.length,
    renderWindow,
    thread.hasMore,
    thread.loadingMore,
    locateTarget,
    scheduleScrollPersist,
  ])

  useEffect(() => {
    const el = viewportRef.current
    if (!el || loadingEarlierRef.current || !scrollRestoredRef.current) return
    if (stickToBottomRef.current) {
      el.scrollTop = el.scrollHeight
      scheduleScrollPersist(el, true)
    }
  }, [messages, streamingMessage, scheduleScrollPersist])

  const handleScroll = () => {
    const el = viewportRef.current
    if (!el) return
    const atBottom = isNearBottom({
      scrollTop: el.scrollTop,
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
    })
    stickToBottomRef.current = atBottom
    if (scrollRestoredRef.current) scheduleScrollPersist(el, atBottom)
  }

  const scrollToBottom = () => {
    const el = viewportRef.current
    if (!el) return
    scrollRestoredRef.current = true
    stickToBottomRef.current = true
    el.scrollTop = el.scrollHeight
    scheduleScrollPersist(el, true)
  }

  const handleLoadEarlier = async () => {
    if (thread.loadingMore) return
    if (!threadId && hiddenMessageCount === 0) return
    const el = viewportRef.current
    const previousHeight = el?.scrollHeight || 0
    const previousTop = el?.scrollTop || 0
    loadingEarlierRef.current = true
    scrollRestoredRef.current = true
    const nextWindow = renderWindowRef.current + RENDER_WINDOW_STEP
    renderWindowRef.current = nextWindow
    setRenderWindow(nextWindow)
    try {
      if (threadId && thread.hasMore) {
        await useThreadStore.getState().loadEarlier(threadId)
      } else {
        await new Promise((resolve) => requestAnimationFrame(resolve))
      }
    } catch {
      // error stored in thread
    }
    await new Promise((resolve) => requestAnimationFrame(resolve))
    if (el) {
      const delta = el.scrollHeight - previousHeight
      el.scrollTop = previousTop + Math.max(0, delta)
      scheduleScrollPersist(el, false)
    }
    loadingEarlierRef.current = false
  }

  const handleMinimapJump = useCallback((item) => {
    if (!item) return
    stickToBottomRef.current = false
    scrollRestoredRef.current = true
    if (Number.isInteger(item.messageIndex)) {
      const currentThread = useThreadStore.getState().threads[key]
      const total = currentThread?.sessionState?.messages?.length || messages.length
      const required = total - item.messageIndex + 6
      if (required > renderWindowRef.current) {
        renderWindowRef.current = required
        setRenderWindow(required)
      }
    }
    const tryScroll = (attempt = 0) => {
      const viewport = viewportRef.current
      if (!viewport) return
      let element = null
      if (item.entryId) {
        element = Array.from(viewport.querySelectorAll('[data-entry-id]')).find(
          (node) => node.getAttribute('data-entry-id') === String(item.entryId),
        ) || null
      }
      if (!element && attempt < 8) {
        requestAnimationFrame(() => tryScroll(attempt + 1))
        return
      }
      if (!element) return
      const viewportRect = viewport.getBoundingClientRect()
      const elementRect = element.getBoundingClientRect()
      const targetTop = viewport.scrollTop
        + (elementRect.top - viewportRect.top)
        - viewport.clientHeight / 2
        + elementRect.height / 2
      try {
        viewport.scrollTo({ top: Math.max(0, targetTop), behavior: 'smooth' })
      } catch {
        viewport.scrollTop = Math.max(0, targetTop)
      }
      element.classList.add('search-locate-highlight')
      if (jumpHighlightTimerRef.current) clearTimeout(jumpHighlightTimerRef.current)
      jumpHighlightTimerRef.current = setTimeout(() => {
        element.classList.remove('search-locate-highlight')
        jumpHighlightTimerRef.current = null
      }, 1800)
    }
    requestAnimationFrame(() => tryScroll(0))
  }, [key, messages.length])

  useEffect(() => {
    if (!locateTarget || !threadId) return undefined
    if (!thread.initialized || thread.isLoading) return undefined
    const targetKey = [
      locateTarget.sessionId,
      locateTarget.entryId || 'title',
      locateTarget.blockIndex ?? 'x',
      locateTarget.nonce || '',
    ].join(':')
    if (locateHandledRef.current === targetKey) return undefined

    let cancelled = false
    let highlightTimer = null
    const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
    const findTargetElement = () => {
      const viewport = viewportRef.current
      if (!viewport || !locateTarget.entryId) return null
      const entryEls = Array.from(viewport.querySelectorAll('[data-entry-id]')).filter(
        (el) => el.getAttribute('data-entry-id') === String(locateTarget.entryId),
      )
      if (entryEls.length === 0) return null
      if (Number.isInteger(locateTarget.blockIndex)) {
        const wanted = String(locateTarget.blockIndex)
        for (const entryEl of entryEls) {
          if (entryEl.getAttribute('data-block-index') === wanted) return entryEl
          const blockEl = Array.from(entryEl.querySelectorAll('[data-block-index]')).find(
            (el) => el.getAttribute('data-block-index') === wanted,
          )
          if (blockEl) return blockEl
        }
      }
      return entryEls[0]
    }

    const run = async () => {
      if (!locateTarget.entryId) {
        // Title-only search hit: the conversation opens without a message anchor.
        locateHandledRef.current = targetKey
        return
      }
      stickToBottomRef.current = false
      scrollRestoredRef.current = true
      let state = useThreadStore.getState()
      let currentThread = state.threads[threadId]
      let foundIndex = findMessageIndexForTarget(
        currentThread?.sessionState?.messages || [],
        currentThread?.sessionState?.entryIds || [],
        locateTarget,
      )
      let attempts = 0
      while (foundIndex < 0 && currentThread?.hasMore && attempts < 40) {
        attempts += 1
        try {
          await state.loadEarlier(threadId)
        } catch {
          break
        }
        if (cancelled) return
        state = useThreadStore.getState()
        currentThread = state.threads[threadId]
        foundIndex = findMessageIndexForTarget(
          currentThread?.sessionState?.messages || [],
          currentThread?.sessionState?.entryIds || [],
          locateTarget,
        )
      }
      if (cancelled) return
      if (foundIndex < 0) {
        locateHandledRef.current = targetKey
        scrollRestoredRef.current = true
        toast.error(t('chat.searchLocateFailed'))
        const viewport = viewportRef.current
        if (viewport) {
          stickToBottomRef.current = true
          viewport.scrollTop = viewport.scrollHeight
        }
        return
      }

      const loadedCount = currentThread?.sessionState?.messages?.length || 0
      const requiredWindow = loadedCount - foundIndex + 6
      if (requiredWindow > renderWindowRef.current) {
        renderWindowRef.current = requiredWindow
        setRenderWindow(requiredWindow)
      }

      let element = null
      for (let attempt = 0; attempt < 20; attempt += 1) {
        if (cancelled) return
        await new Promise((resolve) => requestAnimationFrame(resolve))
        element = findTargetElement()
        if (element) break
        await sleep(50)
      }
      if (cancelled) return
      locateHandledRef.current = targetKey
      if (!element) {
        toast.error(t('chat.searchLocateFailed'))
        return
      }
      element.classList.add('search-locate-highlight')
      const viewport = viewportRef.current
      if (viewport) {
        const viewportRect = viewport.getBoundingClientRect()
        const elementRect = element.getBoundingClientRect()
        const targetTop = viewport.scrollTop
          + (elementRect.top - viewportRect.top)
          - viewport.clientHeight / 2
          + elementRect.height / 2
        try {
          viewport.scrollTo({ top: Math.max(0, targetTop), behavior: 'smooth' })
        } catch {
          viewport.scrollTop = Math.max(0, targetTop)
        }
      } else {
        element.scrollIntoView?.({ block: 'center', behavior: 'smooth' })
      }
      highlightTimer = setTimeout(() => {
        element.classList.remove('search-locate-highlight')
      }, 2500)
    }

    void run()
    return () => {
      cancelled = true
      if (highlightTimer) clearTimeout(highlightTimer)
    }
  }, [locateTarget, threadId, thread.initialized, thread.isLoading, t])

  const setThreadError = (error, fallback) => {
    if (!threadId) return
    useThreadStore.getState().setThreadPatch(threadId, {
      error: { code: error?.code || 'error', message: error?.message || fallback || t('chat.errorStream') },
    })
  }

  const handleModelChange = useCallback(async (modelId) => {
    if (!modelId) return
    if (!threadId) {
      setSelectedModelId(modelId)
      onModelSelected?.(modelId)
      return
    }
    try {
      await useThreadStore.getState().setModel(threadId, modelId)
      setSelectedModelId(modelId)
      const provider = modelProviders.find((item) => (item.models || []).some((model) => model.id === modelId))
      const model = provider?.models?.find((item) => item.id === modelId)
      onModelChanged?.(threadId, {
        llmModelId: modelId,
        effectiveModelName: model?.name || model?.model_id || null,
      })
    } catch (error) {
      toast.error(error.message || t('chat.model.updateFailed'))
      setThreadError(error, t('chat.model.updateFailed'))
    }
  }, [modelProviders, onModelChanged, onModelSelected, t, threadId])

  const handleThinkingChange = useCallback(async (level) => {
    if (!level) return
    setSelectedThinking(level)
    if (!threadId) return
    try {
      await useThreadStore.getState().setThinkingLevel(threadId, level)
    } catch (error) {
      toast.error(error.message || t('chat.thinking.updateFailed'))
      setThreadError(error, t('chat.thinking.updateFailed'))
    }
  }, [t, threadId])

  const handleAbort = useCallback(async () => {
    if (!threadId) return
    try {
      await useThreadStore.getState().abort(threadId)
    } catch (error) {
      toast.error(error.message || t('chat.errorSend'))
      setThreadError(error, t('chat.errorSend'))
    }
  }, [t, threadId])

  const handleClearQueue = useCallback(async () => {
    if (!threadId || queueBusy) return
    setQueueBusy(true)
    try {
      await useThreadStore.getState().clearQueue(threadId)
    } catch (error) {
      toast.error(error?.message || t('chat.queue.actionFailed'))
      setThreadError(error, t('chat.queue.actionFailed'))
    } finally {
      setQueueBusy(false)
    }
  }, [queueBusy, t, threadId])

  const handleRecallQueue = useCallback(async () => {
    if (!threadId || queueBusy) return
    setQueueBusy(true)
    try {
      await useThreadStore.getState().recallQueued(threadId, {
        onRecall: (text) => fillToInputRef.current?.(text, { merge: true }),
      })
    } catch (error) {
      toast.error(error?.message || t('chat.queue.actionFailed'))
      setThreadError(error, t('chat.queue.actionFailed'))
    } finally {
      setQueueBusy(false)
    }
  }, [queueBusy, t, threadId])

  const handleCompact = useCallback(async () => {
    if (!threadId) return
    try {
      await useThreadStore.getState().compact(threadId)
    } catch (error) {
      toast.error(error.message || t('chat.compactFailed'))
      setThreadError(error, t('chat.compactFailed'))
    }
  }, [t, threadId])

  const handleAbortCompaction = useCallback(async () => {
    if (!threadId) return
    try {
      await useThreadStore.getState().abortCompaction(threadId)
    } catch (error) {
      toast.error(error.message || t('chat.compactFailed'))
      setThreadError(error, t('chat.compactFailed'))
    }
  }, [t, threadId])

  const handleToggleAutoCompaction = useCallback(async (enabled) => {
    if (!threadId) return
    try {
      await useThreadStore.getState().setAutoCompaction(threadId, enabled)
    } catch (error) {
      toast.error(error.message || t('chat.slash.executionFailed', { message: '' }))
      setThreadError(error, t('chat.slash.executionFailed', { message: '' }))
    }
  }, [t, threadId])

  const handleToolPresetChange = useCallback(async (preset) => {
    if (!threadId) return
    try {
      const normalized = normalizeToolPreset(preset) ?? preset
      const result = await useThreadStore.getState().setTools(threadId, [], normalized)
      setToolsInfo((previous) => mergeToolsResult(previous, result?.data ?? result))
    } catch (error) {
      toast.error(error?.message || t('chat.tools.changeFailed'))
      setThreadError(error, t('chat.tools.changeFailed'))
    }
  }, [t, threadId])

  const openForkedThread = useCallback((result) => {
    if (!result?.sessionId) return
    const now = new Date().toISOString()
    onThreadCreated?.({
      id: result.sessionId,
      title: result.title || result.name || forkedSessionTitle(thread.title, locale) || t('chat.untitled'),
      cwd: result.cwd || thread.cwd || cwd || null,
      projectId: thread.projectId || null,
      projectName: thread.projectName || null,
      backend: thread.backend || 'quickpi',
      running: false,
      relation: { kind: 'fork', originSessionId: result.parentSessionId || threadId || null },
      parentSessionId: result.parentSessionId || threadId || null,
      createdAt: now,
      updatedAt: now,
    })
  }, [cwd, locale, onThreadCreated, t, thread.backend, thread.cwd, thread.parentSessionId, thread.projectId, thread.projectName, thread.title, threadId])

  const handleQuoteToComposer = useCallback((selectedText) => {
    const insert = insertRef.current
    if (!insert) return false
    insert.insertQuote(buildQuotedSelection(selectedText))
    return true
  }, [])

  const handleAskSelectionInNewChat = useCallback(async ({ text: selectedText, markdown }) => {
    if (!threadId) {
      const error = new Error(t('chat.branch.needSession'))
      toast.info(t('chat.branch.needSession'))
      throw error
    }
    if (isRunning) {
      const error = new Error(t('chat.branch.forkBusy'))
      toast.info(t('chat.branch.forkBusy'))
      throw error
    }
    try {
      const sourceTitle = useThreadStore.getState().threads[key]?.title || thread.title || ''
      const forkTitle = sourceTitle ? forkedSessionTitle(sourceTitle, locale) : undefined
      const result = await useThreadStore.getState().forkThread(threadId, {
        mode: 'branch',
        ...(forkTitle ? { title: forkTitle } : {}),
      })
      const newId = result?.sessionId
      if (!newId) throw new Error(t('chat.branch.forkFailed'))
      const nextCwd = result.cwd || thread.cwd || cwd || ''
      const quoteDraft = markdown || buildQuotedSelection(selectedText || '')
      composerDraftStore.saveDraft(buildDraftKey(newId, nextCwd), quoteDraft)
      composerDraftStore.flush()
      openForkedThread(result)
      toast.success(t('chat.quote.forkedWithQuote'))
      return result
    } catch (error) {
      if (error?.status === 409 || error?.code === 'session_busy') {
        toast.info(t('chat.branch.forkBusy'))
      } else {
        toast.error(error?.message || t('chat.quote.forkFailed'))
      }
      throw error
    }
  }, [cwd, isRunning, key, locale, openForkedThread, t, thread.cwd, thread.title, threadId])

  const handleForkBranch = useCallback(async ({ entryId = null, mode = 'branch', title = null } = {}) => {
    if (!threadId) {
      toast.info(t('chat.branch.needSession'))
      return null
    }
    if (isRunning) {
      toast.info(t('chat.branch.forkBusy'))
      return null
    }
    try {
      const sourceTitle = useThreadStore.getState().threads[key]?.title || thread.title || ''
      const forkTitle = title || (sourceTitle ? forkedSessionTitle(sourceTitle, locale) : undefined)
      const result = await useThreadStore.getState().forkThread(threadId, {
        mode,
        entryId: entryId || undefined,
        title: forkTitle || undefined,
      })
      toast.success(t('chat.branch.forked'))
      openForkedThread(result)
      return result
    } catch (error) {
      if (error?.status === 409 || error?.code === 'session_busy') {
        toast.info(t('chat.branch.forkBusy'))
      } else {
        toast.error(error?.message || t('chat.branch.forkFailed'))
      }
      return null
    }
  }, [isRunning, key, locale, openForkedThread, t, thread.title, threadId])

  const handleForkMessage = useCallback((message) => {
    const entryId = message?.entryId || null
    if (!entryId) {
      toast.info(t('chat.branch.forkFallback'))
    }
    return handleForkBranch({ entryId: entryId || undefined, mode: 'branch' })
  }, [handleForkBranch, t])

  const handleSlashCommand = useCallback(async ({ name, args, item }) => {
    const store = useThreadStore.getState()
    const current = store.threads[key] || thread
    const runningNow = Boolean(current?.isRunning || isRunning)
    if (runningNow && !item?.allowWhileRunning) {
      toast.info(t('chat.slash.busy'))
      return { ok: false, keepInput: true }
    }
    if (name === 'copy') {
      const copyText = lastAssistantText(
        current?.sessionState?.messages || [],
        current?.streamingState?.streamingMessage || null,
      )
      if (!copyText) {
        toast.info(t('chat.slash.copyEmpty'))
        return { ok: false, keepInput: true }
      }
      try {
        await navigator.clipboard.writeText(copyText)
        toast.success(t('chat.slash.copyDone'))
        return { ok: true }
      } catch (error) {
        toast.error(t('chat.slash.executionFailed', {
          message: error?.message || t('chat.slash.copyEmpty'),
        }))
        return { ok: false, keepInput: true }
      }
    }
    if (name === 'clone') {
      const result = await handleForkBranch({ mode: 'branch' })
      return result ? { ok: true } : { ok: false, keepInput: true }
    }
    if (!threadId) {
      toast.error(t('chat.slash.needSession'))
      return { ok: false, keepInput: true }
    }
    try {
      if (name === 'compact') {
        await store.compact(threadId, args || undefined)
        return { ok: true }
      }
      if (name === 'auto-compact') {
        const value = String(args || '').trim().toLowerCase()
        if (value !== 'on' && value !== 'off') {
          toast.info(t('chat.slash.autoCompactUsage'))
          return { ok: false, keepInput: true }
        }
        const enabled = value === 'on'
        await store.setAutoCompaction(threadId, enabled)
        toast.success(t('chat.slash.autoCompactDone', {
          state: t(enabled ? 'chat.slash.on' : 'chat.slash.off'),
        }))
        return { ok: true }
      }
      if (name === 'name') {
        const title = String(args || '').trim()
        if (!title) {
          toast.info(t('chat.slash.nameUsage'))
          return { ok: false, keepInput: true }
        }
        await store.setSessionName(threadId, title)
        onThreadRenamed?.(threadId, title)
        toast.success(t('chat.slash.nameDone'))
        return { ok: true }
      }
      if (name === 'session') {
        setVitalsOpen(true)
        return { ok: true }
      }
    } catch (error) {
      toast.error(t('chat.slash.executionFailed', {
        message: error?.message || '',
      }))
      return { ok: false, keepInput: true }
    }
    toast.error(t('chat.slash.unknown', { name }))
    return { ok: false, keepInput: true }
  }, [cwd, handleForkBranch, isRunning, key, onThreadRenamed, t, thread, threadId])

  const changeCwd = useCallback(async (nextCwd) => {
    if (!nextCwd || nextCwd === cwd) return null
    if (!threadId) {
      onCwdSelected?.(nextCwd)
      return null
    }
    throw new Error(t('chat.project.locked'))
  }, [cwd, onCwdSelected, t, threadId])

  const handleProjectChange = useCallback(async (nextCwd) => {
    try {
      await changeCwd(nextCwd)
    } catch (error) {
      toast.error(error.message || t('chat.project.updateFailed'))
    }
  }, [changeCwd, t])

  const handleNewProjectDirectory = useCallback(async (path) => {
    if (changingCwd) return
    setChangingCwd(true)
    setProjectPickerError(null)
    try {
      await changeCwd(path)
      setProjectPickerOpen(false)
      setProjectPickerError(null)
      await onProjectsChanged?.()
    } catch (error) {
      const message = error.message || t('chat.project.createFailed')
      setProjectPickerError(message)
      toast.error(message)
    } finally {
      setChangingCwd(false)
    }
  }, [changeCwd, changingCwd, onProjectsChanged, t])

  const handleSend = useCallback((text, extraOptions = {}) => {
    return (async () => {
      let outgoingText = text
      const activeReferences = findSessionReferences(text).filter((reference) => !reference.protected)
      if (activeReferences.length > 0) {
        const expansion = await expandSessionReferencesDetailed(text, fetchSessionReference)
        if (expansion.failed.length > 0) {
          const first = expansion.failed[0]
          const message = t('chat.reference.readFailed', { title: first.title || first.id })
          toast.error(message)
          return {
            ok: false,
            error: { code: 'session_reference_failed', message, failed: expansion.failed },
          }
        }
        outgoingText = expansion.text
      }
      const result = await useThreadStore.getState().sendMessage(key, {
        text: outgoingText,
        attachments: pendingAttachmentsRef.current,
        modelId: selectedModelId,
        cwd: thread.cwd || cwd,
        thinkingLevel: effectiveThinking,
        inferenceReady,
        onThreadCreated,
        onClearAttach: () => clearAttachmentsRef.current?.(),
        onFillToInput: (value) => fillToInputRef.current?.(
          value === outgoingText ? text : value,
        ),
        ...extraOptions,
      })
      if (result && result.ok === false && result.error) {
        toast.error(result.error.message || t('chat.errorSend'))
      }
      return result
    })()
  }, [cwd, effectiveThinking, inferenceReady, key, onThreadCreated, selectedModelId, t, thread.cwd])

  const handleRetryUserMessage = useCallback((message) => {
    const text = userTextOf(message)
    if (!text.trim()) return
    // No dedicated backend retry command: reuse the prompt flow and ask the
    // store not to append a second optimistic bubble for the same user turn.
    void handleSend(text, {
      attachments: [],
      reuseUserMessage: true,
      retry: true,
      onClearAttach: () => {},
    })
  }, [handleSend])

  const handleAttachmentsChange = useCallback((attachments) => {
    pendingAttachmentsRef.current = attachments || []
  }, [])

  const fillToInput = useCallback((text) => {
    fillToInputRef.current?.(text)
  }, [])

  const draftKey = useMemo(
    () => buildDraftKey(threadId, thread.cwd || cwd || ''),
    [threadId, thread.cwd, cwd],
  )

  const renderIcon = (iconName) => {
    const iconMap = {
      Sparkles: <Sparkles className="h-4 w-4" />,
      Code: <Code className="h-4 w-4" />,
      FileQuestion: <FileQuestion className="h-4 w-4" />,
      Lightbulb: <Lightbulb className="h-4 w-4" />,
    }
    return iconMap[iconName] || <Sparkles className="h-4 w-4" />
  }

  const queued = useMemo(() => normalizeQueueState(thread.queued), [thread.queued])
  const compactResult = thread.sessionState.compactResult
  const compactError = thread.sessionState.compactError
  const activeToolNames = useMemo(() => {
    if (Array.isArray(toolsInfo.active) && toolsInfo.active.length > 0) return toolsInfo.active
    if (Array.isArray(thread.toolSelection?.tools)) return thread.toolSelection.tools
    return []
  }, [toolsInfo.active, thread.toolSelection])
  const effectiveToolPreset = normalizeToolPreset(toolsInfo.preset)
    || normalizeToolPreset(thread.toolSelection?.preset)
    || (toolsInfo.all.length > 0 ? 'configured' : null)
  const activeModelName = currentModel?.name || effectiveModelName || thread.sessionModel?.name || ''
  const isCompactingNow = Boolean(thread.sessionState.isCompacting || thread.isCompacting)
  const agentRunning = Boolean(
    thread.isRunning || thread.isSending || thread.sessionState.agentRunning,
  )
  const isStreamingNow = Boolean(thread.streamingState.isStreaming || streamingMessage)
  const liveNow = agentRunning || isCompactingNow || isStreamingNow
  const queuedCount = queued.steering.length + queued.followUp.length
  const hasStreamingContent = Boolean(
    streamingMessage
    && Array.isArray(streamingMessage.content)
    && streamingMessage.content.length > 0,
  )
  let streamingInsideProcessGroup = false

  return (
    <div
      className="relative flex h-full min-h-0 flex-col bg-background"
      style={{ '--thread-max-width': '780px', maxHeight: 'var(--app-viewport-height, 100%)' }}
    >
      <div
        ref={viewportRef}
        onScroll={handleScroll}
        className="relative flex flex-1 flex-col overflow-y-auto px-3 pt-3 sm:px-6 sm:pt-4"
      >
        {thread.isLoading ? (
          <div className="absolute inset-0 z-50 flex flex-col items-center justify-center gap-2 bg-background">
            <Loader2 className="h-5 w-5 animate-spin text-muted-foreground" />
            <p className="text-xs text-muted-foreground">{t('chat.loadingHistory')}</p>
          </div>
        ) : null}

        {!thread.isLoading ? (
          <>
            {thread.hasMore || hiddenMessageCount > 0 ? (
              <div className="mx-auto mb-2 flex w-full max-w-[780px] justify-center px-1">
                <button
                  type="button"
                  onClick={() => void handleLoadEarlier()}
                  disabled={thread.loadingMore}
                  className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-surface-1 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-60"
                >
                  {thread.loadingMore ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
                  {thread.loadingMore
                    ? t('chat.loadingEarlier')
                    : (hiddenMessageCount > 0 && !thread.hasMore
                      ? t('chat.showEarlier', { count: hiddenMessageCount })
                      : t('chat.loadEarlier'))}
                </button>
              </div>
            ) : null}

            {groups.length === 0 ? (
              <div className="flex h-full flex-col items-center justify-center gap-7 py-12 text-center">
                <BrandMark className="h-14 w-14 rounded-xl" iconClassName="h-8 w-8" />
                <div className="space-y-2">
                  <h2 className="text-2xl font-semibold tracking-[-0.02em]">{productName}</h2>
                  <p className="mx-auto max-w-lg text-[14px] leading-6 text-muted-foreground">
                    {t('chat.empty.subtitle')}
                  </p>
                </div>
                {quickPrompts.length > 0 ? (
                  <div className="mt-1 grid w-full max-w-2xl grid-cols-1 gap-3 sm:grid-cols-2">
                    {quickPrompts.map((prompt) => (
                      <SuggestionCard
                        key={prompt.id}
                        icon={renderIcon(prompt.icon)}
                        title={prompt.title}
                        description={prompt.description}
                        onClick={() => fillToInput(prompt.prompt)}
                      />
                    ))}
                  </div>
                ) : null}
              </div>
            ) : (
              groups.map((group, groupIndex) => {
                const isLastGroup = groupIndex === groups.length - 1
                const foldSessionId = threadId || thread.id || null
                const foldKey = processFoldKey(foldSessionId, group.turnId)
                const legacyFoldKey = processFoldKey(foldSessionId, group.legacyTurnKey)
                const isLiveTail = isLastGroup && liveNow
                if (isLiveTail) {
                  const liveKeys = liveTurnKeysRef.current
                  for (const candidate of [foldKey, legacyFoldKey]) {
                    liveKeys.delete(candidate)
                    liveKeys.add(candidate)
                  }
                  while (liveKeys.size > 64) {
                    const oldest = liveKeys.values().next().value
                    if (oldest === undefined) break
                    liveKeys.delete(oldest)
                  }
                }
                const wasLive = liveTurnKeysRef.current.has(foldKey)
                  || liveTurnKeysRef.current.has(legacyFoldKey)
                const active = isLiveTail
                const streamingReplyActive = Boolean(
                  active
                  && hasStreamingContent
                  && group.finalAnswer?.message?._streaming === true,
                )
                const liveState = active
                  ? liveProcessState({
                    active: true,
                    agentRunning,
                    isCompacting: isCompactingNow,
                    isStreaming: isStreamingNow,
                    agentPhase: thread.sessionState.agentPhase,
                    queuedCount,
                    streamingReply: streamingReplyActive,
                    messageCount: group.messageCount,
                    itemCount: group.processItems.length,
                    toolCallCount: group.toolCallCount,
                    durationMs: group.durationMs,
                    anchorTimestamp: group.anchorTimestamp,
                    startedAt: thread.startedAt,
                    t,
                  })
                  : null
                const liveStep = liveState?.liveStep
                const liveSince = liveState?.liveSince
                const hasLiveBody = Boolean(liveState?.hasBody)
                const showProcess = (active && Boolean(liveStep || hasLiveBody))
                  || group.processItems.length > 0
                  || group.stepCount > 0
                  || group.messageCount > 0
                  || (active && !group.hasAnswer)
                const reveal = Boolean(locateTarget?.entryId) && group.processItems.some((item) => {
                  if (item?.entryId == null || String(item.entryId) !== String(locateTarget.entryId)) return false
                  if (Number.isInteger(locateTarget.blockIndex)) {
                    return Number.isInteger(item.blockIndex) && item.blockIndex === locateTarget.blockIndex
                  }
                  return true
                })
                const defaultExpanded = !group.hasAnswer || wasLive || active
                const retryTarget = group.userEntries[group.userEntries.length - 1]?.message || null
                const finalAnswerNode = group.finalAnswer ? (
                  <AssistantAnswer
                    key={group.finalAnswer.key}
                    message={group.finalAnswer.message}
                    isStreaming={group.finalAnswer.message._streaming === true}
                    turnFiles={group.turnFiles}
                    turnCheckpoint={group.turnCheckpoint}
                    sessionId={threadId || thread.id || null}
                    cwd={thread.cwd || cwd || null}
                    modelProviders={modelProviders}
                    currentModel={currentModel}
                    sessionModel={thread.sessionModel}
                    effectiveModelName={effectiveModelName}
                    turnDurationMs={showProcess ? null : group.durationMs}
                    onOpenArtifact={openArtifact}
                    onRetry={retryTarget ? () => handleRetryUserMessage(retryTarget) : null}
                    onFork={() => void handleForkMessage(group.finalAnswer.message)}
                    onCompact={threadId ? handleCompact : null}
                    isCompacting={Boolean(thread.sessionState.isCompacting || thread.isCompacting)}
                    compactDisabled={thread.isRunning}
                  />
                ) : null
                // While the reply streams it belongs inside the live process
                // group; after settling it renders below the fold exactly once.
                const streamingReply = streamingReplyActive && finalAnswerNode
                  ? finalAnswerNode
                  : null
                if (streamingReply) streamingInsideProcessGroup = true
                return (
                  <div key={`process-group-${group.processGroupKey}`}>
                    {group.userEntries.map(({ message, key: messageKey }) => (
                      <UserMessage
                        key={messageKey}
                        message={message}
                        onFillToInput={fillToInput}
                        onOpenSession={onOpenSession}
                      />
                    ))}
                    {showProcess ? (
                      <div className="mx-auto w-full max-w-[780px] px-1 pt-3">
                        <ProcessFold
                          items={group.processItems}
                          turnKey={foldKey}
                          legacyTurnKey={legacyFoldKey}
                          messageCount={group.messageCount}
                          toolCallCount={group.toolCallCount}
                          stepCount={group.stepCount}
                          durationMs={group.durationMs}
                          defaultExpanded={defaultExpanded}
                          reveal={reveal}
                          revealKey={reveal ? locateRevealToken : null}
                          live={active}
                          active={active}
                          liveStep={liveStep}
                          liveSince={liveSince}
                          hasBody={active ? hasLiveBody : true}
                          streamingReply={streamingReplyActive}
                          phase={thread.sessionState.agentPhase}
                          startedAt={thread.startedAt}
                          scrollContainerRef={viewportRef}
                          sessionId={foldSessionId}
                          onOpenSubagent={openSubagent}
                          trailing={streamingReply}
                        />
                      </div>
                    ) : null}
                    {finalAnswerNode && !streamingInsideProcessGroup ? finalAnswerNode : null}
                    {(group.notifications || []).map(({ message, key: messageKey, notification }) => (
                      <SubagentReport
                        key={`subagent-report-${messageKey}`}
                        notification={notification}
                        onOpenSubagent={openSubagent}
                      />
                    ))}
                  </div>
                )
              })
            )}
          </>
        ) : null}

        <div className="h-16 shrink-0" />

        <div className="chat-composer-footer sticky bottom-0 mx-auto mt-auto flex w-full max-w-[780px] flex-col gap-2.5 overflow-visible bg-background pb-[max(1rem,env(safe-area-inset-bottom))] pt-3">
          {inferenceNotReady ? (
            <div className="mx-auto flex w-full items-center gap-2 rounded-lg border border-warning/25 bg-warning/10 px-3.5 py-2.5 text-[13px] text-warning">
              <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />
              <span>{t('chat.starting')}</span>
            </div>
          ) : null}
          {backendCapabilities.queue ? (
            <QueuePanel
              queued={queued}
              busy={queueBusy}
              onRecall={handleRecallQueue}
              onClear={handleClearQueue}
            />
          ) : null}
          {thread.retry ? (
            <div className="mx-auto flex w-full items-start gap-2 rounded-lg border border-warning/25 bg-warning/10 px-3.5 py-2 text-[12px] text-warning">
              <Loader2 className="mt-0.5 h-3.5 w-3.5 shrink-0 animate-spin" />
              <div className="min-w-0 flex-1">
                <div>
                  {t('chat.hints.retrying', {
                    attempt: thread.retry.attempt,
                    max: thread.retry.maxRetries ?? thread.retry.attempt,
                  })}
                </div>
                {thread.retry.errorMessage ? (
                  <div className="mt-0.5 break-words opacity-80">
                    {t('chat.hints.retryingError', { message: thread.retry.errorMessage })}
                  </div>
                ) : null}
              </div>
            </div>
          ) : null}
          {thread.sessionState.isCompacting ? (
            <div className="mx-auto flex w-full items-center gap-2 text-[12px] text-muted-foreground">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              <span>{t('chat.hints.compacting')}</span>
            </div>
          ) : null}
          {compactError ? (
            <div className="mx-auto w-full text-[12px] text-destructive">
              {t('chat.hints.compactionFailed', { message: compactError })}
            </div>
          ) : null}
          {compactResult && !compactError ? (
            <div className="mx-auto w-full text-[12px] text-muted-foreground">
              {t('chat.hints.compactedResult', {
                before: compactResult.tokensBefore ?? '?',
                after: compactResult.estimatedTokensAfter ?? '?',
              })}
            </div>
          ) : null}
          {thread.error ? (
            <div className="mx-auto flex w-full items-start gap-2 rounded-lg border border-destructive/20 bg-destructive/5 px-3.5 py-2 text-[12px] text-destructive">
              <span className="mt-0.5 h-1.5 w-1.5 shrink-0 rounded-full bg-destructive" />
              <span className="break-words">{thread.error.message || t('chat.errorStream')}</span>
            </div>
          ) : null}
          <ScrollToBottom onClick={scrollToBottom} />
          <ChatComposer
            onSend={handleSend}
            draftKey={draftKey}
            cwd={thread.cwd || cwd || null}
            slashCommands={slashCommands}
            onExecuteCommand={handleSlashCommand}
            onAttachmentsChange={handleAttachmentsChange}
            clearAttachmentsRef={clearAttachmentsRef}
            fillToInputRef={fillToInputRef}
            insertRef={insertRef}
            sessionChoices={sessionChoices}
            disabled={inferenceNotReady}
            running={isRunning}
            isSending={thread.isSending}
            onAbort={handleAbort}
            onCompact={handleCompact}
            onAbortCompaction={handleAbortCompaction}
            onToggleAutoCompaction={handleToggleAutoCompaction}
            onOpenVitals={() => setVitalsOpen(true)}
            canCompact={Boolean(threadId) && backendCapabilities.compaction}
            allowQueue={backendCapabilities.queue}
            contextUsage={thread.contextUsage}
            autoCompaction={thread.autoCompaction}
            isCompacting={Boolean(thread.sessionState.isCompacting || thread.isCompacting)}
            imageInputSupported={imageInputSupported}
            modelName={activeModelName}
            projectPicker={(
              <ProjectPicker
                projects={projects}
                cwd={thread.cwd || cwd}
                disabled={Boolean(threadId) || changingCwd}
                onChange={(nextCwd) => void handleProjectChange(nextCwd)}
                onCreateRequest={() => {
                  setProjectPickerError(null)
                  setProjectPickerOpen(true)
                }}
              />
            )}
            modelPicker={(
              <ModelPicker
                providers={modelProviders}
                value={selectedModelId}
                sessionModel={thread.sessionModel}
                effectiveName={effectiveModelName}
                fallback={effectiveModelFallback}
                disabled={isRunning}
                onChange={(modelId) => void handleModelChange(modelId)}
                onOpen={() => {
                  void refreshModelCatalog()
                  void requestStaleModelRefresh()
                }}
                isAdmin={isAdmin}
                onConfigure={() => navigate('/settings/admin/models', { state: { modelsView: 'add' } })}
              />
            )}
            toolPicker={threadId && backendCapabilities.toolCatalog ? (
              <ToolPresetPicker
                preset={effectiveToolPreset}
                activeTools={activeToolNames}
                disabled={false}
                running={isRunning || Boolean(thread.sessionState.isCompacting || thread.isCompacting)}
                onChange={(preset) => void handleToolPresetChange(preset)}
              />
            ) : null}
            thinkingPicker={(
              <ThinkingPicker
                value={effectiveThinking}
                levels={availableThinkingLevels}
                thinkingLevelMap={currentModel?.thinking_level_map || null}
                disabled={isRunning}
                onChange={(level) => void handleThinkingChange(level)}
              />
            )}
          />
        </div>
      </div>

      <ChatMinimap
        messages={messages}
        hasMore={thread.hasMore}
        loadingMore={thread.loadingMore}
        onLoadEarlier={() => void handleLoadEarlier()}
        onJump={handleMinimapJump}
      />

      <QuoteSelectionPopover
        enabled
        rootRef={viewportRef}
        sourceSessionId={threadId || null}
        onQuote={handleQuoteToComposer}
        onAskInNewChat={threadId ? handleAskSelectionInNewChat : null}
        busy={Boolean(isRunning || thread.sessionState.isCompacting || thread.isCompacting)}
      />

      <SessionVitalsDialog
        open={vitalsOpen}
        onClose={() => setVitalsOpen(false)}
        thread={thread}
        sessionId={threadId}
        contextUsage={thread.contextUsage}
        stats={thread.stats}
      />

      {projectPickerOpen ? (
        <DirectoryPicker
          initialPath={thread.cwd || cwd || projects.find((project) => project.is_default)?.root_dir || undefined}
          busy={changingCwd}
          error={projectPickerError}
          onCancel={() => {
            if (changingCwd) return
            setProjectPickerOpen(false)
            setProjectPickerError(null)
          }}
          onSelect={(path) => void handleNewProjectDirectory(path)}
        />
      ) : null}
    </div>
  )
}

export default ChatThread
