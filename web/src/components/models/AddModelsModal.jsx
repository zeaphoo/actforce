import { useEffect, useMemo, useRef, useState } from 'react'
import { Loader2, RefreshCw, Search, X } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { discoverModels, importModels, searchModelCatalog } from '../../lib/llm'
import { catalogModelToImport, formatTokens, normalizedUrl } from './helpers'
import { inputCls, primaryBtnCls, secondaryBtnCls, smallSecondaryBtnCls } from './ui'

export function AddModelsModal({ open, provider, presets, initialTab = 'catalog', onClose, onImported, onError }) {
  const { t } = useI18n()
  const [tab, setTab] = useState(initialTab)
  const [query, setQuery] = useState('')
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [entries, setEntries] = useState([])
  const [selected, setSelected] = useState([])
  const [importing, setImporting] = useState(false)
  const requestRef = useRef(0)
  const [discoverRefresh, setDiscoverRefresh] = useState(0)

  const preset = useMemo(() => {
    if (!provider) return null
    const url = normalizedUrl(provider.base_url)
    return presets.find((item) => normalizedUrl(item.base_url) === url)
      || presets.find((item) => (item.name || '').toLowerCase() === (provider.name || '').toLowerCase())
      || null
  }, [presets, provider])

  const existingIds = useMemo(
    () => new Set((provider?.models || []).map((model) => model.model_id)),
    [provider],
  )

  useEffect(() => {
    if (!open) return
    setTab(initialTab)
    setQuery('')
    setSelected([])
    setEntries([])
    setError('')
    setDiscoverRefresh(0)
  }, [open, initialTab, provider?.id])

  // Offline catalog search: debounced server-side search.
  useEffect(() => {
    if (!open || tab !== 'catalog' || !provider) return undefined
    const requestId = ++requestRef.current
    setLoading(true)
    setError('')
    const timer = setTimeout(() => {
      searchModelCatalog({
        q: query,
        provider: preset?.id || preset?.name || '',
        base_url: preset ? '' : provider.base_url,
        limit: 500,
      })
        .then((data) => {
          if (requestId !== requestRef.current) return
          setEntries((data?.entries || []).map((entry) => ({
            ...entry,
            key: entry.key || `${provider.id}:${entry.model_id}`,
          })))
          setSelected([])
        })
        .catch((err) => {
          if (requestId !== requestRef.current) return
          setEntries([])
          setError(err.message)
        })
        .finally(() => {
          if (requestId === requestRef.current) setLoading(false)
        })
    }, query ? 200 : 0)
    return () => {
      clearTimeout(timer)
      requestRef.current += 1
    }
  }, [open, tab, provider, preset, query])

  // Upstream discovery: only when the discover tab is active.
  useEffect(() => {
    if (!open || tab !== 'discover' || !provider) return undefined
    const requestId = ++requestRef.current
    setLoading(true)
    setError('')
    discoverModels(provider.id)
      .then((data) => {
        if (requestId !== requestRef.current) return
        setEntries((data?.models || []).map((model) => ({
          key: `${provider.id}:${model.model_id}`,
          provider_name: provider.name,
          ...model,
        })))
        setSelected([])
      })
      .catch((err) => {
        if (requestId !== requestRef.current) return
        setEntries([])
        setError(err.message)
      })
      .finally(() => {
        if (requestId === requestRef.current) setLoading(false)
      })
    return () => {
      requestRef.current += 1
    }
  }, [open, tab, provider, discoverRefresh])

  if (!open || !provider) return null

  const normalizedQuery = query.trim().toLowerCase()
  const shown = tab === 'discover' && normalizedQuery
    ? entries.filter((entry) => (
      (entry.name || '').toLowerCase().includes(normalizedQuery)
      || (entry.model_id || '').toLowerCase().includes(normalizedQuery)
    ))
    : entries
  const selectableKeys = shown.filter((entry) => !existingIds.has(entry.model_id)).map((entry) => entry.key)
  const allSelected = selectableKeys.length > 0 && selectableKeys.every((key) => selected.includes(key))
  const someSelected = !allSelected && selectableKeys.some((key) => selected.includes(key))

  const toggleAll = () => {
    if (allSelected) {
      const keys = new Set(selectableKeys)
      setSelected((current) => current.filter((key) => !keys.has(key)))
    } else {
      setSelected((current) => Array.from(new Set([...current, ...selectableKeys])))
    }
  }

  const switchTab = (next) => {
    if (next === tab) return
    setTab(next)
    setQuery('')
    setSelected([])
    setEntries([])
    setError('')
  }

  const submitImport = async () => {
    const existing = new Set((provider.models || []).map((model) => model.model_id))
    const items = entries
      .filter((entry) => selected.includes(entry.key) && !existing.has(entry.model_id))
      .map((entry) => catalogModelToImport(entry, provider, preset))
    if (items.length === 0) return
    setImporting(true)
    setError('')
    try {
      const result = await importModels(provider.id, items)
      setImporting(false)
      onImported(result?.added ?? items.length)
    } catch (err) {
      setImporting(false)
      setError(err.message)
      onError?.(err.message)
    }
  }

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
      onClick={() => { if (!importing) onClose() }}
      onKeyDown={(event) => { if (event.key === 'Escape' && !importing) onClose() }}
    >
      <div
        className="flex h-[min(700px,calc(100vh-96px))] w-full max-w-[720px] flex-col overflow-hidden rounded-lg border border-border bg-background shadow-dialog"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-border px-4 py-3">
          <div className="min-w-0">
            <h3 className="truncate text-[13px] font-semibold">{t('models.addModelsTitle', { provider: provider.name })}</h3>
            <p className="mt-0.5 text-[10px] text-muted-foreground">{t('models.addModelsHint')}</p>
          </div>
          <button
            type="button"
            onClick={onClose}
            disabled={importing}
            className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 disabled:opacity-50"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>

        <div className="flex items-center gap-1 border-b border-border px-3 py-2">
          {[
            ['catalog', t('models.offlineCatalog')],
            ['discover', t('models.upstreamDiscover')],
          ].map(([value, label]) => (
            <button
              key={value}
              type="button"
              disabled={importing}
              onClick={() => switchTab(value)}
              className={`h-7 rounded-md px-2.5 text-[11px] transition-colors ${
                tab === value
                  ? 'bg-surface-2 font-medium text-foreground'
                  : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground'
              }`}
            >
              {label}
            </button>
          ))}
          <span className="ml-auto text-[10px] text-muted-foreground">
            {tab === 'catalog' ? t('models.offlineCatalogHint') : t('models.upstreamDiscoverHint')}
          </span>
        </div>

        <div className="flex items-center gap-2 border-b border-border px-3 py-2">
          <div className="relative min-w-0 flex-1">
            <Search className="pointer-events-none absolute left-2 top-1/2 h-3 w-3 -translate-y-1/2 text-muted-foreground" />
            <input
              className={`${inputCls} pl-7`}
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={tab === 'catalog' ? t('models.catalogSearchPlaceholder') : t('models.filterModels', { count: entries.length })}
            />
          </div>
          {tab === 'discover' ? (
            <button
              type="button"
              onClick={() => setDiscoverRefresh((value) => value + 1)}
              disabled={loading || importing}
              className={smallSecondaryBtnCls}
              title={t('common.reload')}
            >
              <RefreshCw className={`h-3 w-3 ${loading ? 'animate-spin' : ''}`} />
            </button>
          ) : null}
          <label className="flex shrink-0 items-center gap-1.5 text-[10px] text-muted-foreground">
            <input
              type="checkbox"
              checked={allSelected}
              ref={(element) => { if (element) element.indeterminate = someSelected }}
              onChange={toggleAll}
              disabled={selectableKeys.length === 0 || importing}
            />
            {t('models.selectAll')}
          </label>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-2 [scrollbar-gutter:stable]">
          {loading ? (
            <div className="flex items-center gap-2 p-4 text-[12px] text-muted-foreground">
              <Loader2 className="h-4 w-4 animate-spin" /> {t('common.loading')}
            </div>
          ) : error ? (
            <div className="m-2 rounded-md border border-destructive/30 px-3 py-2 text-[11px] text-destructive">{error}</div>
          ) : shown.length === 0 ? (
            <div className="p-4 text-[12px] text-muted-foreground">{t('models.noMatches')}</div>
          ) : shown.map((entry) => {
            const added = existingIds.has(entry.model_id)
            return (
              <label
                key={entry.key}
                className={`flex items-center gap-2.5 rounded-md px-2 py-1.5 text-[12px] ${added ? 'opacity-50' : 'cursor-pointer hover:bg-surface-2'}`}
              >
                <input
                  type="checkbox"
                  disabled={added || importing}
                  checked={added || selected.includes(entry.key)}
                  onChange={() => setSelected((current) => (
                    current.includes(entry.key)
                      ? current.filter((key) => key !== entry.key)
                      : [...current, entry.key]
                  ))}
                />
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-1.5">
                    <span className="min-w-0 truncate font-medium text-foreground">{entry.name || entry.model_id}</span>
                    {entry.context_window ? (
                      <span className="shrink-0 rounded bg-surface-2 px-1 text-[9px] text-muted-foreground">
                        {formatTokens(entry.context_window)}
                      </span>
                    ) : null}
                    {entry.reasoning ? (
                      <span className="shrink-0 rounded bg-primary-soft px-1 text-[9px] text-primary-text">T</span>
                    ) : null}
                    {entry.input?.includes('image') ? (
                      <span className="shrink-0 rounded bg-surface-2 px-1 text-[9px] text-muted-foreground">IMG</span>
                    ) : null}
                  </span>
                  <code className="block truncate text-[10px] text-muted-foreground">
                    {entry.provider_name ? `${entry.provider_name} · ` : ''}{entry.model_id}
                  </code>
                </span>
                {added ? <span className="shrink-0 text-[10px] text-muted-foreground">{t('models.alreadyAdded')}</span> : null}
              </label>
            )
          })}
        </div>

        <div className="flex items-center justify-between gap-3 border-t border-border px-4 py-2.5">
          <span className="min-w-0 truncate text-[11px] text-muted-foreground">
            {t('models.selectedCount', { count: selected.length })}
          </span>
          <div className="flex shrink-0 items-center gap-2">
            <button type="button" onClick={onClose} disabled={importing} className={secondaryBtnCls}>
              {t('common.cancel')}
            </button>
            <button
              type="button"
              onClick={submitImport}
              disabled={importing || selected.length === 0}
              className={primaryBtnCls}
            >
              {importing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
              {importing
                ? t('models.importing')
                : t('models.importSelected', { count: selected.length })}
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}
