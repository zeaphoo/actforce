import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  Check,
  FileText,
  Loader2,
  Wrench,
} from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { BlockImage } from './BlockImage'
import { MarkdownBody } from './MarkdownBody'
import { ThinkingBlock } from './ThinkingBlock'
import { ToolCallCard } from './ToolCallCard'
import { normalizeBashExecution } from '../../lib/agent/tool-display.js'
import { isScrollAtTail, resolveFoldAnchorScroll } from '../../lib/agent/chat-scroll.js'
import { phaseLabel } from '../../lib/agent/chat-phase-label.js'
import { formatLiveElapsed } from '../../lib/agent/process-live-state.js'
import { formatTurnDuration } from '../../lib/agent/turn-duration.js'
import {
  migrateProcessFold,
  recallProcessFold,
  recallProcessFoldOpenForm,
  rememberProcessFold,
} from '../../lib/agent/process-fold.js'

/** Height budget of the peek state: the newest steps fill it, older ones scroll above. */
const PROCESS_PEEK_MAX_HEIGHT = 'min(35vh, 280px)'
/** A turn with this few messages already fits on screen, so offering peek would just add noise. */
const PROCESS_PEEK_MIN_MESSAGES = 4

/** The peek control sits at both ends of the steps, styled as a real button. */
const PROCESS_FOLD_CHIP_STYLE = {
  display: 'inline-flex',
  alignItems: 'center',
  justifyContent: 'center',
  gap: 5,
  flexShrink: 0,
  minHeight: 26,
  padding: '2px 12px',
  borderRadius: 999,
  cursor: 'pointer',
  fontSize: 12,
  fontWeight: 500,
  whiteSpace: 'nowrap',
}

/** Ticking elapsed time kept in its own component so only this span re-renders. */
function LiveElapsed({ since, ariaLabelBase = '', ariaLabelTargetRef = null }) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(id)
  }, [])
  const text = formatLiveElapsed(since, now)
  // Keep the header button's accessible name in sync with the ticking time
  // without lifting timer state into the whole process group.
  useLayoutEffect(() => {
    const target = ariaLabelTargetRef?.current
    if (!target || !ariaLabelBase) return undefined
    const nextLabel = text ? `${ariaLabelBase} · ${text}` : ariaLabelBase
    target.setAttribute('aria-label', nextLabel)
    return () => {
      target.setAttribute('aria-label', ariaLabelBase)
    }
  }, [ariaLabelBase, ariaLabelTargetRef, text])
  if (text === null) return null
  return (
    <span
      style={{
        flexShrink: 0,
        color: 'hsl(var(--muted-foreground))',
        fontVariantNumeric: 'tabular-nums',
      }}
    >
      {text}
    </span>
  )
}

function statusIcon(status, type) {
  if (status === 'running' || type === 'progress') {
    return <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
  }
  if (status === 'error' || status === 'failed' || type === 'error' || type === 'warning') {
    return <AlertTriangle className="h-3.5 w-3.5 text-destructive" />
  }
  if (status === 'interrupted' || status === 'aborted') {
    return <AlertTriangle className="h-3.5 w-3.5 text-warning" />
  }
  if (status === 'success' || status === 'completed' || type === 'success') {
    return <Check className="h-3.5 w-3.5 text-success" />
  }
  return <Wrench className="h-3.5 w-3.5 text-muted-foreground" />
}

function statusLabel(status, t) {
  if (status === 'running') return t('chat.processing.statusRunning')
  if (status === 'error' || status === 'failed') return t('chat.processing.statusError')
  if (status === 'interrupted') return t('chat.processing.statusInterrupted')
  if (status === 'aborted') return t('chat.processing.statusAborted')
  if (status === 'success' || status === 'completed') return t('chat.processing.statusSuccess')
  return ''
}

function bashExecutionStep(item, t) {
  const bash = normalizeBashExecution(item.bash)
  if (!bash) return null
  const id = `bash-${item.bash?.timestamp ?? item.id ?? 'local'}`
  const toolName = bash.excludeFromContext ? 'bash (local)' : 'bash'
  const status = bash.pending
    ? 'running'
    : (bash.cancelled ? 'interrupted' : (bash.error ? 'error' : 'success'))
  const result = bash.pending
    ? undefined
    : {
      role: 'toolResult',
      toolCallId: id,
      toolName,
      content: bash.output ? [{ type: 'text', text: bash.output }] : [],
      isError: Boolean(bash.error),
      ...(bash.timestamp !== undefined ? { timestamp: bash.timestamp } : {}),
      ...(bash.fullOutputPath
        ? { details: { full_output_path: bash.fullOutputPath, truncated: bash.truncated } }
        : {}),
    }
  return {
    toolCallId: id,
    toolName,
    input: { command: bash.command },
    status,
    result,
    resultText: bash.output,
    isError: Boolean(bash.error),
    interrupted: bash.cancelled,
    timestamp: bash.timestamp,
    bashExecution: item.bash,
  }
}

function processItemKey(item, index) {
  const kind = item?.kind || 'item'
  const id = item?.id ?? `idx-${index}`
  return `${kind}:${id}`
}

/**
 * Track integer thinking durations while a turn streams. A thinking block's
 * timer starts on first sight; a non-final block freezes when the next block
 * appears, and the final block ticks every 300 ms until the turn settles (the
 * completed message's own duration then takes precedence in StepRow).
 */
function useStreamingThinkingDurations(items, active) {
  const [durations, setDurations] = useState(() => new Map())
  const itemsRef = useRef(items)
  const startsRef = useRef(new Map())
  const frozenRef = useRef(new Set())
  itemsRef.current = items

  useEffect(() => {
    if (!active) {
      const starts = startsRef.current
      if (starts.size === 0) return undefined
      const now = Date.now()
      const currentItems = Array.isArray(itemsRef.current) ? itemsRef.current : []
      const present = new Set()
      currentItems.forEach((item, index) => {
        const key = processItemKey(item, index)
        present.add(key)
        if (!starts.has(key)) starts.set(key, now)
      })
      setDurations((previous) => {
        let changed = false
        const next = new Map(previous)
        for (const [key, start] of [...starts.entries()]) {
          if (!present.has(key)) {
            starts.delete(key)
            frozenRef.current.delete(key)
            continue
          }
          if (frozenRef.current.has(key)) continue
          if (!Number.isFinite(start)) {
            starts.delete(key)
            continue
          }
          const seconds = Math.max(0, Math.round((now - start) / 1000))
          if (next.get(key) !== seconds) {
            next.set(key, seconds)
            changed = true
          }
          frozenRef.current.add(key)
        }
        return changed ? next : previous
      })
      return undefined
    }

    const tick = () => {
      const now = Date.now()
      const currentItems = Array.isArray(itemsRef.current) ? itemsRef.current : []
      const starts = startsRef.current
      const present = new Set()
      currentItems.forEach((item, index) => {
        const key = processItemKey(item, index)
        present.add(key)
        if (!starts.has(key)) starts.set(key, now)
      })
      for (const key of [...starts.keys()]) {
        if (present.has(key)) continue
        starts.delete(key)
        frozenRef.current.delete(key)
      }
      if (!currentItems.some((item) => item?.kind === 'thinking')) return
      setDurations((previous) => {
        let changed = false
        const next = new Map(previous)
        for (let index = 0; index < currentItems.length; index += 1) {
          const item = currentItems[index]
          if (item?.kind !== 'thinking') continue
          const key = processItemKey(item, index)
          if (frozenRef.current.has(key)) continue
          const start = starts.get(key)
          if (!Number.isFinite(start)) continue
          if (index < currentItems.length - 1) {
            const nextKey = processItemKey(currentItems[index + 1], index + 1)
            const nextStart = starts.get(nextKey) ?? now
            const seconds = Math.max(0, Math.round((nextStart - start) / 1000))
            next.set(key, seconds)
            frozenRef.current.add(key)
            changed = true
          } else {
            const seconds = Math.max(0, Math.round((now - start) / 1000))
            if (next.get(key) !== seconds) {
              next.set(key, seconds)
              changed = true
            }
          }
        }
        return changed ? next : previous
      })
    }
    tick()
    const timer = setInterval(tick, 300)
    return () => clearInterval(timer)
  }, [active])

  return durations
}

function StepRow({
  item,
  index,
  t,
  sessionId,
  onOpenSubagent,
  active,
  streamingDuration,
}) {
  if (item.kind === 'thinking') {
    const block = item.block && typeof item.block === 'object' ? item.block : {}
    const duration = item.durationSeconds ?? streamingDuration
    return (
      <ThinkingBlock
        block={{
          ...block,
          type: 'thinking',
          thinking: item.text ?? block.thinking ?? '',
          text: item.text ?? block.text ?? '',
          deferred: item.deferred === true || block.deferred === true,
          url: item.url || block.url || null,
        }}
        duration={duration}
        sessionId={sessionId}
        entryId={item.entryId || null}
        blockIndex={Number.isInteger(item.blockIndex) ? item.blockIndex : -1}
      />
    )
  }

  if (item.kind === 'image') {
    return (
      <div
        className="py-1"
        data-entry-id={item.entryId || undefined}
        data-block-index={Number.isInteger(item.blockIndex) ? item.blockIndex : undefined}
      >
        <BlockImage block={item.block} />
      </div>
    )
  }

  if (item.kind === 'text') {
    return (
      <div
        className="flex items-start gap-2.5 py-1 text-[12px]"
        data-entry-id={item.entryId || undefined}
        data-block-index={Number.isInteger(item.blockIndex) ? item.blockIndex : undefined}
      >
        <span className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full bg-muted-foreground/50" />
        <div className="prose prose-sm min-w-0 max-w-none flex-1 break-words text-[13px] leading-[1.65] text-muted-foreground">
          <MarkdownBody text={item.text || ''} isStreaming={item.isStreaming === true} />
        </div>
      </div>
    )
  }

  if (item.kind === 'compaction') {
    return (
      <div
        className="flex items-start gap-2.5 py-1 text-[12px]"
        data-entry-id={item.entryId || undefined}
      >
        <FileText className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1">
          <div className="text-[11px] font-medium text-muted-foreground">
            {t('chat.hints.compacted')}
          </div>
          {item.text ? (
            <div className="mt-0.5 break-words whitespace-pre-wrap text-muted-foreground">
              {item.text}
            </div>
          ) : null}
        </div>
      </div>
    )
  }

  if (item.kind === 'process') {
    const process = item.process || {}
    const status = process.status || 'completed'
    const type = process.type
    return (
      <div
        className="flex items-start gap-2.5 py-1 text-[12px]"
        data-entry-id={item.entryId || undefined}
      >
        <span className="mt-0.5 grid h-3.5 w-3.5 shrink-0 place-items-center">
          {statusIcon(status, type)}
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span className="min-w-0 flex-1 break-words text-muted-foreground">
              {process.content || process.message || ''}
            </span>
            {process.progress !== undefined && process.progress !== null ? (
              <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground/80">
                {process.progress}%
              </span>
            ) : null}
          </div>
          {status === 'failed' || status === 'interrupted' || status === 'aborted' ? (
            <div className="mt-0.5 text-[11px] text-muted-foreground/80">
              {statusLabel(status, t)}
            </div>
          ) : null}
        </div>
      </div>
    )
  }

  if (item.kind === 'bash') {
    const step = bashExecutionStep(item, t)
    if (!step) return null
    return (
      <div
        className="py-0.5"
        data-entry-id={item.entryId || undefined}
        data-block-index={Number.isInteger(item.blockIndex) ? item.blockIndex : undefined}
      >
        <ToolCallCard
          step={step}
          sessionId={sessionId}
          onOpenSubagent={onOpenSubagent}
          active={active}
        />
      </div>
    )
  }

  if (item.kind === 'tool') {
    return (
      <div
        className="py-0.5"
        data-entry-id={item.entryId || undefined}
        data-block-index={Number.isInteger(item.blockIndex) ? item.blockIndex : undefined}
      >
        <ToolCallCard
          step={item.step || {}}
          sessionId={sessionId}
          onOpenSubagent={onOpenSubagent}
          active={active}
        />
      </div>
    )
  }

  return null
}

export function ProcessDetailsGroup({
  turnKey,
  legacyTurnKey,
  messageCount,
  toolCallCount,
  stepCount,
  durationMs,
  defaultExpanded = false,
  reveal = false,
  revealKey = null,
  live = false,
  liveStep,
  liveSince = null,
  hasBody = true,
  streamingReply = false,
  active = false,
  phase = null,
  startedAt = null,
  scrollContainerRef = null,
  items = [],
  sessionId = null,
  onOpenSubagent = null,
  locateEntryId = null,
  children = null,
  trailing = null,
}) {
  const { t } = useI18n()
  const resolvedTurnKey = turnKey ? String(turnKey) : 'pending:turn'
  const safeItems = Array.isArray(items) ? items : []
  const resolvedMessageCount = Number.isFinite(messageCount)
    ? messageCount
    : safeItems.length
  const resolvedToolCallCount = Number.isFinite(toolCallCount)
    ? toolCallCount
    : safeItems.filter((item) => item?.kind === 'tool' || item?.kind === 'bash').length
  const resolvedStepCount = Number.isFinite(stepCount) ? stepCount : safeItems.length
  const resolvedReveal = Boolean(reveal) || Boolean(
    locateEntryId && safeItems.some((item) => (
      item?.entryId != null && String(item.entryId) === String(locateEntryId)
    )),
  )
  const resolvedActive = active === true || live === true
  const resolvedHasBody = hasBody !== false

  // The reader's choice survives the session switch that remounts the chat. A
  // live turn keeps its mount when its answer lands, so its default expansion
  // is not re-applied at the moment the answer appears.
  const [fold, setFold] = useState(() => {
    const remembered = recallProcessFold(resolvedTurnKey)
    if (remembered !== undefined) return remembered
    if (legacyTurnKey && legacyTurnKey !== resolvedTurnKey) {
      const legacy = recallProcessFold(String(legacyTurnKey))
      if (legacy !== undefined) {
        migrateProcessFold(String(legacyTurnKey), resolvedTurnKey)
        return legacy
      }
    }
    return defaultExpanded ? 'expanded' : 'collapsed'
  })
  const rootRef = useRef(null)
  const headerButtonRef = useRef(null)
  const bodyRef = useRef(null)
  const pendingAnchorRef = useRef(null)
  const wasPeekRef = useRef(false)
  // Whether the peek box was at its tail before new content arrived.
  const peekAtTailRef = useRef(true)
  // Reopening a collapsed turn returns to the open form the reader last used.
  const lastOpenRef = useRef(recallProcessFoldOpenForm(resolvedTurnKey))
  const turnKeyRef = useRef(resolvedTurnKey)
  const streamingDurations = useStreamingThinkingDurations(safeItems, resolvedActive)

  // A live turn starts under a temporary key and gains its canonical entry id
  // when the server persists the prompt. Carry the reader's choice across that
  // rename while the component stays mounted.
  useLayoutEffect(() => {
    const previousKey = turnKeyRef.current
    if (previousKey === resolvedTurnKey) return
    turnKeyRef.current = resolvedTurnKey
    migrateProcessFold(previousKey, resolvedTurnKey)
    const remembered = recallProcessFold(resolvedTurnKey)
    if (remembered !== undefined) setFold(remembered)
    lastOpenRef.current = recallProcessFoldOpenForm(resolvedTurnKey)
  }, [resolvedTurnKey])

  const showPeek = resolvedMessageCount >= PROCESS_PEEK_MIN_MESSAGES
  // A stored peek on a turn that now fits on screen just reads as expanded.
  const displayFold = fold === 'peek' && !showPeek ? 'expanded' : fold
  const visible = displayFold !== 'collapsed'

  useLayoutEffect(() => {
    if (!resolvedReveal) return
    lastOpenRef.current = 'expanded'
    setFold('expanded')
  }, [resolvedReveal, revealKey])

  // Toggling a disclosure must not move the reader's page: collapse keeps the
  // visible final answer fixed when it is in view, else the header; expansion
  // (and switching to/from peek) keeps the header fixed while the steps change
  // height below it.
  useLayoutEffect(() => {
    const anchor = pendingAnchorRef.current
    pendingAnchorRef.current = null
    if (!anchor) return
    const container = scrollContainerRef?.current
    if (!container) return
    if ('bottom' in anchor) {
      const nextScrollTop = Math.max(0, container.scrollHeight - container.clientHeight)
      if (Math.abs(nextScrollTop - container.scrollTop) > 0.5) {
        container.scrollTop = nextScrollTop
      }
      return
    }
    if (!anchor.element?.isConnected) return
    const currentTop = anchor.element.getBoundingClientRect().top
    const nextScrollTop = resolveFoldAnchorScroll(container.scrollTop, anchor.top, currentTop)
    if (Math.abs(nextScrollTop - container.scrollTop) > 0.5) {
      container.scrollTop = nextScrollTop
    }
  }, [fold, scrollContainerRef])

  // While peeking, keep the newest steps in view: on entering the state and as
  // new steps arrive while the reader is still at the tail. Scrolling up
  // inside the peek pauses the pin. The body may mount later (waiting state ->
  // first step/reply), so this runs on every render after refs attach.
  useLayoutEffect(() => {
    const body = bodyRef.current
    if (fold !== 'peek' || !showPeek || !body) {
      wasPeekRef.current = false
      return
    }
    const entering = !wasPeekRef.current
    wasPeekRef.current = true
    if (entering) {
      peekAtTailRef.current = true
      body.scrollTop = body.scrollHeight
    } else if (peekAtTailRef.current) {
      body.scrollTop = body.scrollHeight
    }
  })

  // Streaming chunks grow the live reply inside the body; a mutation observer
  // keeps a peeking box pinned even when the parent does not re-render for each
  // text delta. The reader's scroll position pauses the pin.
  useLayoutEffect(() => {
    const body = bodyRef.current
    if (displayFold !== 'peek' || !showPeek || !resolvedHasBody || !body) return undefined
    const pinToTail = () => {
      if (!peekAtTailRef.current) return
      if (Math.abs(body.scrollHeight - body.scrollTop - body.clientHeight) > 0.5) {
        body.scrollTop = body.scrollHeight
      }
    }
    const mutations = new MutationObserver(pinToTail)
    mutations.observe(body, { childList: true, subtree: true, characterData: true })
    return () => mutations.disconnect()
  }, [displayFold, showPeek, resolvedHasBody])

  const applyFold = (next, clicked) => {
    const root = rootRef.current
    const container = scrollContainerRef?.current
    if (root && container) {
      if (resolvedActive && isScrollAtTail(container.scrollTop, container.clientHeight, container.scrollHeight)) {
        // Only a live turn the reader is following anchors the tail; settled
        // turns keep the header/clicked anchor like history.
        pendingAnchorRef.current = { bottom: true }
      } else {
        let anchorElement = root
        let anchorTop = root.getBoundingClientRect().top
        if (visible && next === 'peek' && clicked) {
          // Keep the clicked bottom control where it was.
          anchorElement = clicked
          anchorTop = clicked.getBoundingClientRect().top
        }
        pendingAnchorRef.current = { element: anchorElement, top: anchorTop }
      }
    }
    if (next !== 'collapsed') lastOpenRef.current = next
    rememberProcessFold(resolvedTurnKey, next)
    setFold(next)
  }

  // The header chevron stays a two-state disclosure: collapsed against the open
  // family. Reopening returns to the open form the reader was in.
  const toggleExpanded = () => applyFold(fold === 'collapsed' ? lastOpenRef.current : 'collapsed')
  const togglePeek = (clicked) => applyFold(fold === 'peek' ? 'expanded' : 'peek', clicked)

  const interruptedCount = useMemo(
    () => safeItems.reduce((count, item) => (
      item?.kind === 'tool' && (item.step?.status === 'interrupted' || item.step?.interrupted === true)
        ? count + 1
        : count
    ), 0),
    [safeItems],
  )

  if (!resolvedActive && safeItems.length === 0 && resolvedStepCount === 0 && !children && !trailing) return null

  const resolvedLiveStep = resolvedActive
    ? (
      liveStep
      || phaseLabel(phase, t)
      || t(streamingReply ? 'chat.responding' : 'chat.waitingModel')
    )
    : undefined
  const parts = []
  if (resolvedMessageCount > 0) {
    parts.push(`${resolvedMessageCount} ${t(resolvedMessageCount === 1 ? 'chat.message' : 'chat.messages')}`)
  }
  if (resolvedToolCallCount > 0) {
    parts.push(`${resolvedToolCallCount} ${t(resolvedToolCallCount === 1 ? 'chat.toolCall' : 'chat.toolCalls')}`)
  }
  if (typeof durationMs === 'number' && Number.isFinite(durationMs) && durationMs >= 0) {
    parts.push(t('chat.turnDuration', { time: formatTurnDuration(durationMs) }))
  }
  const headerAriaLabel = [
    t('chat.processDetails'),
    ...(resolvedLiveStep ? [resolvedLiveStep] : []),
    ...parts,
  ].join(' · ')
  const peekLabel = fold === 'peek' ? t('chat.processShowAll') : t('chat.processPeek')
  const peekIcon = fold === 'peek'
    ? (
      <>
        <polyline points="7 7 12 12 17 7" />
        <polyline points="7 13 12 18 17 13" />
      </>
    )
    : (
      <>
        <polyline points="7 11 12 6 17 11" />
        <polyline points="7 17 12 12 17 17" />
      </>
    )

  return (
    <div
      ref={rootRef}
      data-fold-state={displayFold}
      style={{
        marginBottom: 14,
        padding: '6px 10px 8px',
        border: '1px solid hsl(var(--border) / 0.55)',
        borderRadius: 10,
        background: 'hsl(var(--card) / 0.35)',
      }}
    >
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, maxWidth: '100%' }}>
        <button
          ref={headerButtonRef}
          type="button"
          aria-expanded={visible}
          aria-label={headerAriaLabel}
          onClick={toggleExpanded}
          title={visible ? t('chat.collapseProcess') : t('chat.expandProcess')}
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 8,
            flex: '0 1 auto',
            minWidth: 0,
            maxWidth: '100%',
            minHeight: 24,
            padding: '2px 0',
            border: 'none',
            background: 'transparent',
            color: 'hsl(var(--muted-foreground))',
            cursor: 'pointer',
            fontSize: 12,
            textAlign: 'left',
          }}
        >
          <svg
            width="12"
            height="12"
            viewBox="0 0 12 12"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
            style={{
              flexShrink: 0,
              transform: visible ? 'rotate(90deg)' : 'none',
              transition: 'transform 0.15s',
            }}
          >
            <polyline points="4 2.5 7.5 6 4 9.5" />
          </svg>
          <span
            style={{
              display: 'inline-flex',
              alignItems: 'center',
              gap: 5,
              minWidth: 0,
              overflow: 'hidden',
              whiteSpace: 'nowrap',
            }}
          >
            {resolvedLiveStep ? (
              <span
                style={{
                  display: 'inline-flex',
                  alignItems: 'center',
                  gap: 5,
                  flexShrink: 0,
                  color: 'hsl(var(--primary-text))',
                  fontWeight: 600,
                }}
              >
                <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                {resolvedLiveStep}
              </span>
            ) : null}
            {parts.length > 0 ? (
              <span
                style={{
                  minWidth: 0,
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                  color: 'hsl(var(--muted-foreground))',
                }}
              >
                {resolvedLiveStep ? ` · ${parts.join(' · ')}` : parts.join(' · ')}
              </span>
            ) : null}
            {resolvedActive && Number.isFinite(liveSince) ? (
              <LiveElapsed
                since={liveSince}
                ariaLabelBase={headerAriaLabel}
                ariaLabelTargetRef={headerButtonRef}
              />
            ) : null}
          </span>
        </button>
        {visible && showPeek ? (
          <button
            type="button"
            className="process-fold-pill"
            onClick={(event) => togglePeek(event.currentTarget)}
            aria-pressed={fold === 'peek'}
            title={peekLabel}
            style={PROCESS_FOLD_CHIP_STYLE}
          >
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              {peekIcon}
            </svg>
            {peekLabel}
          </button>
        ) : null}
      </div>
      {visible && resolvedHasBody ? (
        <div style={{ marginTop: 8 }}>
          <div
            ref={bodyRef}
            data-fold-state={displayFold}
            onScroll={(event) => {
              if (displayFold !== 'peek') return
              const body = event.currentTarget
              peekAtTailRef.current = isScrollAtTail(body.scrollTop, body.clientHeight, body.scrollHeight)
            }}
            style={displayFold === 'peek'
              ? {
                maxHeight: PROCESS_PEEK_MAX_HEIGHT,
                overflowY: 'auto',
                overflowX: 'hidden',
                scrollbarWidth: 'thin',
              }
              : undefined}
          >
            {interruptedCount > 0 ? (
              <div className="mb-1.5 flex items-start gap-1.5 rounded-md border border-warning/30 bg-warning/10 px-2 py-1.5 text-[11px] text-warning">
                <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0" />
                <span>
                  {t('chat.processing.interruptedNotice', { count: interruptedCount })}
                </span>
              </div>
            ) : null}
            {children ?? safeItems.map((item, index) => (
              <StepRow
                key={item?.id ?? `${item?.kind || 'item'}-${index}`}
                item={item}
                index={index}
                t={t}
                sessionId={sessionId}
                onOpenSubagent={onOpenSubagent}
                active={resolvedActive}
                streamingDuration={streamingDurations.get(processItemKey(item, index))}
              />
            ))}
            {trailing}
          </div>
          {showPeek ? (
            <div style={{ display: 'flex', justifyContent: 'center', marginTop: 6 }}>
              <button
                type="button"
                className="process-fold-pill"
                onClick={(event) => togglePeek(event.currentTarget)}
                aria-pressed={fold === 'peek'}
                title={peekLabel}
                style={PROCESS_FOLD_CHIP_STYLE}
              >
                <svg
                  width="12"
                  height="12"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  {peekIcon}
                </svg>
                {peekLabel}
              </button>
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

/** Backwards-compatible export used by Thread. */
export function ProcessFold(props) {
  return <ProcessDetailsGroup {...props} />
}

export default ProcessFold
