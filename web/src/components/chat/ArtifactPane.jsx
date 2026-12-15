import { Download, ExternalLink, PanelRightClose } from 'lucide-react'
import { FilePreviewPane } from '../preview/FilePreviewPane'
import useUiStore from '../../lib/uiStore'
import { useI18n } from '../../lib/i18n'

export function ArtifactPane({ onHide, width = 380 }) {
  const { t } = useI18n()
  const { artifact, closeArtifact } = useUiStore()
  const close = () => {
    closeArtifact()
    onHide?.()
  }

  return (
    <>
      <div className="fixed inset-0 z-30 bg-black/30 xl:hidden" onClick={close} />
      <aside
        style={{ '--pane-w': `${width}px` }}
        className="fixed inset-y-0 right-0 z-40 flex w-[min(420px,100%)] flex-col bg-background xl:static xl:z-auto xl:w-[var(--pane-w)]"
      >
      <div className="flex h-pageheader shrink-0 items-center gap-2 px-4">
        <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground/90">
          {artifact?.name || t('chat.artifact.title')}
        </span>
        {artifact?.url ? (
          <>
            <a
              href={artifact.url}
              download={artifact.name}
              title={t('files.download')}
              aria-label={t('files.download')}
              className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
            >
              <Download className="h-4 w-4" />
            </a>
            <a
              href={artifact.url}
              target="_blank"
              rel="noopener noreferrer"
              title={t('files.openInNew')}
              aria-label={t('files.openInNew')}
              className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
            >
              <ExternalLink className="h-4 w-4" />
            </a>
          </>
        ) : null}
        <button
          type="button"
          onClick={close}
          title={t('chat.artifact.close')}
          aria-label={t('chat.artifact.close')}
          className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
        >
          <PanelRightClose className="h-4 w-4" />
        </button>
      </div>
      <div className="min-h-0 flex-1">
        {artifact ? (
          <FilePreviewPane name={artifact.name} url={artifact.url} mime={artifact.mime} compact hideToolbar />
        ) : (
          <div className="flex h-full items-center justify-center p-6 text-center text-xs leading-5 text-muted-foreground">
            {t('chat.artifact.empty')}
          </div>
        )}
      </div>
      </aside>
    </>
  )
}
