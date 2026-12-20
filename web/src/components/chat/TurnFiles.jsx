import { useState } from 'react'
import { FileText, FolderOpen } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { turnFileToArtifact } from '../../lib/agent/session-client.js'
import { cn } from '../../lib/utils'

const DEFAULT_VISIBLE = 12

export function TurnFiles({ files = [], cwd, onOpen }) {
  const { t } = useI18n()
  const [showAll, setShowAll] = useState(false)
  if (!Array.isArray(files) || files.length === 0) return null
  const visible = showAll ? files : files.slice(0, DEFAULT_VISIBLE)
  const hiddenCount = files.length - visible.length

  return (
    <div className="mt-2 flex flex-wrap items-center gap-1.5">
      <span className="mr-0.5 inline-flex items-center gap-1 text-[11px] text-muted-foreground">
        <FolderOpen className="h-3 w-3" />
        {t('chat.turnFiles.title')}
      </span>
      {visible.map((file, index) => {
        const artifact = turnFileToArtifact(file, cwd)
        if (!artifact) return null
        const label = artifact.relativePath || artifact.name
        return (
          <button
            key={`${artifact.filePath || artifact.name}-${index}`}
            type="button"
            onClick={() => onOpen?.(artifact)}
            title={artifact.filePath || label}
            className={cn(
              'inline-flex max-w-[240px] items-center gap-1.5 rounded-md border border-border bg-card px-2 py-1 text-[11px] text-muted-foreground transition-colors hover:border-border-strong hover:bg-surface-1 hover:text-foreground',
              artifact.missing ? 'border-warning/40 text-warning' : null,
            )}
          >
            <FileText className="h-3 w-3 shrink-0" />
            <span className="truncate">{artifact.name || label}</span>
            {artifact.status === 'renamed' ? (
              <span className="shrink-0 rounded-sm bg-surface-2 px-1 text-[10px] text-muted-foreground">
                {t('chat.artifact.renamed')}
              </span>
            ) : null}
            {artifact.missing ? (
              <span className="shrink-0 rounded-sm bg-warning/15 px-1 text-[10px] text-warning">
                {t('chat.artifact.missing')}
              </span>
            ) : null}
          </button>
        )
      })}
      {hiddenCount > 0 || (showAll && files.length > DEFAULT_VISIBLE) ? (
        <button
          type="button"
          onClick={() => setShowAll((value) => !value)}
          className="rounded-md px-2 py-1 text-[11px] text-muted-foreground underline-offset-2 transition-colors hover:bg-surface-2 hover:text-foreground hover:underline"
        >
          {showAll
            ? t('chat.turnFiles.showFewer')
            : t('chat.turnFiles.showAll', { count: files.length })}
        </button>
      ) : null}
    </div>
  )
}

export default TurnFiles
