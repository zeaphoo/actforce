import { useCallback, useEffect, useRef, useState } from 'react'
import { Loader2, RefreshCw, Sparkles } from 'lucide-react'
import { Modal } from '../ui/modal'
import { autoNameSession } from '../../lib/api'
import { toast } from '../Toast'
import { useI18n } from '../../lib/i18n'

/**
 * Suggest / apply / undo flow for automatic session titles.
 * The dry call writes nothing; applying sends the accepted title back to the
 * auto-name endpoint so the same route owns session_info persistence.
 */
export function AutoNameDialog({ thread, onClose, onTitleChanged }) {
  const { t } = useI18n()
  const sessionId = thread?.id ? String(thread.id) : null
  const open = Boolean(sessionId)
  const [loading, setLoading] = useState(false)
  const [applying, setApplying] = useState(false)
  const [suggestion, setSuggestion] = useState('')
  const [source, setSource] = useState('')
  const [existingName, setExistingName] = useState('')
  const [error, setError] = useState('')
  const seqRef = useRef(0)
  const threadTitleRef = useRef('')
  threadTitleRef.current = thread?.title || ''

  const loadSuggestion = useCallback(async () => {
    if (!sessionId) return
    const seq = ++seqRef.current
    setLoading(true)
    setError('')
    setSuggestion('')
    try {
      const result = await autoNameSession(sessionId, { dry: true })
      if (seq !== seqRef.current) return
      const next = String(result?.suggestion || '').trim()
      if (!next) throw new Error(t('chat.autoName.empty'))
      setSuggestion(next)
      setSource(result?.source || '')
      setExistingName(result?.existingName || '')
    } catch (failure) {
      if (seq !== seqRef.current) return
      setError(failure?.message || t('chat.autoName.failed'))
    } finally {
      if (seq === seqRef.current) setLoading(false)
    }
  }, [sessionId, t])

  useEffect(() => {
    if (!sessionId) return undefined
    setApplying(false)
    setSuggestion('')
    setSource('')
    setExistingName('')
    setError('')
    void loadSuggestion()
    return () => {
      seqRef.current += 1
    }
  }, [sessionId, loadSuggestion])

  const applySuggestion = useCallback(async () => {
    if (!sessionId || !suggestion || applying) return
    const previousName = String(existingName || threadTitleRef.current || '').trim()
    setApplying(true)
    setError('')
    try {
      const result = await autoNameSession(sessionId, { title: suggestion })
      const appliedName = String(result?.name || suggestion).trim()
      onTitleChanged?.(sessionId, appliedName)
      const undoTitle = previousName && previousName !== appliedName ? previousName : ''
      if (undoTitle) {
        toast.undo(t('chat.autoName.applied'), {
          label: t('chat.autoName.undo'),
          onClick: () => {
            void (async () => {
              try {
                const undone = await autoNameSession(sessionId, { title: undoTitle })
                onTitleChanged?.(sessionId, String(undone?.name || undoTitle))
                toast.success(t('chat.autoName.undone'))
              } catch (failure) {
                toast.error(failure?.message || t('chat.autoName.failed'))
              }
            })()
          },
        })
      } else {
        toast.success(t('chat.autoName.applied'))
      }
      onClose?.()
    } catch (failure) {
      setError(failure?.message || t('chat.autoName.failed'))
    } finally {
      setApplying(false)
    }
  }, [applying, existingName, onClose, onTitleChanged, sessionId, suggestion, t])

  const busy = loading || applying

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={t('chat.autoName.title')}
      description={t('chat.autoName.description')}
      closeLabel={t('common.close')}
      width="max-w-lg"
      footer={
        <>
          <button
            type="button"
            onClick={onClose}
            disabled={applying}
            className="h-8 rounded-md px-3 text-[13px] font-medium text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-50"
          >
            {t('chat.autoName.discard')}
          </button>
          <button
            type="button"
            onClick={() => void loadSuggestion()}
            disabled={busy}
            className="flex h-8 items-center gap-1.5 rounded-md border border-border px-3 text-[13px] font-medium transition-colors hover:bg-surface-2 disabled:opacity-50"
          >
            <RefreshCw className={loading ? 'h-3.5 w-3.5 animate-spin' : 'h-3.5 w-3.5'} />
            {loading ? t('chat.autoName.generating') : t('chat.autoName.regenerate')}
          </button>
          <button
            type="button"
            onClick={() => void applySuggestion()}
            disabled={busy || !suggestion}
            className="flex h-8 items-center gap-1.5 rounded-md bg-action px-3 text-[13px] font-medium text-action-foreground transition-colors hover:bg-action/90 disabled:opacity-50"
          >
            {applying ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Sparkles className="h-3.5 w-3.5" />}
            {applying ? t('common.saving') : t('chat.autoName.apply')}
          </button>
        </>
      }
    >
      <div className="space-y-3">
        {loading ? (
          <div className="flex items-center gap-2 rounded-lg border border-border bg-surface-1 px-3 py-4 text-[13px] text-muted-foreground">
            <Loader2 className="h-4 w-4 animate-spin" />
            {t('chat.autoName.generating')}
          </div>
        ) : suggestion ? (
          <div className="rounded-lg border border-border bg-surface-1 px-3.5 py-3">
            <div className="mb-1 text-[11px] font-semibold uppercase tracking-[0.05em] text-muted-foreground">
              {t('chat.autoName.suggested')}
            </div>
            <div className="break-words text-[14px] font-medium text-foreground">
              {suggestion}
            </div>
            {existingName ? (
              <div className="mt-1 truncate text-[12px] text-muted-foreground">
                {t('chat.autoName.current', { name: existingName })}
              </div>
            ) : null}
          </div>
        ) : null}

        {source === 'fallback' && !loading ? (
          <p className="rounded-md border border-warning/30 bg-warning/10 px-3 py-2 text-[12px] leading-5 text-warning">
            {t('chat.autoName.fallback')}
          </p>
        ) : null}

        {error ? (
          <p className="rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-[12px] leading-5 text-destructive" role="alert">
            {error}
          </p>
        ) : null}
      </div>
    </Modal>
  )
}
