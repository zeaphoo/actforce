import { useEffect, useState } from 'react'
import { createPortal } from 'react-dom'
import { ArrowLeft, X } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import useUiStore from '../../lib/uiStore'
import { SubagentViewer } from './SubagentViewer'

export function SubagentDialog() {
  const { t } = useI18n()
  const target = useUiStore((state) => state.subagentViewer)
  const closeSubagent = useUiStore((state) => state.closeSubagent)
  const [stack, setStack] = useState([])

  useEffect(() => {
    if (target?.sessionId) {
      setStack([target])
    } else {
      setStack([])
    }
  }, [target?.sessionId, target?.nonce])

  useEffect(() => {
    if (!target?.sessionId) return undefined
    const onKeyDown = (event) => {
      if (event.key === 'Escape' && !event.defaultPrevented) {
        closeSubagent()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [target?.sessionId, closeSubagent])

  if (!target?.sessionId || stack.length === 0) return null
  const current = stack[stack.length - 1]
  const openNested = (next) => {
    if (!next?.sessionId) return
    setStack((currentStack) => [
      ...currentStack,
      {
        ...next,
        sessionId: String(next.sessionId),
        nonce: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
      },
    ])
  }
  const goBack = () => {
    setStack((currentStack) => (
      currentStack.length > 1 ? currentStack.slice(0, -1) : currentStack
    ))
  }
  const close = () => {
    setStack([])
    closeSubagent()
  }

  return createPortal(
    <div className="fixed inset-0 z-[60] flex items-center justify-center bg-black/50 p-2 sm:p-4">
      <div className="absolute inset-0" onClick={close} />
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t('chat.subagent.viewerTitle')}
        className="relative flex h-[88vh] w-full max-w-5xl flex-col overflow-hidden rounded-xl border border-border bg-background shadow-2xl"
      >
        <div className="flex h-11 shrink-0 items-center gap-2 border-b border-border px-3">
          {stack.length > 1 ? (
            <button
              type="button"
              onClick={goBack}
              title={t('chat.subagent.back')}
              aria-label={t('chat.subagent.back')}
              className="inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
            >
              <ArrowLeft className="h-3.5 w-3.5" />
              {t('chat.subagent.back')}
            </button>
          ) : null}
          <div className="min-w-0 flex-1 truncate text-[12px] font-medium text-muted-foreground">
            {t('chat.subagent.viewerTitle')}
            {stack.length > 1 ? ` · ${stack.length}` : ''}
          </div>
          <button
            type="button"
            onClick={close}
            title={t('common.close')}
            aria-label={t('common.close')}
            className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
        <div className="min-h-0 flex-1">
          <SubagentViewer
            key={current.sessionId}
            sessionId={current.sessionId}
            meta={current}
            onOpenSubagent={openNested}
          />
        </div>
      </div>
    </div>,
    document.body,
  )
}

export default SubagentDialog
