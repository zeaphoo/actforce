import { useEffect, useMemo } from 'react'
import {
  Download,
  ExternalLink,
  FileText,
  FolderOpen,
  Loader2,
  PanelRightClose,
} from 'lucide-react'
import { FilePreviewPane } from '../preview/FilePreviewPane'
import { DiffView } from './DiffView'
import useUiStore from '../../lib/uiStore'
import { useI18n } from '../../lib/i18n'
import { useThreadStore } from '../../lib/threadStore'
import {
  artifactMergeKey,
  collectCheckpointArtifacts,
  collectSessionArtifacts,
  mergeSessionArtifacts,
} from '../../lib/agent/artifacts.js'
import { cn } from '../../lib/utils'

function normalizeSelectedArtifact(selected) {
  if (!selected || typeof selected !== 'object') return null
  const mime = selected.mime || selected.type || null
  const kind = selected.kind
    || (selected.filePath ? 'file' : (mime && String(mime).startsWith('image/') ? 'image' : (selected.url ? 'url' : 'document')))
  const name = selected.name || (selected.filePath ? String(selected.filePath).split(/[\\/]/).pop() : 'artifact')
  return {
    ...selected,
    id: selected.id || (selected.filePath ? `file:${selected.filePath}` : `${kind}:${selected.url || name}`),
    kind,
    name,
    mime,
    filePath: selected.filePath || selected.path || undefined,
    writes: Number.isFinite(selected.writes) ? selected.writes : 0,
    sources: Array.isArray(selected.sources) ? selected.sources : [],
    missing: selected.missing === true,
  }
}

export function ArtifactPane({ onHide, width = 380, sessionId = null }) {
  const { t } = useI18n()
  const { artifact: selected, diff, openArtifact, closeArtifact, closeDiff } = useUiStore()
  const thread = useThreadStore((state) => (sessionId ? state.threads[sessionId] || null : null))
  const close = () => {
    closeArtifact()
    closeDiff()
    onHide?.()
  }

  useEffect(() => {
    if (!sessionId) return
    void useThreadStore.getState().loadArtifacts(sessionId)
  }, [sessionId])

  const localArtifacts = useMemo(
    () => collectSessionArtifacts(
      thread?.sessionState?.messages || [],
      undefined,
      thread?.cwd || null,
    ),
    [thread?.sessionState?.messages, thread?.cwd],
  )
  const checkpointArtifacts = useMemo(
    () => collectCheckpointArtifacts(thread?.turnCheckpoints || [], thread?.cwd || null),
    [thread?.turnCheckpoints, thread?.cwd],
  )
  const serverArtifacts = useMemo(
    () => (Array.isArray(thread?.artifacts) ? thread.artifacts : []),
    [thread?.artifacts],
  )
  const merged = useMemo(
    () => mergeSessionArtifacts(serverArtifacts, checkpointArtifacts, localArtifacts),
    [serverArtifacts, checkpointArtifacts, localArtifacts],
  )
  const selectedEntry = useMemo(() => {
    const normalized = normalizeSelectedArtifact(selected)
    if (!normalized) return null
    const key = artifactMergeKey(normalized)
    const found = merged.find((item) => (
      artifactMergeKey(item) === key
      || (normalized.url && item.url === normalized.url)
      || (normalized.filePath && item.filePath === normalized.filePath)
    ))
    return found || normalized
  }, [merged, selected])

  const displayList = useMemo(() => {
    if (!selectedEntry) return merged
    const key = artifactMergeKey(selectedEntry)
    if (merged.some((item) => artifactMergeKey(item) === key || (selectedEntry.url && item.url === selectedEntry.url))) {
      return merged
    }
    return [selectedEntry, ...merged]
  }, [merged, selectedEntry])

  const selectedKey = selectedEntry ? artifactMergeKey(selectedEntry) : null
  const loading = Boolean(thread?.artifactsLoading)
  const error = thread?.artifactsError || ''

  return (
    <>
      <div className="fixed inset-0 z-30 bg-black/40 xl:hidden" onClick={close} />
      <aside
        style={{ '--pane-w': `${width}px` }}
        className="fixed inset-y-0 right-0 z-40 flex w-[min(420px,100%)] max-w-full flex-col bg-background shadow-dialog xl:static xl:z-auto xl:h-auto xl:w-[var(--pane-w)] xl:shadow-none max-md:bottom-auto max-md:left-0 max-md:right-0 max-md:top-0 max-md:h-[var(--app-viewport-height,100dvh)] max-md:w-full max-md:shadow-none"
      >
        <div className="flex h-pageheader min-w-0 shrink-0 items-center gap-1 px-2 sm:gap-2 sm:px-4 max-md:h-auto max-md:min-h-[44px] max-md:pt-[env(safe-area-inset-top)]">
          <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground/90">
            {diff ? (diff.title || t('chat.diff.title')) : (selectedEntry?.name || t('chat.artifact.sessionTitle'))}
          </span>
          {!diff && selectedEntry?.url && !selectedEntry.missing ? (
            <>
              <a
                href={selectedEntry.url}
                download={selectedEntry.name}
                title={t('files.download')}
                aria-label={t('files.download')}
                className="grid h-11 w-11 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground md:h-8 md:w-8"
              >
                <Download className="h-4 w-4" />
              </a>
              <a
                href={selectedEntry.url}
                target="_blank"
                rel="noopener noreferrer"
                title={t('files.openInNew')}
                aria-label={t('files.openInNew')}
                className="grid h-11 w-11 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground md:h-8 md:w-8"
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
            className="grid h-11 w-11 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground md:h-8 md:w-8"
          >
            <PanelRightClose className="h-4 w-4" />
          </button>
        </div>

        <div className="flex min-h-0 flex-1 flex-col max-md:pb-[env(safe-area-inset-bottom)]">
          <div className="shrink-0 border-b border-border">
            <div className="flex h-8 items-center gap-2 px-4 text-[11px] font-medium uppercase tracking-[0.05em] text-muted-foreground/80">
              <FolderOpen className="h-3.5 w-3.5" />
              <span className="flex-1">{t('chat.artifact.list')}</span>
              {displayList.length ? (
                <span className="tabular-nums opacity-80">{displayList.length}</span>
              ) : null}
            </div>
            <div className="max-h-[42vh] overflow-y-auto px-2 pb-2 max-md:max-h-[32vh] xl:max-h-[38%]">
              {loading && displayList.length === 0 ? (
                <div className="flex items-center gap-2 px-2 py-2 text-[12px] text-muted-foreground">
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  {t('chat.artifact.loading')}
                </div>
              ) : error && displayList.length === 0 ? (
                <div className="px-2 py-2 text-[12px] text-destructive">{error}</div>
              ) : displayList.length === 0 ? (
                <div className="px-2 py-2 text-[12px] text-muted-foreground">
                  {t('chat.artifact.empty')}
                </div>
              ) : (
                <div className="space-y-0.5">
                  {displayList.map((item) => {
                    const key = artifactMergeKey(item)
                    const isSelected = key === selectedKey || (selectedEntry?.url && item.url === selectedEntry.url)
                    return (
                      <button
                        key={key || item.id || item.name}
                        type="button"
                        onClick={() => openArtifact(item)}
                        title={item.filePath || item.relativePath || item.url || item.name}
                        className={cn(
                          'flex min-h-11 w-full items-start gap-2 rounded-md px-2 py-1.5 text-left text-[12px] transition-colors md:min-h-0',
                          isSelected
                            ? 'bg-surface-2 text-foreground'
                            : 'text-muted-foreground hover:bg-surface-1 hover:text-foreground',
                        )}
                      >
                        <FileText className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                        <span className="min-w-0 flex-1">
                          <span className="flex min-w-0 items-center gap-1">
                            <span className="truncate font-medium">{item.name || item.relativePath}</span>
                            {item.missing ? (
                              <span className="shrink-0 rounded-sm bg-warning/15 px-1 text-[10px] text-warning">
                                {t('chat.artifact.missing')}
                              </span>
                            ) : null}
                            {item.status === 'renamed' ? (
                              <span className="shrink-0 rounded-sm bg-surface-2 px-1 text-[10px] text-muted-foreground">
                                {t('chat.artifact.renamed')}
                              </span>
                            ) : null}
                          </span>
                          {item.relativePath && item.relativePath !== item.name ? (
                            <span className="mt-0.5 block truncate font-mono text-[10px] text-muted-foreground/75">
                              {item.relativePath}
                            </span>
                          ) : null}
                          {item.status === 'renamed' && item.originalPath ? (
                            <span className="mt-0.5 block truncate text-[10px] text-muted-foreground/70">
                              {item.originalPath}
                            </span>
                          ) : null}
                        </span>
                      </button>
                    )
                  })}
                </div>
              )}
              {error && displayList.length > 0 ? (
                <div className="px-2 pt-1 text-[11px] text-destructive">{error}</div>
              ) : null}
            </div>
          </div>

          <div className="min-h-0 flex-1">
            {diff ? (
              <DiffView diff={diff} sessionId={sessionId || diff.sessionId || null} />
            ) : selectedEntry ? (
              selectedEntry.missing ? (
                <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-xs leading-5 text-muted-foreground">
                  <FileText className="h-8 w-8 text-warning/70" />
                  <span className="font-medium text-warning">{t('chat.artifact.missing')}</span>
                  <span className="break-all font-mono text-[11px]">
                    {selectedEntry.relativePath || selectedEntry.filePath || selectedEntry.name}
                  </span>
                </div>
              ) : (
                <FilePreviewPane
                  name={selectedEntry.name}
                  url={selectedEntry.url}
                  mime={selectedEntry.mime}
                  compact
                  hideToolbar
                />
              )
            ) : (
              <div className="flex h-full items-center justify-center p-6 text-center text-xs leading-5 text-muted-foreground">
                {displayList.length > 0 ? t('chat.artifact.selectHint') : t('chat.artifact.empty')}
              </div>
            )}
          </div>
        </div>
      </aside>
    </>
  )
}

export default ArtifactPane
