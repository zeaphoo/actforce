import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { ChevronUp, Folder, HardDrive, X } from 'lucide-react'
import { useI18n } from '../lib/i18n'
import { getAuthHeaders } from '../lib/auth'
import {
  directoryFilterText,
  filterDirectoryEntries,
  formatDirectoryModified,
  loadDirectoryPickerPrefs,
  saveDirectoryPickerPrefs,
  sortDirectoryEntries,
} from '../lib/directory-picker'

async function loadDirectories(directory, showHidden) {
  const params = new URLSearchParams()
  if (directory) params.set('path', directory)
  params.set('showHidden', showHidden ? '1' : '0')
  const response = await fetch(`/api/fs/browse?${params.toString()}`, {
    headers: getAuthHeaders(),
  })
  const data = await response.json().catch(() => null)
  if (!response.ok || data?.error) {
    throw new Error(data?.message || data?.error || data?.detail || `HTTP ${response.status}`)
  }
  return data
}

async function createDirectory(parentPath, name) {
  const response = await fetch('/api/fs/browse', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', ...getAuthHeaders() },
    body: JSON.stringify({ path: parentPath, name }),
  })
  const data = await response.json().catch(() => null)
  if (!response.ok || data?.error || !data?.path) {
    throw new Error(data?.message || data?.error || data?.detail || `HTTP ${response.status}`)
  }
  return data.path
}

function isWindowsDriveRoot(directory) {
  return /^[a-zA-Z]:[\\/]?$/.test(directory || '')
}

export function DirectoryPicker({ onCancel, onSelect, initialPath, busy = false, error }) {
  const { t, locale } = useI18n()
  const [portalTarget, setPortalTarget] = useState(null)
  const [currentPath, setCurrentPath] = useState('')
  const [homePath, setHomePath] = useState('')
  const [parentDirectory, setParentDirectory] = useState(null)
  const [pathInput, setPathInput] = useState(initialPath || '')
  const [directories, setDirectories] = useState([])
  const [drives, setDrives] = useState(null)
  const [loadError, setLoadError] = useState(null)
  const [loading, setLoading] = useState(true)
  const [showHidden, setShowHidden] = useState(() => loadDirectoryPickerPrefs().showHidden)
  const [sortBy, setSortBy] = useState(() => loadDirectoryPickerPrefs().sort)
  const [createOpen, setCreateOpen] = useState(false)
  const [directoryName, setDirectoryName] = useState('')
  const [createError, setCreateError] = useState(null)
  const [creating, setCreating] = useState(false)
  const showHiddenRef = useRef(showHidden)
  showHiddenRef.current = showHidden
  const backdropPressRef = useRef(false)
  const createBackdropPressRef = useRef(false)
  const browseRef = useRef(0)
  const editRef = useRef(0)

  const navigateTo = useCallback(async (directory, hidden) => {
    const browse = ++browseRef.current
    const edit = editRef.current
    setLoading(true)
    setLoadError(null)
    try {
      const data = await loadDirectories(directory, hidden ?? showHiddenRef.current)
      if (browse !== browseRef.current) return
      const nextPath = data.path ?? directory ?? '/'
      setCurrentPath(nextPath)
      setHomePath(data.homePath ?? '')
      setParentDirectory(data.parentPath ?? null)
      if (edit === editRef.current) setPathInput(nextPath)
      setDirectories(Array.isArray(data.directories) ? data.directories : [])
      setDrives(Array.isArray(data.drives) ? data.drives : null)
    } catch (cause) {
      if (browse === browseRef.current) {
        setLoadError(cause instanceof Error ? cause.message : String(cause))
      }
    } finally {
      if (browse === browseRef.current) setLoading(false)
    }
  }, [])

  useEffect(() => {
    setPortalTarget(document.body)
    void navigateTo(initialPath || undefined)
  }, [initialPath, navigateTo])

  const handlePathSubmit = (event) => {
    event.preventDefault()
    const candidate = pathInput.trim()
    if (candidate) void navigateTo(candidate)
  }

  const closeCreateDialog = () => {
    if (creating) return
    setCreateOpen(false)
    setDirectoryName('')
    setCreateError(null)
  }

  const handleCreateDirectory = async () => {
    const name = directoryName.trim()
    if (!currentPath || !name || creating) return
    setCreating(true)
    setCreateError(null)
    try {
      const createdPath = await createDirectory(currentPath, name)
      setCreateOpen(false)
      setDirectoryName('')
      await navigateTo(createdPath)
    } catch (cause) {
      setCreateError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setCreating(false)
    }
  }

  const handleShowHiddenChange = (next) => {
    if (next === showHidden) return
    setShowHidden(next)
    showHiddenRef.current = next
    saveDirectoryPickerPrefs({ showHidden: next })
    void navigateTo(currentPath || initialPath || undefined, next)
  }

  const handleSortChange = (value) => {
    const next = value === 'modified' ? 'modified' : 'name'
    setSortBy(next)
    saveDirectoryPickerPrefs({ sort: next })
  }

  const sortedDirectories = useMemo(
    () => sortDirectoryEntries(directories, sortBy, locale),
    [directories, locale, sortBy],
  )
  const filterText = directoryFilterText(pathInput, currentPath)
  const visibleDirectories = useMemo(
    () => filterDirectoryEntries(sortedDirectories, filterText),
    [sortedDirectories, filterText],
  )

  const hasUncommittedPath = pathInput.trim() !== currentPath
  const canSelect = Boolean(currentPath) && !hasUncommittedPath && !busy && !loading
  const canNavigateUp = Boolean(parentDirectory) || isWindowsDriveRoot(currentPath)

  if (!portalTarget) return null

  return createPortal(
    <div
      className="fixed inset-0 z-[1000] flex items-center justify-center bg-black/40 p-2"
      role="dialog"
      aria-modal="true"
      aria-label={t('directoryPicker.selectDirectory')}
      onPointerDown={(event) => {
        backdropPressRef.current = event.target === event.currentTarget
      }}
      onClick={(event) => {
        const pressedBackdrop = backdropPressRef.current
        backdropPressRef.current = false
        if (pressedBackdrop && event.target === event.currentTarget && !busy) onCancel?.()
      }}
      onPointerCancel={() => {
        backdropPressRef.current = false
      }}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && !busy) onCancel?.()
      }}
    >
      <div className="relative flex h-[min(620px,calc(100dvh-16px))] w-[520px] max-w-[calc(100vw-16px)] flex-col overflow-hidden rounded-xl border border-border bg-card shadow-dialog">
        <div className="flex shrink-0 items-center justify-between border-b border-border px-4 py-3">
          <div className="min-w-0 flex-1">
            <div className="text-[15px] font-semibold text-foreground">
              {t('directoryPicker.selectDirectory')}
            </div>
          </div>
          <button
            type="button"
            onClick={onCancel}
            disabled={busy}
            title={t('common.close')}
            aria-label={t('common.close')}
            className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-default disabled:opacity-50"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <form
          onSubmit={handlePathSubmit}
          className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2.5"
        >
          <button
            type="button"
            onClick={() => void navigateTo(parentDirectory ?? undefined)}
            disabled={loading || !canNavigateUp}
            title={t('directoryPicker.goToParent')}
            aria-label={t('directoryPicker.goToParent')}
            className="grid h-9 w-9 shrink-0 place-items-center rounded-md border border-border bg-surface-1 text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-default disabled:opacity-45 max-sm:min-h-11 max-sm:min-w-11"
          >
            <ChevronUp className="h-4 w-4" />
          </button>
          <label htmlFor="directory-picker-path" className="sr-only">
            {t('directoryPicker.directoryPath')}
          </label>
          <input
            id="directory-picker-path"
            type="text"
            value={pathInput}
            placeholder={t('directoryPicker.pathPlaceholder')}
            autoFocus
            autoComplete="off"
            spellCheck={false}
            aria-invalid={Boolean(loadError || error)}
            onChange={(event) => {
              setPathInput(event.target.value)
              editRef.current += 1
              setLoadError(null)
            }}
            className="h-9 min-w-0 flex-1 rounded-md border border-input bg-background px-2.5 font-mono text-[12px] text-foreground outline-none transition-colors placeholder:text-muted-foreground/70 focus:border-primary focus:ring-2 focus:ring-primary/15"
          />
          <button
            type="submit"
            disabled={loading || !pathInput.trim()}
            title={t('directoryPicker.goToDirectory')}
            className="h-9 min-w-[58px] shrink-0 rounded-md border border-border bg-surface-1 px-3 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-default disabled:opacity-60 max-sm:min-h-11"
          >
            {t('directoryPicker.go')}
          </button>
        </form>

        {loadError || error ? (
          <div
            className="shrink-0 break-words border-b border-border bg-surface-1 px-3.5 py-2 text-[11px] leading-4 text-danger"
            role="alert"
          >
            {loadError || error}
          </div>
        ) : null}

        <div className="flex shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-1 border-b border-border bg-surface-1/60 px-3.5 py-1.5 text-[11px] text-muted-foreground">
          <div className="flex min-w-0 items-center gap-2">
            <button
              type="button"
              onClick={() => void navigateTo(homePath)}
              disabled={loading || !homePath || currentPath === homePath}
              title={t('directoryPicker.goToHome')}
              className="underline underline-offset-2 transition-colors hover:text-foreground disabled:cursor-default disabled:no-underline disabled:opacity-50"
            >
              {t('directoryPicker.homeDirectory')}
            </button>
            {!loading && drives === null ? (
              <>
                <span aria-hidden="true" className="text-muted-foreground/50">
                  ·
                </span>
                <span className="min-w-0 truncate" aria-live="polite">
                  {t('directoryPicker.folderCount', { count: visibleDirectories.length })}
                </span>
              </>
            ) : null}
          </div>
          <div className="flex shrink-0 items-center gap-3">
            <label className="flex items-center gap-1.5">
              <span>{t('directoryPicker.sortBy')}</span>
              <select
                value={sortBy}
                disabled={loading}
                onChange={(event) => handleSortChange(event.target.value)}
                title={t('directoryPicker.sortBy')}
                aria-label={t('directoryPicker.sortBy')}
                className="h-[22px] rounded border border-border bg-background px-1 text-[10.5px] text-muted-foreground disabled:cursor-default"
              >
                <option value="name">{t('directoryPicker.sortByName')}</option>
                <option value="modified">{t('directoryPicker.sortByModified')}</option>
              </select>
            </label>
            <label
              title={t('directoryPicker.showHiddenFolders')}
              className="flex cursor-pointer select-none items-center gap-1.5 rounded px-1 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground max-sm:min-h-11"
            >
              <input
                type="checkbox"
                checked={showHidden}
                disabled={loading}
                onChange={(event) => handleShowHiddenChange(event.target.checked)}
                className="h-3.5 w-3.5 accent-primary"
              />
              <span>{t('directoryPicker.showHiddenFolders')}</span>
            </label>
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-auto p-2.5">
          {loading ? (
            <div className="p-2 text-[11px] text-muted-foreground">
              {t('directoryPicker.loadingDirectories')}
            </div>
          ) : drives !== null ? (
            drives.length ? (
              drives.map((drive) => (
                <button
                  key={drive.path}
                  type="button"
                  onClick={() => void navigateTo(drive.path)}
                  title={drive.path}
                  className="flex min-h-[34px] w-full items-center gap-2 rounded-md px-2 py-1.5 text-left font-mono text-[11px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground max-sm:min-h-11"
                >
                  <HardDrive className="h-3.5 w-3.5 shrink-0" />
                  <span>{drive.name}</span>
                </button>
              ))
            ) : (
              <div className="p-2 text-[11px] text-muted-foreground">
                {t('directoryPicker.noDrives')}
              </div>
            )
          ) : visibleDirectories.length ? (
            visibleDirectories.map((entry) => {
              const modified = formatDirectoryModified(entry.modifiedMs, locale)
              const modifiedTitle = entry.modifiedMs
                ? new Date(entry.modifiedMs).toLocaleString(locale)
                : undefined
              return (
                <button
                  key={entry.path}
                  type="button"
                  onClick={() => void navigateTo(entry.path)}
                  title={entry.path}
                  className="flex min-h-[30px] w-full items-center gap-2 rounded-md px-2 py-1 text-left font-mono text-[11px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground max-sm:min-h-11"
                >
                  <Folder className="h-3.5 w-3.5 shrink-0" />
                  <span className="min-w-0 flex-1 truncate">{entry.name}</span>
                  {modified ? (
                    <span
                      title={
                        modifiedTitle
                          ? `${t('directoryPicker.lastModified')}: ${modifiedTitle}`
                          : undefined
                      }
                      className="shrink-0 text-[10px] tabular-nums text-muted-foreground/70"
                    >
                      {modified}
                    </span>
                  ) : null}
                </button>
              )
            })
          ) : (
            <div className="p-2 text-[11px] text-muted-foreground">
              {filterText
                ? t('directoryPicker.noMatchingFolders')
                : t('directoryPicker.noSubdirectories')}
            </div>
          )}
        </div>

        <div className="flex shrink-0 items-center justify-end gap-2.5 border-t border-border px-4 py-2.5 max-sm:flex-wrap max-sm:pb-[max(10px,env(safe-area-inset-bottom))]">
          <button
            type="button"
            onClick={() => {
              setCreateOpen(true)
              setCreateError(null)
            }}
            disabled={!canSelect}
            className="mr-auto h-8 rounded-md border border-border px-3 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-default disabled:opacity-60 max-sm:min-h-11"
          >
            {t('directoryPicker.newDirectory')}
          </button>
          <button
            type="button"
            onClick={onCancel}
            disabled={busy}
            className="h-8 rounded-md border border-border px-3 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-default max-sm:min-h-11"
          >
            {t('common.cancel')}
          </button>
          <button
            type="button"
            onClick={() => onSelect(currentPath)}
            disabled={!canSelect}
            title={
              hasUncommittedPath
                ? t('directoryPicker.openBeforeSelecting')
                : t('directoryPicker.selectCurrentDirectory')
            }
            className="h-8 rounded-md bg-primary px-3 text-[12px] font-semibold text-primary-foreground transition-colors hover:bg-primary/90 disabled:cursor-default disabled:opacity-60 max-sm:min-h-11"
          >
            {busy ? t('directoryPicker.checking') : t('directoryPicker.selectThisFolder')}
          </button>
        </div>

        {createOpen ? (
          <div
            className="absolute inset-0 z-10 flex items-center justify-center bg-black/35 p-3"
            onPointerDown={(event) => {
              createBackdropPressRef.current = event.target === event.currentTarget
            }}
            onClick={(event) => {
              const pressedBackdrop = createBackdropPressRef.current
              createBackdropPressRef.current = false
              if (pressedBackdrop && event.target === event.currentTarget) closeCreateDialog()
            }}
            onPointerCancel={() => {
              createBackdropPressRef.current = false
            }}
            onKeyDown={(event) => {
              event.stopPropagation()
              if (event.key === 'Escape') closeCreateDialog()
            }}
          >
            <form
              role="dialog"
              aria-modal="true"
              aria-label={t('directoryPicker.createDirectory')}
              onSubmit={(event) => {
                event.preventDefault()
                void handleCreateDirectory()
              }}
              className="w-full max-w-[400px] overflow-hidden rounded-xl border border-border bg-card shadow-dialog"
            >
              <div className="border-b border-border px-4 py-3 text-[15px] font-semibold text-foreground">
                {t('directoryPicker.createDirectory')}
              </div>
              <div className="px-4 py-3">
                <label
                  htmlFor="directory-picker-new-name"
                  className="mb-1.5 block text-[11px] text-muted-foreground"
                >
                  {t('directoryPicker.directoryName')}
                </label>
                <input
                  id="directory-picker-new-name"
                  value={directoryName}
                  autoFocus
                  autoComplete="off"
                  spellCheck={false}
                  placeholder={t('directoryPicker.directoryNamePlaceholder')}
                  onChange={(event) => {
                    setDirectoryName(event.target.value)
                    setCreateError(null)
                  }}
                  disabled={creating}
                  className="h-9 w-full rounded-md border border-input bg-background px-2.5 font-mono text-[12px] text-foreground outline-none focus:border-primary focus:ring-2 focus:ring-primary/15 disabled:opacity-60"
                />
                {createError ? (
                  <div className="mt-2 break-words text-[11px] leading-4 text-danger" role="alert">
                    {createError}
                  </div>
                ) : null}
                <div className="mt-3 flex gap-1.5">
                  <button
                    type="submit"
                    disabled={creating || !directoryName.trim()}
                    className="h-8 flex-1 rounded-md bg-primary px-3 text-[12px] font-semibold text-primary-foreground transition-colors hover:bg-primary/90 disabled:cursor-default disabled:opacity-65"
                  >
                    {creating ? t('directoryPicker.creating') : t('directoryPicker.create')}
                  </button>
                  <button
                    type="button"
                    onClick={closeCreateDialog}
                    disabled={creating}
                    className="h-8 flex-1 rounded-md border border-border px-3 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-default"
                  >
                    {t('common.cancel')}
                  </button>
                </div>
              </div>
            </form>
          </div>
        ) : null}
      </div>
    </div>,
    portalTarget,
  )
}
