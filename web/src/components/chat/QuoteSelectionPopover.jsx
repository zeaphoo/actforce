import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { GitBranch, Loader2, Quote } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { buildQuotedSelection, isQuoteKey } from '../../lib/quoted-selection.js'

/**
 * Floating actions for a text selection in the transcript.
 *
 * - “Quote in composer” hands the selected text to the composer through the
 *   parent callback (which inserts a Markdown blockquote at the caret).
 * - “Ask in new chat” forks the current leaf (handled by the parent) and
 *   prefills the new conversation's composer with the blockquote.
 *
 * The popover is rendered in a portal and positioned with fixed coordinates
 * clamped to the viewport. It never clears the page selection, so Ctrl/Cmd+C
 * keeps working after the toolbar appears.
 */
export function QuoteSelectionPopover({
  enabled = true,
  rootRef,
  sourceSessionId = null,
  onQuote,
  onAskInNewChat,
  busy = false,
}) {
  const { t } = useI18n()
  const [selection, setSelection] = useState(null)
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState(null)
  const popoverRef = useRef(null)

  const close = useCallback(() => {
    setSelection(null)
    setError(null)
  }, [])

  useEffect(() => {
    if (!enabled) close()
  }, [enabled, close])

  useEffect(() => {
    if (!enabled) return undefined
    const capture = (event) => {
      const root = rootRef?.current
      if (!root) return
      const pageSelection = window.getSelection?.()
      const range = pageSelection?.rangeCount ? pageSelection.getRangeAt(0) : null
      if (
        !pageSelection
        || pageSelection.isCollapsed
        || !range
        || !root.contains(range.commonAncestorContainer)
      ) {
        setSelection(null)
        setError(null)
        return
      }
      const anchor = range.commonAncestorContainer.nodeType === Node.ELEMENT_NODE
        ? range.commonAncestorContainer
        : range.commonAncestorContainer.parentElement
      if (anchor?.closest?.('input, textarea, select, [contenteditable="true"]')) return
      const text = pageSelection.toString().trim()
      if (!text) {
        setSelection(null)
        return
      }
      let rect = range.getBoundingClientRect()
      if ((!rect || (!rect.width && !rect.height)) && range.getClientRects) {
        const clientRect = range.getClientRects()[0]
        if (clientRect) rect = clientRect
      }
      if (!rect) return
      setSelection({
        text,
        top: rect.bottom + 8,
        left: rect.left + rect.width / 2,
      })
      setError(null)
    }
    const onPointerUp = (event) => capture(event)
    const onKeyUp = (event) => {
      if (event.shiftKey || event.key === 'Shift') capture(event)
    }
    document.addEventListener('pointerup', onPointerUp)
    document.addEventListener('keyup', onKeyUp)
    return () => {
      document.removeEventListener('pointerup', onPointerUp)
      document.removeEventListener('keyup', onKeyUp)
    }
  }, [enabled, rootRef])

  useLayoutEffect(() => {
    const popover = popoverRef.current
    if (!popover || !selection) return undefined
    const viewport = window.visualViewport
    const position = () => {
      const rect = popover.getBoundingClientRect()
      const offsetTop = viewport?.offsetTop ?? 0
      const offsetLeft = viewport?.offsetLeft ?? 0
      const width = viewport?.width ?? window.innerWidth
      const height = viewport?.height ?? window.innerHeight
      const top = Math.max(
        offsetTop + 8,
        Math.min(selection.top, offsetTop + height - rect.height - 8),
      )
      const left = Math.max(
        offsetLeft + 8,
        Math.min(selection.left - rect.width / 2, offsetLeft + width - rect.width - 8),
      )
      popover.style.top = `${top}px`
      popover.style.left = `${left}px`
    }
    position()
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(position) : null
    observer?.observe(popover)
    window.addEventListener('resize', position)
    viewport?.addEventListener('resize', position)
    viewport?.addEventListener('scroll', position)
    return () => {
      observer?.disconnect()
      window.removeEventListener('resize', position)
      viewport?.removeEventListener('resize', position)
      viewport?.removeEventListener('scroll', position)
    }
  }, [selection, error, submitting])

  const quoteHere = useCallback(() => {
    if (!selection || submitting) return
    const result = onQuote?.(selection.text)
    if (result === false) {
      setError(t('chat.quote.failed'))
      return
    }
    close()
  }, [close, onQuote, selection, submitting, t])

  const askInNewChat = useCallback(async () => {
    if (!selection || submitting || busy || !onAskInNewChat) return
    setSubmitting(true)
    setError(null)
    try {
      await onAskInNewChat({
        text: selection.text,
        markdown: buildQuotedSelection(selection.text),
        sourceSessionId: sourceSessionId || null,
      })
      close()
    } catch (err) {
      setError(err?.message || t('chat.quote.forkFailed'))
    } finally {
      setSubmitting(false)
    }
  }, [busy, close, onAskInNewChat, selection, sourceSessionId, submitting, t])

  useEffect(() => {
    if (!enabled || !selection) return undefined
    const onPointerDown = (event) => {
      if (popoverRef.current?.contains(event.target)) return
      close()
    }
    const onKeyDown = (event) => {
      if (event.isComposing) return
      if (isQuoteKey(event)) {
        if (submitting) return
        event.preventDefault()
        quoteHere()
        return
      }
      if (event.key !== 'Escape') return
      event.preventDefault()
      event.stopPropagation()
      if (!submitting) close()
    }
    document.addEventListener('pointerdown', onPointerDown, true)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [close, enabled, quoteHere, selection, submitting])

  if (!enabled || !selection || typeof document === 'undefined') return null

  return createPortal(
    <div
      ref={popoverRef}
      role="toolbar"
      aria-label={t('chat.quote.toolbar')}
      style={{
        position: 'fixed',
        top: selection.top,
        left: selection.left,
        zIndex: 260,
        maxWidth: 'calc(100vw - 16px)',
      }}
      className="flex max-w-[calc(100vw-16px)] flex-wrap items-center gap-1 rounded-lg border border-border bg-popover p-1 text-popover-foreground shadow-popover"
    >
      <div className="flex flex-wrap items-center gap-1">
        <button
          type="button"
          onPointerDown={(event) => {
            event.preventDefault()
            event.stopPropagation()
          }}
          onClick={quoteHere}
          disabled={submitting}
          title={`${t('chat.quote.insert')} (Q)`}
          aria-keyshortcuts="Q"
          className="inline-flex h-8 items-center gap-1.5 rounded-md px-2.5 text-[12px] font-medium text-foreground transition-colors hover:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50"
        >
          <Quote className="h-3.5 w-3.5" />
          <span>{t('chat.quote.insert')}</span>
        </button>
        {onAskInNewChat && sourceSessionId ? (
          <button
            type="button"
            onPointerDown={(event) => {
              event.preventDefault()
              event.stopPropagation()
            }}
            onClick={() => void askInNewChat()}
            disabled={submitting || busy}
            title={t('chat.quote.askInNewChat')}
            className="inline-flex h-8 items-center gap-1.5 rounded-md px-2.5 text-[12px] font-medium text-foreground transition-colors hover:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50"
          >
            {submitting
              ? <Loader2 className="h-3.5 w-3.5 animate-spin" />
              : <GitBranch className="h-3.5 w-3.5" />}
            <span>{t('chat.quote.askInNewChat')}</span>
          </button>
        ) : null}
      </div>
      {error ? (
        <div
          role="alert"
          className="w-full max-w-[min(420px,calc(100vw-24px))] px-2 pb-1 pt-0.5 text-[11px] text-destructive"
        >
          {error}
        </div>
      ) : null}
    </div>,
    document.body,
  )
}

export default QuoteSelectionPopover
