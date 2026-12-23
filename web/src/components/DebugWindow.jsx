import { Bug, PanelRight, PanelTop, X } from 'lucide-react'
import { useI18n } from '../lib/i18n'
import { cn } from '../lib/utils'
import { DebugPanel } from './DebugPanel'

export function DebugWindow({ placement, onPlacementChange, onClose }) {
  const { t } = useI18n()
  const isTop = placement === 'top'

  const dockButtonClass = (active) => cn(
    'grid h-7 w-7 place-items-center rounded-md transition-colors',
    active
      ? 'bg-surface-2 text-foreground'
      : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
  )

  return (
    <section
      role="region"
      aria-label={t('settings.debug')}
      className={cn(
        'fixed z-40 flex flex-col overflow-hidden rounded-xl border border-border bg-background shadow-dialog',
        isTop
          ? 'left-1/2 top-14 h-[min(42vh,420px)] w-[min(960px,calc(100vw-1.5rem))] -translate-x-1/2'
          : 'bottom-3 right-3 top-14 w-[min(480px,calc(100vw-1.5rem))]',
      )}
    >
      <header className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2">
        <Bug className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        <h2 className="min-w-0 flex-1 truncate text-[13px] font-semibold text-foreground">
          {t('settings.debug')}
        </h2>
        <div
          className="flex shrink-0 items-center gap-0.5"
          role="group"
          aria-label={t('debugPanel.positionLabel')}
        >
          <button
            type="button"
            onClick={() => onPlacementChange('top')}
            aria-label={t('debugPanel.dockTop')}
            aria-pressed={isTop}
            title={t('debugPanel.dockTop')}
            className={dockButtonClass(isTop)}
          >
            <PanelTop className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={() => onPlacementChange('right')}
            aria-label={t('debugPanel.dockRight')}
            aria-pressed={!isTop}
            title={t('debugPanel.dockRight')}
            className={dockButtonClass(!isTop)}
          >
            <PanelRight className="h-3.5 w-3.5" />
          </button>
        </div>
        <span aria-hidden="true" className="mx-0.5 h-4 w-px bg-border" />
        <button
          type="button"
          onClick={onClose}
          aria-label={t('common.close')}
          title={t('common.close')}
          className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto p-3">
        <DebugPanel compact={!isTop} />
      </div>
    </section>
  )
}

export default DebugWindow
