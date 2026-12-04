import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { ChevronRight, Folder, FolderOpen, Home, Loader2 } from 'lucide-react'
import { apiJson } from '@actforce/file-manager/lib/api'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'

const BASE = '/api/disks/default'

function joinPath(parent, name) {
  const base = parent === '/' ? '' : parent.replace(/\/+$/, '')
  return `${base}/${name}`.replace(/\/{2,}/g, '/')
}

function parentPaths(path) {
  const parts = String(path || '/').split('/').filter(Boolean)
  const out = []
  let current = ''
  for (const part of parts) {
    current += `/${part}`
    out.push(current)
  }
  return out
}

export function FileTree({ currentPath = '/', onNavigate }) {
  const { t } = useI18n()
  const [children, setChildren] = useState({})
  const [expanded, setExpanded] = useState(() => new Set(['/']))
  const [loading, setLoading] = useState(() => new Set())
  const [error, setError] = useState('')
  // Tracks in-flight and already-attempted listings. Without these, a failed
  // listing leaves `children[path]` empty while `loading` clears, which makes
  // the auto-expand effect fire again on every render — an unbounded request
  // loop that hammers the server and freezes the UI.
  const inflight = useRef(new Set())
  const attempted = useRef(new Set())

  const load = useCallback(async (path) => {
    if (inflight.current.has(path)) return
    inflight.current.add(path)
    setLoading((prev) => new Set(prev).add(path))
    setError('')
    try {
      const params = new URLSearchParams({
        json: 'true',
        sort: 'name',
        order: 'asc',
        limit: '500',
      })
      const data = await apiJson(`${BASE}${path}?${params.toString()}`)
      const dirs = (data.entries || []).filter((entry) => entry.is_dir)
      dirs.sort((a, b) => String(a.name).localeCompare(String(b.name)))
      setChildren((prev) => ({ ...prev, [path]: dirs }))
    } catch (e) {
      setError(e.message)
    } finally {
      inflight.current.delete(path)
      setLoading((prev) => {
        const next = new Set(prev)
        next.delete(path)
        return next
      })
    }
  }, [])

  useEffect(() => {
    load('/')
  }, [load])

  useEffect(() => {
    if (!currentPath || currentPath === '/') return
    const parents = parentPaths(currentPath)
    setExpanded((prev) => {
      const next = new Set(prev)
      next.add('/')
      for (const path of parents) next.add(path)
      return next
    })
    for (const path of parents) {
      if (children[path] || attempted.current.has(path)) continue
      attempted.current.add(path)
      load(path)
    }
  }, [currentPath, children, load])

  const toggle = (path) => {
    setExpanded((prev) => {
      const next = new Set(prev)
      if (next.has(path)) next.delete(path)
      else next.add(path)
      return next
    })
    // Expanding is the user's explicit retry: allow a previously failed
    // listing to be attempted again, but only on demand.
    if (!children[path] && !inflight.current.has(path)) load(path)
  }

  const isExpanded = (path) => expanded.has(path)

  const rows = useMemo(() => {
    const out = []
    const walk = (path, depth) => {
      out.push({ path, depth, isRoot: path === '/' })
      if (!isExpanded(path)) return
      const dirs = children[path] || []
      for (const dir of dirs) {
        const childPath = joinPath(path, dir.name)
        walk(childPath, depth + 1)
      }
    }
    walk('/', 0)
    return out
  }, [children, expanded])

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-pageheader shrink-0 items-center justify-between px-3 text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
        <span>{t('files.tree')}</span>
        {loading.size > 0 ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
      </div>
      <div className="min-h-0 flex-1 overflow-auto pb-2">
        {rows.map(({ path, depth, isRoot }) => {
          const dirs = children[path]
          const expandedNow = isExpanded(path)
          const selected = currentPath === path || (path !== '/' && currentPath.startsWith(path + '/'))
          return (
            <div
              key={path}
              className={cn(
                'group flex h-7 items-center gap-1 rounded-sm pr-2 text-[13px]',
                selected && path === currentPath
                  ? 'bg-primary-soft font-medium text-foreground'
                  : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
              )}
              style={{ paddingLeft: 4 + depth * 12 }}
            >
              {isRoot ? (
                <span className="grid h-5 w-5 place-items-center">
                  <Home className="h-3.5 w-3.5" />
                </span>
              ) : (
                <button
                  type="button"
                  onClick={() => toggle(path)}
                  aria-label={expandedNow ? t('files.collapseTree') : t('files.expandTree')}
                  className="grid h-5 w-5 place-items-center rounded-sm hover:bg-surface-2"
                >
                  {loading.has(path) ? (
                    <Loader2 className="h-3 w-3 animate-spin" />
                  ) : (
                    <ChevronRight className={cn('h-3.5 w-3.5 transition-transform', expandedNow && 'rotate-90')} />
                  )}
                </button>
              )}
              <button
                type="button"
                onClick={() => onNavigate?.(path)}
                className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                title={isRoot ? t('files.home') : path}
              >
                {expandedNow && dirs && dirs.length > 0 ? (
                  <FolderOpen className="h-3.5 w-3.5 shrink-0 text-primary" />
                ) : (
                  <Folder className="h-3.5 w-3.5 shrink-0 text-primary" />
                )}
                <span className="truncate">{isRoot ? t('files.home') : path.split('/').pop()}</span>
              </button>
            </div>
          )
        })}
        {error ? <div className="px-3 py-2 text-[11px] text-destructive">{error}</div> : null}
      </div>
    </div>
  )
}
