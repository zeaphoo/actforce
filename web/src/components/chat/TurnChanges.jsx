import { useEffect, useMemo, useState } from 'react'
import { FileText, FolderOpen } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import useUiStore from '../../lib/uiStore'
import { turnFileToArtifact } from '../../lib/agent/session-client.js'
import {
  loadCheckpointStatus,
  normalizeCheckpointFiles,
} from '../../lib/agent/checkpoints.js'
import { cn } from '../../lib/utils'

const DEFAULT_VISIBLE = 12

const STATUS_META = {
  added: {
    letter: 'A',
    badge: 'border-success/30 bg-success/10 text-success',
  },
  modified: {
    letter: 'M',
    badge: 'border-warning/30 bg-warning/10 text-warning',
  },
  deleted: {
    letter: 'D',
    badge: 'border-destructive/30 bg-destructive/10 text-destructive',
  },
  renamed: {
    letter: 'R',
    badge: 'border-primary/30 bg-primary/10 text-primary-text',
  },
}

export function TurnChanges({
  checkpoint = null,
  fallbackFiles = [],
  sessionId = null,
  cwd = null,
  onOpenArtifact = null,
}) {
  const { t } = useI18n()
  const openDiff = useUiStore((state) => state.openDiff)
  const openArtifactFromStore = useUiStore((state) => state.openArtifact)
  const [showAll, setShowAll] = useState(false)
  const [fetched, setFetched] = useState({
    key: null,
    files: [],
    enabled: true,
    state: null,
    error: null,
    loading: false,
  })

  const oid = checkpoint?.oid || null
  const inlineFiles = Array.isArray(checkpoint?.files) ? checkpoint.files : null
  const needsFetch = Boolean(sessionId && oid && inlineFiles === null)
  const cacheKey = sessionId && oid ? `${sessionId}:${oid}` : null

  useEffect(() => {
    setShowAll(false)
  }, [oid])

  useEffect(() => {
    if (!needsFetch || !sessionId || !oid) {
      setFetched({ key: null, files: [], enabled: true, state: null, error: null, loading: false })
      return undefined
    }
    let cancelled = false
    const key = `${sessionId}:${oid}`
    setFetched((previous) => (
      previous.key === key
        ? previous
        : { key, files: [], enabled: true, state: null, error: null, loading: true }
    ))
    loadCheckpointStatus(sessionId, oid)
      .then((status) => {
        if (cancelled) return
        setFetched({
          key,
          files: normalizeCheckpointFiles(status.files, cwd),
          enabled: status.enabled,
          state: status.state,
          error: status.error,
          loading: false,
        })
      })
      .catch((error) => {
        if (cancelled) return
        setFetched({
          key,
          files: [],
          enabled: false,
          state: null,
          error: error?.message || String(error),
          loading: false,
        })
      })
    return () => {
      cancelled = true
    }
  }, [needsFetch, sessionId, oid, cwd])

  const rawFiles = useMemo(() => {
    if (inlineFiles !== null) return inlineFiles
    if (needsFetch) {
      const current = fetched.key === cacheKey ? fetched.files : []
      if (current.length > 0) return current
      if (!fetched.loading && fallbackFiles.length > 0) return fallbackFiles
      return current
    }
    return fallbackFiles
  }, [inlineFiles, needsFetch, fetched, cacheKey, fallbackFiles])

  const files = useMemo(
    () => normalizeCheckpointFiles(rawFiles, cwd),
    [rawFiles, cwd],
  )

  if (files.length === 0) return null
  const visible = showAll ? files : files.slice(0, DEFAULT_VISIBLE)
  const hiddenCount = files.length - visible.length

  const openFile = (file) => {
    const artifact = turnFileToArtifact(file, cwd)
    if (!artifact) return
    if (typeof onOpenArtifact === 'function') onOpenArtifact(artifact)
    else openArtifactFromStore(artifact)
  }

  const openFileDiff = (file) => {
    if (sessionId && oid) {
      const relative = file.relativePath || file.path || file.filePath
      openDiff({
        sessionId,
        cwd,
        from: checkpoint?.parent || undefined,
        to: oid,
        path: relative,
        title: `${relative} · ${t('chat.diff.title')}`,
        mode: 'unified',
      })
      return
    }
    openFile(file)
  }

  return (
    <div className="mt-2 flex flex-wrap items-center gap-1.5">
      <span className="mr-0.5 inline-flex items-center gap-1 text-[11px] text-muted-foreground">
        <FileText className="h-3 w-3" />
        {t('chat.turnChanges.title')}
        <span className="tabular-nums opacity-70">{files.length}</span>
      </span>
      {visible.map((file, index) => {
        const meta = STATUS_META[file.status] || STATUS_META.modified
        const relative = file.relativePath || file.path || file.filePath
        const renameHint = file.status === 'renamed' && file.originalPath
          ? `${t('chat.turnChanges.renamedFrom', { path: file.originalPath })} → ${relative}`
          : null
        const tooltip = `${renameHint ? `${renameHint} · ` : ''}${t('chat.turnChanges.clickToViewDiff')}`
        return (
          <span
            key={`${file.filePath}-${file.status}-${index}`}
            className={cn(
              'inline-flex max-w-[280px] items-center overflow-hidden rounded-md border border-border bg-card transition-colors hover:border-border-strong',
              file.missing ? 'border-warning/40' : null,
            )}
          >
            <button
              type="button"
              onClick={() => openFileDiff(file)}
              title={tooltip}
              className="inline-flex min-w-0 items-center gap-1.5 px-2 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
            >
              <span
                className={cn(
                  'grid h-4 w-4 shrink-0 place-items-center rounded-sm border text-[9px] font-semibold leading-none',
                  meta.badge,
                )}
              >
                {meta.letter}
              </span>
              <span className="truncate font-mono">{relative}</span>
            </button>
            {file.status !== 'deleted' ? (
              <button
                type="button"
                onClick={(event) => {
                  event.stopPropagation()
                  openFile(file)
                }}
                title={t('chat.turnChanges.openFile')}
                aria-label={t('chat.turnChanges.openFile')}
                className="grid h-6 w-6 shrink-0 place-items-center border-l border-border/70 text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
              >
                <FolderOpen className="h-3 w-3" />
              </button>
            ) : null}
          </span>
        )
      })}
      {hiddenCount > 0 || (showAll && files.length > DEFAULT_VISIBLE) ? (
        <button
          type="button"
          onClick={() => setShowAll((value) => !value)}
          className="rounded-md px-2 py-1 text-[11px] text-muted-foreground underline-offset-2 transition-colors hover:bg-surface-2 hover:text-foreground hover:underline"
        >
          {showAll
            ? t('chat.turnChanges.showFewer')
            : t('chat.turnChanges.showAll', { count: files.length })}
        </button>
      ) : null}
    </div>
  )
}

export default TurnChanges
