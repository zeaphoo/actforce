import { useEffect, useMemo, useRef, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'
import {
  defaultThinkingLoader,
  getThinkingPreview,
  resolveThinkingUrl,
  splitThinkingPieces,
  stripAnsi,
} from '../../lib/agent/message-display.js'
import {
  THINKING_EXPANDED_EVENT,
  isThinkingExpandedByDefault,
} from '../../lib/agent/thinking-expansion-preference.js'
import { ThinkingIcon } from './ThinkingIcon'

/** How long a fold waits, so a double-click can select a word instead. */
const THINKING_COLLAPSE_DELAY_MS = 300

// A model looping in its thinking can write megabytes. As one text node, every
// streamed chunk laid all of it out again. As pieces, only the last one changes.
// Thinking that fits one piece stays one text node.
function ThinkingText({ text: rawText }) {
  const text = useMemo(() => stripAnsi(rawText), [rawText])
  const pieces = useMemo(() => splitThinkingPieces(text), [text])
  if (pieces.length === 1) return text
  // No memo: React already skips a div whose text is unchanged, and a memo
  // bailout keeps the old props, each a slice pinning the whole thinking of
  // its chunk.
  return pieces.map((piece, index) => (
    <div key={index} style={{ unicodeBidi: 'plaintext', textAlign: 'start' }}>
      {piece.text}
    </div>
  ))
}

export function ThinkingBlock({ block, duration, sessionId, entryId, blockIndex }) {
  const { t } = useI18n()
  const [expanded, setExpanded] = useState(isThinkingExpandedByDefault)
  const [content, setContent] = useState(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState(null)
  const deferred = block?.deferred === true
  const blockUrl = typeof block?.url === 'string' ? block.url : null
  const rawThinking = typeof block?.thinking === 'string'
    ? block.thinking
    : (typeof block?.text === 'string' ? block.text : '')

  // The block outlives a change of entry id (a message of this run gets its id
  // when the file is read again): what was loaded for another entry goes.
  const loadKey = `${sessionId ?? ''}:${entryId ?? ''}:${blockIndex}`
  const [loadedKey, setLoadedKey] = useState(loadKey)
  if (loadedKey !== loadKey) {
    setLoadedKey(loadKey)
    setContent(null)
    setLoading(false)
    setError(null)
  }
  const tRef = useRef(t)
  tRef.current = t
  const preview = getThinkingPreview(rawThinking)
  // A click anywhere on the block folds or unfolds it, like its bulb: expanded,
  // the bulb was a 14px target and the rest of the card did nothing. Text stays
  // selectable: a drag keeps its selection (no collapse), and a collapse waits
  // out a double-click so selecting a word does not lose the text first.
  const pendingCollapse = useRef(null)
  const cancelPendingCollapse = () => {
    if (pendingCollapse.current !== null) {
      window.clearTimeout(pendingCollapse.current)
      pendingCollapse.current = null
    }
  }
  useEffect(() => cancelPendingCollapse, [])
  const toggleFromBlock = (event) => {
    // A second click is a word (or paragraph) selection, not a fold.
    if (event.detail > 1) {
      cancelPendingCollapse()
      return
    }
    const selection = typeof window !== 'undefined' ? window.getSelection?.() : null
    if (selection && !selection.isCollapsed && selection.toString().trim() !== '') return
    if (!expanded) {
      setExpanded(true)
      return
    }
    cancelPendingCollapse()
    pendingCollapse.current = window.setTimeout(() => {
      pendingCollapse.current = null
      setExpanded(false)
    }, THINKING_COLLAPSE_DELAY_MS)
  }

  // Keep already-mounted blocks in sync when the preference changes.
  useEffect(() => {
    const onChange = () => setExpanded(isThinkingExpandedByDefault())
    window.addEventListener(THINKING_EXPANDED_EVENT, onChange)
    return () => window.removeEventListener(THINKING_EXPANDED_EVENT, onChange)
  }, [])

  // Load deferred history content whenever the block is expanded.
  // defaultThinkingLoader memoizes in-flight promises and drops failed ones
  // from its cache, so re-running this effect is cheap and a failed load can
  // be retried by collapsing and expanding the block again.
  useEffect(() => {
    if (!expanded || !deferred || content !== null) return undefined
    const target = { sessionId, entryId, blockIndex, url: blockUrl }
    if (!sessionId || !entryId || !resolveThinkingUrl(target)) {
      setError(tRef.current('chat.processing.thinkingUnavailable'))
      return undefined
    }
    let cancelled = false
    setLoading(true)
    setError(null)
    defaultThinkingLoader
      .load(target)
      .then((value) => {
        if (!cancelled) {
          setContent(typeof value === 'string' ? value : '')
          setLoading(false)
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : String(err))
          setLoading(false)
        }
      })
    return () => {
      cancelled = true
    }
  }, [expanded, deferred, blockUrl, content, sessionId, entryId, blockIndex])

  const expandedSource = deferred ? (content ?? '') : rawThinking

  return (
    <div
      onClick={toggleFromBlock}
      data-entry-id={entryId || undefined}
      data-block-index={Number.isInteger(blockIndex) ? blockIndex : undefined}
      className="flex min-w-0 cursor-pointer items-start gap-1.5 rounded-[7px] border border-border bg-background px-2.5 py-1.5 font-mono text-[11px] leading-[1.5]"
    >
      <button
        type="button"
        aria-expanded={expanded}
        aria-label={`${t('chat.processing.thinking')}${preview ? `: ${preview}` : ''}`}
        title={t('chat.processing.thinking')}
        onClick={(event) => {
          // The bulb is a control of its own: do not let the card toggle twice.
          event.stopPropagation()
          cancelPendingCollapse()
          setExpanded((value) => !value)
        }}
        className={cn(
          'inline-flex min-h-[1.5em] min-w-0 cursor-pointer items-center gap-1.5 border-0 bg-transparent p-0 text-left text-muted-foreground',
          expanded ? 'w-[14px] shrink-0' : 'w-full shrink',
        )}
        style={{ font: 'inherit' }}
      >
        <ThinkingIcon active={expanded} />
        {!expanded && (
          <span dir="auto" className="min-w-0 overflow-hidden text-ellipsis whitespace-nowrap">
            {preview ? (
              <ReactMarkdown allowedElements={[]} unwrapDisallowed skipHtml>
                {preview}
              </ReactMarkdown>
            ) : '...'}
          </span>
        )}
      </button>
      {expanded && (
        <div
          className={cn(
            'min-w-0 flex-1 whitespace-pre-wrap [overflow-wrap:anywhere]',
            error ? 'text-destructive' : 'text-muted-foreground',
          )}
        >
          {loading
            ? t('chat.processing.thinkingLoading')
            : (error ?? <ThinkingText text={expandedSource} />)}
        </div>
      )}
      {typeof duration === 'number' && Number.isFinite(duration) && duration > 0 && (
        <span className="shrink-0 tabular-nums text-muted-foreground/70">{duration}s</span>
      )}
    </div>
  )
}

export default ThinkingBlock
