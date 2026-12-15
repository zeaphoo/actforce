import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useNavigate, useParams, useSearchParams } from 'react-router-dom'
import {
  ChevronDown, ChevronLeft, ChevronRight, Download, ExternalLink, Eye,
  File as FileIcon, FilePlus2, Folder, FolderPlus, Loader2, Pencil, Plus,
  RefreshCw, Search, Trash2, Upload, X,
} from 'lucide-react'
import { useFileService } from '@actforce/file-manager/hooks/useFileService'
import { apiFetch } from '@actforce/file-manager/lib/api'
import { formatSize } from '@actforce/file-manager/lib/utils'
import { useI18n } from '../lib/i18n'
import { toast } from '../components/Toast'
import { ConfirmDialog } from '../components/ConfirmDialog'
import { FileTree } from '../components/files/FileTree'
import { FilePreviewPane } from '../components/preview/FilePreviewPane'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '../components/ui/dropdown-menu'
import { SplitHandle, useSplitWidth } from '../components/ui/splitter'
import { Modal } from '../components/ui/modal'
import { Input } from '../components/ui/input'
import { Button } from '../components/ui/button'
import { cn } from '../lib/utils'

const BASE = '/api/disks/default'

function encodePath(path) {
  return path
    .split('/')
    .map((segment, index) => (index === 0 ? '' : encodeURIComponent(segment)))
    .join('/')
}

function joinPath(parent, name) {
  const base = parent === '/' ? '' : parent.replace(/\/+$/, '')
  return `${base}/${name}`.replace(/\/{2,}/g, '/')
}

function ExtIcon({ entry }) {
  if (entry.is_dir) return <Folder className="h-4 w-4 text-primary" />
  const ext = String(entry.name || '').split('.').pop()?.toLowerCase()
  if (ext === 'aupage' || String(entry.name).toLowerCase().endsWith('.aupage.json')) {
    return <FileIcon className="h-4 w-4 text-action-text" />
  }
  return <FileIcon className="h-4 w-4 text-muted-foreground" />
}

function typeLabel(entry, t) {
  if (entry.is_dir) return t('files.folder')
  if (String(entry.name || '').toLowerCase().endsWith('.aupage.json')) return 'AuPage'
  const ext = String(entry.name || '').split('.').pop()?.toLowerCase()
  if (!ext || ext === entry.name) return t('files.file')
  if (ext === 'aupage') return 'AuPage'
  if (ext === 'md') return 'Markdown'
  return ext.toUpperCase()
}

export default function FilesPage() {
  const { t, locale } = useI18n()
  const navigate = useNavigate()
  const formatDate = (timestamp) => {
    if (!timestamp) return '—'
    const date = new Date(timestamp * 1000)
    const now = new Date()
    const sameYear = date.getFullYear() === now.getFullYear()
    return new Intl.DateTimeFormat(locale, {
      month: 'short',
      day: 'numeric',
      ...(sameYear ? {} : { year: 'numeric' }),
    }).format(date)
  }
  const params = useParams()
  const [searchParams, setSearchParams] = useSearchParams()
  const splat = params['*'] || ''
  const path = '/' + splat.split('/').filter(Boolean).join('/')
  const previewPath = searchParams.get('preview') || ''

  const service = useFileService({ basePath: BASE })
  // Resizable columns; widths persist across reloads.
  const treeSplit = useSplitWidth('files.tree', { initial: 220, min: 180, max: 380 })
  const previewSplit = useSplitWidth('files.preview', { initial: 340, min: 280, max: 640, invert: true })
  const [query, setQuery] = useState('')
  const [dialog, setDialog] = useState(null)
  const [dialogValue, setDialogValue] = useState('')
  const [deleteEntry, setDeleteEntry] = useState(null)
  const [treeVersion, setTreeVersion] = useState(0)
  const [dragging, setDragging] = useState(false)
  const fileInputRef = useRef(null)
  const searchTimer = useRef(null)

  useEffect(() => {
    if (service.currentPath !== path) service.navigateTo(path)
  }, [path, service.currentPath]) // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (previewPath) {
      const entry = service.entries.find((item) => joinPath(path, item.name) === previewPath)
      if (!entry && !service.loading) {
        // Keep the URL; the pane can still render the file by URL.
      }
    }
  }, [previewPath, path, service.entries, service.loading])

  const entries = service.entries || []
  const previewEntry = useMemo(() => {
    if (!previewPath) return null
    const found = entries.find((item) => joinPath(path, item.name) === previewPath)
    if (found) return found
    const name = previewPath.split('/').pop() || previewPath
    return { name, is_dir: false }
  }, [entries, path, previewPath])


  const openDialog = (type, entry = null) => {
    setDialog({ type, entry })
    setDialogValue(type === 'rename' ? entry?.name || '' : '')
  }

  const submitDialog = async (event) => {
    event.preventDefault()
    const value = dialogValue.trim()
    if (!dialog || !value) return
    const current = path === '/' ? '' : path.replace(/\/+$/, '')
    try {
      if (dialog.type === 'folder') {
        await service.createDir(value)
        toast.success(t('files.createDone'))
      } else if (dialog.type === 'file') {
        await service.createFile(value)
        toast.success(t('files.createDone'))
      } else if (dialog.type === 'rename' && dialog.entry) {
        await service.moveEntry(`${current}/${dialog.entry.name}`, `${current}/${value}`)
        if (previewPath === `${current}/${dialog.entry.name}`) {
          setSearchParams((prev) => {
            const next = new URLSearchParams(prev)
            next.set('preview', `${current}/${value}`)
            return next
          }, { replace: true })
        }
        toast.success(t('files.renameDone'))
      }
      setDialog(null)
      setDialogValue('')
      service.listDir(path)
      setTreeVersion((v) => v + 1)
    } catch (error) {
      toast.error(error.message || t('files.operationFailed'))
    }
  }

  const confirmDelete = async () => {
    if (!deleteEntry) return
    const target = joinPath(path, deleteEntry.name)
    setDeleteEntry(null)
    try {
      await service.deleteEntry(target)
      toast.success(t('files.deleteDone'))
      if (previewPath === target) {
        setSearchParams((prev) => {
          const next = new URLSearchParams(prev)
          next.delete('preview')
          return next
        }, { replace: true })
      }
      service.listDir(path)
      setTreeVersion((v) => v + 1)
    } catch (error) {
      toast.error(error.message || t('files.operationFailed'))
    }
  }

  const uploadFiles = async (files) => {
    const list = Array.from(files || [])
    if (list.length === 0) return
    let success = 0
    for (const file of list) {
      toast.info(t('files.uploading', { name: file.name }))
      try {
        await apiFetch(`${BASE}${joinPath(path, file.name)}`, { method: 'PUT', body: file })
        success += 1
      } catch (error) {
        toast.error(t('files.uploadFailed', { name: file.name }))
      }
    }
    if (success > 0) {
      toast.success(t('files.uploadDone', { count: success }))
      service.listDir(path)
      setTreeVersion((v) => v + 1)
    }
  }

  const navigateTo = (nextPath) => {
    setQuery('')
    setSearchParams((prev) => {
      const next = new URLSearchParams(prev)
      next.delete('preview')
      return next
    }, { replace: true })
    navigate('/files' + encodePath(nextPath))
  }

  const openPreview = (entry) => {
    if (entry.is_dir) {
      navigateTo(joinPath(path, entry.name))
      return
    }
    setSearchParams((prev) => {
      const next = new URLSearchParams(prev)
      next.set('preview', joinPath(path, entry.name))
      return next
    }, { replace: true })
  }

  const closePreview = () => {
    setSearchParams((prev) => {
      const next = new URLSearchParams(prev)
      next.delete('preview')
      return next
    }, { replace: true })
  }

  const onSearchChange = (value) => {
    setQuery(value)
    if (searchTimer.current) clearTimeout(searchTimer.current)
    searchTimer.current = setTimeout(() => {
      if (value.trim()) service.search(value.trim())
      else service.listDir(path)
    }, 250)
  }

  const breadcrumbs = useMemo(() => {
    const parts = path.split('/').filter(Boolean)
    const items = [{ label: t('files.home'), path: '/' }]
    let current = ''
    for (const part of parts) {
      current += `/${part}`
      items.push({ label: part, path: current })
    }
    return items
  }, [path, t])

  const totalPages = service.totalPages || 1
  const page = service.page || 1

  return (
    <div className="flex h-full min-h-0 bg-background">
      <aside
        style={{ '--pane-w': `${treeSplit.width}px` }}
        className="hidden w-[var(--pane-w)] shrink-0 flex-col bg-surface-1 min-[900px]:flex"
      >
        <FileTree key={treeVersion} currentPath={path} onNavigate={navigateTo} />
      </aside>
      <SplitHandle
        className="hidden min-[900px]:block"
        dragging={treeSplit.dragging}
        onPointerDown={treeSplit.onPointerDown}
        onReset={treeSplit.reset}
      />

      <div
        className={cn(
          'relative flex min-w-0 flex-1 flex-col',
          dragging && 'bg-primary/5',
        )}
        onDragOver={(e) => {
          e.preventDefault()
          setDragging(true)
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={(e) => {
          e.preventDefault()
          setDragging(false)
          uploadFiles(e.dataTransfer.files)
        }}
      >
        <header className="flex h-pageheader shrink-0 items-center gap-2 px-4">
          <div className="flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto text-[12px] text-muted-foreground">
            {breadcrumbs.map((item, index) => {
              const isCurrent = index === breadcrumbs.length - 1
              return (
                <span key={item.path} className="flex min-w-0 items-center gap-1 whitespace-nowrap">
                  {index > 0 ? <ChevronRight className="h-3 w-3 shrink-0 text-muted-foreground/50" /> : null}
                  <button
                    type="button"
                    onClick={() => navigateTo(item.path)}
                    disabled={isCurrent}
                    className={cn(
                      'h-8 max-w-[220px] truncate rounded-md px-2',
                      isCurrent
                        ? 'font-medium text-foreground'
                        : 'hover:bg-surface-2 hover:text-foreground',
                    )}
                  >
                    {item.label}
                  </button>
                </span>
              )
            })}
            <span className="shrink-0 pl-1 text-[11px] tabular-nums text-muted-foreground/70">
              · {t('files.items', { count: service.total || entries.length })}
            </span>
          </div>

          <button
            type="button"
            onClick={() => service.listDir(path)}
            title={t('files.refresh')}
            aria-label={t('files.refresh')}
            className="grid h-8 w-8 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
          >
            <RefreshCw className={cn('h-3.5 w-3.5', service.loading && 'animate-spin')} />
          </button>

          <label className="hidden h-8 shrink-0 items-center gap-2 rounded-md border border-border bg-surface-1 px-2.5 text-[12px] text-muted-foreground transition-[border-color,box-shadow] focus-within:border-primary focus-within:ring-2 focus-within:ring-primary/10 md:flex">
            <Search className="h-3.5 w-3.5" />
            <input
              value={query}
              onChange={(e) => onSearchChange(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Escape') onSearchChange('')
              }}
              placeholder={t('files.searchPlaceholder')}
              className="w-40 bg-transparent text-[12px] text-foreground outline-none placeholder:text-muted-foreground/70"
            />
            {query ? (
              <button type="button" onClick={() => onSearchChange('')} aria-label={t('common.close')}>
                <X className="h-3.5 w-3.5" />
              </button>
            ) : null}
          </label>

          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <button
                type="button"
                className="flex h-8 shrink-0 items-center gap-1.5 rounded-md px-2.5 text-[13px] font-medium text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
              >
                <Plus className="h-3.5 w-3.5" />
                {t('files.new')}
                <ChevronDown className="h-3 w-3" />
              </button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-40">
              <DropdownMenuItem className="h-8 cursor-pointer" onSelect={() => openDialog('folder')}>
                <FolderPlus className="h-4 w-4 text-muted-foreground" />
                {t('files.newFolder')}
              </DropdownMenuItem>
              <DropdownMenuItem className="h-8 cursor-pointer" onSelect={() => openDialog('file')}>
                <FilePlus2 className="h-4 w-4 text-muted-foreground" />
                {t('files.newFile')}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>

          <input
            ref={fileInputRef}
            type="file"
            multiple
            className="hidden"
            onChange={(e) => {
              uploadFiles(e.target.files)
              e.target.value = ''
            }}
          />
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
            className="flex h-8 shrink-0 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-[13px] font-medium text-foreground transition-colors hover:border-border-strong hover:bg-surface-2"
          >
            <Upload className="h-3.5 w-3.5" />
            {t('files.upload')}
          </button>
        </header>

        <div className="relative min-h-0 flex-1 overflow-auto">
          {dragging ? (
            <div className="pointer-events-none absolute inset-4 z-10 grid place-items-center rounded-xl border border-dashed border-primary/50 bg-primary/5 text-[13px] font-medium text-primary-text">
              {t('files.dropHint')}
            </div>
          ) : null}

            <table className="w-full border-collapse text-[13px]">
              <thead>
                <tr className="sticky top-0 z-[1] bg-background/85 backdrop-blur">
                  <th className="h-9 px-3 text-left text-[11px] font-medium uppercase tracking-[0.04em] text-muted-foreground/80">
                    {t('files.name')}
                  </th>
                  <th className="hidden h-9 w-[90px] px-3 text-right text-[11px] font-medium uppercase tracking-[0.04em] text-muted-foreground/80 sm:table-cell">
                    {t('files.size')}
                  </th>
                  <th className="hidden h-9 w-[120px] px-3 text-right text-[11px] font-medium uppercase tracking-[0.04em] text-muted-foreground/80 md:table-cell">
                    {t('files.modified')}
                  </th>
                  <th className="hidden h-9 w-[90px] px-3 text-left text-[11px] font-medium uppercase tracking-[0.04em] text-muted-foreground/80 lg:table-cell">
                    {t('files.type')}
                  </th>
                  <th className="h-9 w-[110px] px-3 text-right text-[11px] font-semibold tracking-[0.02em] text-muted-foreground">
                    {totalPages > 1 ? (
                      <span className="flex items-center justify-end gap-0.5 normal-case">
                        <button
                          type="button"
                          disabled={page <= 1}
                          onClick={() => service.setPage(page - 1)}
                          className="grid h-5 w-5 place-items-center rounded-sm hover:bg-surface-2 disabled:opacity-40"
                          aria-label={t('common.previous')}
                        >
                          <ChevronLeft className="h-3.5 w-3.5" />
                        </button>
                        <span className="tabular-nums">{page}/{totalPages}</span>
                        <button
                          type="button"
                          disabled={page >= totalPages}
                          onClick={() => service.setPage(page + 1)}
                          className="grid h-5 w-5 place-items-center rounded-sm hover:bg-surface-2 disabled:opacity-40"
                          aria-label={t('common.next')}
                        >
                          <ChevronRight className="h-3.5 w-3.5" />
                        </button>
                      </span>
                    ) : null}
                  </th>
                </tr>
              </thead>
              <tbody>
                {service.loading && entries.length === 0 ? (
                  <tr>
                    <td colSpan={5} className="h-24 text-center text-xs text-muted-foreground">
                      <Loader2 className="mx-auto mb-2 h-4 w-4 animate-spin" />
                      {t('files.loading')}
                    </td>
                  </tr>
                ) : null}
                {!service.loading && service.error ? (
                  <tr>
                    <td colSpan={5} className="h-24 text-center text-xs text-destructive">
                      {service.error || t('files.error')}
                    </td>
                  </tr>
                ) : null}
                {entries.map((entry) => {
                  const entryPath = joinPath(path, entry.name)
                  const selected = previewPath === entryPath
                  return (
                    <tr
                      key={entry.name}
                      onClick={() => (entry.is_dir ? navigateTo(entryPath) : openPreview(entry))}
                      className={cn(
                        'group cursor-default hover:bg-surface-2',
                        selected && 'bg-surface-2',
                      )}
                    >
                      <td className="h-9 px-3">
                        <div className="flex min-w-0 items-center gap-2">
                          <ExtIcon entry={entry} />
                          <span className={cn('truncate', entry.is_dir && 'font-medium')}>{entry.name}</span>
                        </div>
                      </td>
                      <td className="hidden h-9 px-3 text-right tabular-nums text-muted-foreground sm:table-cell">
                        {entry.is_dir ? '—' : formatSize(entry.size)}
                      </td>
                      <td className="hidden h-9 px-3 text-right tabular-nums text-muted-foreground md:table-cell">
                        {entry.modified ? formatDate(entry.modified) : '—'}
                      </td>
                      <td className="hidden h-9 px-3 text-muted-foreground lg:table-cell">{typeLabel(entry, t)}</td>
                      <td className="h-9 px-3">
                        <div className={cn(
                          'flex items-center justify-end gap-0.5 transition-opacity',
                          selected
                            ? 'opacity-100'
                            : 'opacity-100 min-[900px]:opacity-0 min-[900px]:group-hover:opacity-100 min-[900px]:focus-within:opacity-100',
                        )}>
                          {!entry.is_dir ? (
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation()
                                openPreview(entry)
                              }}
                              title={t('files.preview')}
                              aria-label={t('files.preview')}
                              className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                            >
                              <Eye className="h-3.5 w-3.5" />
                            </button>
                          ) : null}
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation()
                              window.open(service.getDownloadUrl(entryPath), '_blank')
                            }}
                            title={t('files.download')}
                            aria-label={t('files.download')}
                            className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                          >
                            <Download className="h-3.5 w-3.5" />
                          </button>
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation()
                              openDialog('rename', entry)
                            }}
                            title={t('files.rename')}
                            aria-label={t('files.rename')}
                            className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                          >
                            <Pencil className="h-3.5 w-3.5" />
                          </button>
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation()
                              setDeleteEntry(entry)
                            }}
                            title={t('files.delete')}
                            aria-label={t('files.delete')}
                            className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        </div>
                      </td>
                    </tr>
                  )
                })}
              </tbody>
            </table>

            {!service.loading && !service.error && entries.length === 0 ? (
              <div className="pointer-events-none absolute inset-x-0 bottom-0 top-9 grid place-items-center">
                <div className="text-center">
                  <Folder className="mx-auto mb-2 h-7 w-7 text-muted-foreground/40" />
                  <div className="text-[13px] text-muted-foreground">{t('files.empty')}</div>
                  <div className="mt-1 text-[11px] text-muted-foreground/70">{t('files.emptyHint')}</div>
                </div>
              </div>
            ) : null}
          </div>
        </div>

        {previewEntry ? (
          <>
          <div className="fixed inset-0 z-30 bg-black/30 min-[1200px]:hidden" onClick={closePreview} />
          <SplitHandle
            className="hidden min-[1200px]:block"
            dragging={previewSplit.dragging}
            onPointerDown={previewSplit.onPointerDown}
            onReset={previewSplit.reset}
          />
          <aside
            style={{ '--pane-w': `${previewSplit.width}px` }}
            className="fixed inset-y-0 right-0 z-40 flex w-[min(400px,100%)] flex-col bg-surface-1 min-[1200px]:static min-[1200px]:z-auto min-[1200px]:w-[var(--pane-w)]"
          >
            <div className="flex h-pageheader shrink-0 items-center gap-2 px-4">
              <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground/90" title={previewEntry.name}>
                {previewEntry.name}
              </span>
              <a
                href={service.getDownloadUrl(previewPath)}
                download={previewEntry.name}
                title={t('files.download')}
                aria-label={t('files.download')}
                className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
              >
                <Download className="h-4 w-4" />
              </a>
              <a
                href={service.getPreviewUrl(previewPath)}
                target="_blank"
                rel="noopener noreferrer"
                title={t('files.openInNew')}
                aria-label={t('files.openInNew')}
                className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
              >
                <ExternalLink className="h-4 w-4" />
              </a>
              <button
                type="button"
                onClick={closePreview}
                title={t('common.close')}
                aria-label={t('common.close')}
                className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="min-h-0 flex-1 overflow-auto">
              <FilePreviewPane
                name={previewEntry.name}
                url={service.getPreviewUrl(previewPath)}
                mime={previewEntry.content_type}
                compact
              />
            </div>
            <div className="flex shrink-0 items-center justify-between px-3 py-2 text-[11px] text-muted-foreground">
              <span className="truncate">{typeLabel(previewEntry, t)}</span>
              <span className="tabular-nums">
                {previewEntry.is_dir ? '' : formatSize(previewEntry.size)}
              </span>
            </div>
          </aside>
          </>
        ) : null}

      <Modal
        open={Boolean(dialog)}
        onClose={() => setDialog(null)}
        title={
          dialog?.type === 'rename'
            ? t('files.renameTitle')
            : dialog?.type === 'file'
              ? t('files.newFileTitle')
              : t('files.newFolderTitle')
        }
        footer={
          <>
            <Button variant="ghost" size="sm" onClick={() => setDialog(null)}>
              {t('common.cancel')}
            </Button>
            <Button size="sm" onClick={submitDialog} disabled={!dialogValue.trim()}>
              {dialog?.type === 'rename' ? t('common.rename') : t('common.create')}
            </Button>
          </>
        }
      >
        <form onSubmit={submitDialog}>
          <Input
            autoFocus
            value={dialogValue}
            onChange={(e) => setDialogValue(e.target.value)}
            placeholder={
              dialog?.type === 'rename'
                ? t('files.renamePlaceholder')
                : dialog?.type === 'file'
                  ? t('files.newFilePlaceholder')
                  : t('files.newFolderPlaceholder')
            }
          />
        </form>
      </Modal>

      <ConfirmDialog
        isOpen={Boolean(deleteEntry)}
        onClose={() => setDeleteEntry(null)}
        onConfirm={confirmDelete}
        title={t('files.deleteTitle', { type: deleteEntry?.is_dir ? t('files.folder') : t('files.file') })}
        message={t('files.deleteMessage', { name: deleteEntry?.name || '' })}
        confirmText={t('common.delete')}
        cancelText={t('common.cancel')}
      />
    </div>
  )
}
