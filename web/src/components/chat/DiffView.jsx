import { useEffect, useMemo, useState } from 'react'
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  Columns2,
  FileText,
  Loader2,
  Rows3,
} from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { buildSplitRows, diffStats, parseUnifiedDiff } from '../../lib/agent/diff.js'
import { loadCheckpointDiff } from '../../lib/agent/checkpoints.js'
import { cn } from '../../lib/utils'

const MAX_RENDERED_ROWS = 200

function lineClass(line) {
  if (line?.type === 'add') return 'bg-success/10 text-foreground'
  if (line?.type === 'remove') return 'bg-destructive/10 text-foreground'
  return 'text-foreground/90'
}

function markerFor(line) {
  if (line?.type === 'add') return '+'
  if (line?.type === 'remove') return '-'
  return ' '
}

function HunkToggle({ collapsed, onClick, children }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="flex min-h-10 w-full items-center gap-1.5 border-y border-border/70 bg-surface-1 px-2 py-2 text-left font-mono text-[11px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground sm:min-h-0 sm:py-1"
    >
      {collapsed ? <ChevronRight className="h-3 w-3 shrink-0" /> : <ChevronDown className="h-3 w-3 shrink-0" />}
      <span className="min-w-0 flex-1 truncate">{children}</span>
    </button>
  )
}

function UnifiedHunk({ hunk }) {
  const { t } = useI18n()
  const [collapsed, setCollapsed] = useState(false)
  const [showAll, setShowAll] = useState(false)
  const lines = Array.isArray(hunk?.lines) ? hunk.lines : []
  const visible = showAll ? lines : lines.slice(0, MAX_RENDERED_ROWS)
  const hidden = lines.length - visible.length
  return (
    <div>
      <HunkToggle
        collapsed={collapsed}
        onClick={() => setCollapsed((value) => !value)}
      >
        {hunk?.header}
      </HunkToggle>
      {!collapsed ? (
        <div className="overflow-x-auto overscroll-x-contain font-mono text-[11px] leading-5">
          <div className="w-max min-w-full">
          {visible.map((line, index) => (
            <div
              key={`${index}-${line.oldLine ?? ''}-${line.newLine ?? ''}`}
              className={cn('grid min-w-[560px] grid-cols-[3.25rem_3.25rem_1.25rem_minmax(0,1fr)]', lineClass(line))}
            >
              <span className="select-none border-r border-border/50 px-1 text-right text-muted-foreground/70 tabular-nums">
                {line.oldLine ?? ''}
              </span>
              <span className="select-none border-r border-border/50 px-1 text-right text-muted-foreground/70 tabular-nums">
                {line.newLine ?? ''}
              </span>
              <span className={cn(
                'select-none text-center',
                line.type === 'add' ? 'text-success' : (line.type === 'remove' ? 'text-destructive' : 'text-muted-foreground/50'),
              )}>
                {markerFor(line)}
              </span>
              <span className="whitespace-pre px-2 pr-4">{line.content}</span>
            </div>
          ))}
          {hidden > 0 ? (
            <button
              type="button"
              onClick={() => setShowAll(true)}
              className="w-full border-t border-border/50 bg-surface-1 px-3 py-1.5 text-center text-[11px] text-muted-foreground hover:bg-surface-2 hover:text-foreground"
            >
              {t('chat.diff.showMoreLines', { count: hidden })}
            </button>
          ) : null}
          </div>
        </div>
      ) : null}
    </div>
  )
}

function SplitCell({ cell, kind }) {
  if (!cell) {
    return (
      <div className="flex min-h-[1.25rem] bg-surface-1/60">
        <span className="w-10 shrink-0 border-r border-border/50" />
        <span className="flex-1" />
      </div>
    )
  }
  const tone = kind === 'remove'
    ? 'bg-destructive/10'
    : (kind === 'add' ? 'bg-success/10' : '')
  return (
    <div className={cn('flex min-h-[1.25rem] min-w-0', tone)}>
      <span className="w-10 shrink-0 select-none border-r border-border/50 px-1 text-right text-muted-foreground/70 tabular-nums">
        {cell.line ?? ''}
      </span>
      <span className="min-w-0 flex-1 whitespace-pre-wrap break-words px-2">{cell.content}</span>
    </div>
  )
}

function SplitHunk({ hunk }) {
  const { t } = useI18n()
  const [collapsed, setCollapsed] = useState(false)
  const [showAll, setShowAll] = useState(false)
  const rows = useMemo(() => buildSplitRows(hunk), [hunk])
  const visible = showAll ? rows : rows.slice(0, MAX_RENDERED_ROWS)
  const hidden = rows.length - visible.length
  return (
    <div>
      <HunkToggle
        collapsed={collapsed}
        onClick={() => setCollapsed((value) => !value)}
      >
        {hunk?.header}
      </HunkToggle>
      {!collapsed ? (
        <div className="overflow-x-auto overscroll-x-contain font-mono text-[11px] leading-5">
          <div className="min-w-[560px]">
            {visible.map((row, index) => (
              <div key={index} className="grid grid-cols-2 divide-x divide-border/60">
                <SplitCell
                  cell={row.left}
                  kind={row.left && row.right ? 'remove' : (row.left ? 'remove' : null)}
                />
                <SplitCell
                  cell={row.right}
                  kind={row.right && row.left ? 'add' : (row.right ? 'add' : null)}
                />
              </div>
            ))}
            {hidden > 0 ? (
              <button
                type="button"
                onClick={() => setShowAll(true)}
                className="w-full border-t border-border/50 bg-surface-1 px-3 py-1.5 text-center text-[11px] text-muted-foreground hover:bg-surface-2 hover:text-foreground"
              >
                {t('chat.diff.showMoreLines', { count: hidden })}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  )
}

export function DiffView({ diff, sessionId = null }) {
  const { t } = useI18n()
  const activeSessionId = sessionId || diff?.sessionId || null
  const from = diff?.from || null
  const to = diff?.to || null
  const filePath = diff?.path || diff?.file?.relativePath || diff?.file?.filePath || null
  const [layout, setLayout] = useState(diff?.mode === 'split' ? 'split' : 'unified')
  const [state, setState] = useState({ loading: Boolean(activeSessionId), error: null, data: null })

  useEffect(() => {
    if (!activeSessionId) {
      setState({ loading: false, error: null, data: null })
      return undefined
    }
    const controller = new AbortController()
    setState({ loading: true, error: null, data: null })
    loadCheckpointDiff(
      activeSessionId,
      { from: from || undefined, to: to || undefined, path: filePath || undefined, mode: 'unified' },
      { signal: controller.signal },
    )
      .then((data) => {
        if (!controller.signal.aborted) setState({ loading: false, error: null, data })
      })
      .catch((error) => {
        if (controller.signal.aborted || error?.name === 'AbortError') return
        setState({ loading: false, error: error?.message || String(error), data: null })
      })
    return () => controller.abort()
  }, [activeSessionId, from, to, filePath])

  const files = useMemo(() => {
    const data = state.data
    if (!data || data.enabled === false) return []
    if (Array.isArray(data.files) && data.files.length > 0) return data.files
    if (typeof data.diff === 'string' && data.diff.trim()) {
      return parseUnifiedDiff(data.diff).files
    }
    return []
  }, [state.data])
  const stats = useMemo(() => diffStats(files), [files])
  const title = diff?.title || filePath || t('chat.diff.title')

  let body = null
  if (!activeSessionId) {
    body = (
      <div className="flex h-full items-center justify-center p-6 text-center text-xs text-muted-foreground">
        {t('chat.diff.unavailable')}
      </div>
    )
  } else if (state.loading) {
    body = (
      <div className="flex h-full items-center justify-center gap-2 p-6 text-xs text-muted-foreground">
        <Loader2 className="h-4 w-4 animate-spin" />
        {t('chat.diff.loading')}
      </div>
    )
  } else if (state.error) {
    body = (
      <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-xs text-destructive">
        <AlertTriangle className="h-5 w-5" />
        <span>{t('chat.diff.loadFailed')}</span>
        <span className="break-words text-muted-foreground">{state.error}</span>
      </div>
    )
  } else if (state.data?.enabled === false) {
    body = (
      <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-xs text-muted-foreground">
        <AlertTriangle className="h-5 w-5 text-warning/80" />
        <span>{t('chat.diff.unavailable')}</span>
        {state.data?.state ? <span className="font-mono text-[10px] opacity-80">{state.data.state}</span> : null}
        {state.data?.error ? <span className="break-words text-[11px]">{state.data.error}</span> : null}
      </div>
    )
  } else if (files.length === 0) {
    body = (
      <div className="flex h-full items-center justify-center p-6 text-xs text-muted-foreground">
        {state.data?.error || t('chat.diff.empty')}
      </div>
    )
  } else {
    body = (
      <div className="min-h-0 flex-1 overflow-auto">
        {files.map((file, fileIndex) => (
          <div key={`${file.path || file.newPath || file.oldPath || 'file'}-${fileIndex}`} className="border-b border-border last:border-b-0">
            <div className="sticky top-0 z-10 flex items-center gap-2 border-b border-border bg-surface-1 px-3 py-1.5 text-[11px]">
              <FileText className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate font-mono text-foreground" title={file.path || file.newPath || file.oldPath}>
                {file.path || file.newPath || file.oldPath}
              </span>
              {file.oldPath && file.newPath && file.oldPath !== file.newPath ? (
                <span className="hidden shrink-0 truncate font-mono text-[10px] text-muted-foreground sm:inline" title={file.oldPath}>
                  ← {file.oldPath}
                </span>
              ) : null}
              {file.additions > 0 ? <span className="shrink-0 text-success">+{file.additions}</span> : null}
              {file.deletions > 0 ? <span className="shrink-0 text-destructive">-{file.deletions}</span> : null}
            </div>
            {file.binary ? (
              <div className="flex items-center gap-2 px-3 py-3 text-[11px] text-muted-foreground">
                <AlertTriangle className="h-3.5 w-3.5" />
                {t('chat.diff.binary')}
              </div>
            ) : file.hunks?.length ? (
              file.hunks.map((hunk, hunkIndex) => (
                layout === 'split' ? (
                  <SplitHunk key={`${hunk.header}-${hunkIndex}`} hunk={hunk} />
                ) : (
                  <UnifiedHunk key={`${hunk.header}-${hunkIndex}`} hunk={hunk} />
                )
              ))
            ) : (
              <div className="px-3 py-3 text-[11px] text-muted-foreground">
                {t('chat.diff.noChanges')}
              </div>
            )}
          </div>
        ))}
      </div>
    )
  }

  return (
    <div className="flex h-full min-h-0 flex-col bg-background">
      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-2">
        <div className="min-w-0 flex-1">
          <div className="truncate font-mono text-[11px] text-foreground" title={title}>{title}</div>
          <div className="mt-0.5 flex items-center gap-2 text-[10px] text-muted-foreground">
            {stats.additions > 0 ? <span className="text-success">+{stats.additions}</span> : null}
            {stats.deletions > 0 ? <span className="text-destructive">-{stats.deletions}</span> : null}
            {state.data?.truncated ? <span className="text-warning">{t('chat.diff.truncated')}</span> : null}
          </div>
        </div>
        <div className="inline-flex shrink-0 rounded-md border border-border bg-surface-1 p-0.5">
          <button
            type="button"
            onClick={() => setLayout('unified')}
            title={t('chat.diff.unified')}
            className={cn(
              'inline-flex min-h-9 items-center gap-1 rounded px-2 py-1.5 text-[10px] transition-colors sm:min-h-0 sm:px-1.5 sm:py-1',
              layout === 'unified'
                ? 'bg-card text-foreground shadow-sm'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            <Rows3 className="h-3 w-3" />
            {t('chat.diff.unified')}
          </button>
          <button
            type="button"
            onClick={() => setLayout('split')}
            title={t('chat.diff.split')}
            className={cn(
              'inline-flex min-h-9 items-center gap-1 rounded px-2 py-1.5 text-[10px] transition-colors sm:min-h-0 sm:px-1.5 sm:py-1',
              layout === 'split'
                ? 'bg-card text-foreground shadow-sm'
                : 'text-muted-foreground hover:text-foreground',
            )}
          >
            <Columns2 className="h-3 w-3" />
            {t('chat.diff.split')}
          </button>
        </div>
      </div>
      {body}
    </div>
  )
}

export default DiffView
