import { useEffect, useMemo, useRef, useState } from 'react'
import { Plus, Search, X } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { ProviderIcon } from '../ProviderIcon'
import { inputCls } from './ui'

const RECOMMENDED = ['openai', 'anthropic', 'deepseek', 'openrouter', 'zai', 'groq']

export function AddProviderModal({ open, presets, onClose, onSelect }) {
  const { t } = useI18n()
  const [query, setQuery] = useState('')
  const inputRef = useRef(null)

  useEffect(() => {
    if (!open) return
    setQuery('')
    const timer = setTimeout(() => inputRef.current?.focus(), 30)
    return () => clearTimeout(timer)
  }, [open])

  const { recommended, rest } = useMemo(() => {
    const q = query.trim().toLowerCase()
    const filtered = presets.filter((preset) => (
      !q
      || (preset.name || '').toLowerCase().includes(q)
      || (preset.id || '').toLowerCase().includes(q)
      || (preset.base_url || '').toLowerCase().includes(q)
      || (preset.api || '').toLowerCase().includes(q)
    ))
    const rank = (preset) => {
      const index = RECOMMENDED.indexOf(preset.id)
      return index >= 0 ? index : Number.MAX_SAFE_INTEGER
    }
    const recommendedList = filtered.filter((preset) => RECOMMENDED.includes(preset.id)).sort((a, b) => rank(a) - rank(b))
    const restList = filtered
      .filter((preset) => !RECOMMENDED.includes(preset.id))
      .sort((a, b) => (a.name || a.id).localeCompare(b.name || b.id))
    return { recommended: recommendedList, rest: restList }
  }, [presets, query])

  if (!open) return null

  const totalModels = presets.reduce((sum, preset) => sum + (preset.models?.length || 0), 0)
  const q = query.trim().toLowerCase()
  const showCustom = !q
    || 'custom'.includes(q)
    || 'openai-compatible'.includes(q)
    || 'anthropic-compatible'.includes(q)
    || t('models.customProvider').toLowerCase().includes(q)

  const renderRow = (preset) => (
    <button
      key={preset.id}
      type="button"
      onClick={() => onSelect(preset)}
      className="flex w-full items-center gap-3 rounded-md border border-transparent px-2 py-2 text-left transition-colors hover:border-border hover:bg-surface-2"
    >
      <ProviderIcon id={preset.id} name={preset.name || preset.id} size={32} />
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1.5">
          <span className="truncate text-[12px] font-medium text-foreground">{preset.name || preset.id}</span>
          <span className="shrink-0 rounded bg-surface-2 px-1.5 py-0.5 text-[9px] text-muted-foreground">{preset.api}</span>
        </span>
        <span className="mt-0.5 block truncate text-[10px] text-muted-foreground">{preset.base_url}</span>
      </span>
      <span className="shrink-0 text-[10px] text-muted-foreground">
        {t('models.presetModelCount', { count: preset.models?.length || 0 })}
      </span>
    </button>
  )

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
      onClick={onClose}
      onKeyDown={(event) => {
        if (event.key === 'Escape') onClose()
      }}
    >
      <div
        className="flex h-[min(680px,calc(100vh-96px))] w-full max-w-[600px] flex-col overflow-hidden rounded-lg border border-border bg-background shadow-dialog"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-border px-4 py-3">
          <div>
            <h3 className="text-[13px] font-semibold">{t('models.addProviderTitle')}</h3>
            <p className="mt-0.5 text-[10px] text-muted-foreground">
              {t('models.presetHintWithCount', { providers: presets.length, models: totalModels })}
            </p>
          </div>
          <button type="button" onClick={onClose} className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-surface-2">
            <X className="h-3.5 w-3.5" />
          </button>
        </div>

        <div className="border-b border-border px-3 py-2">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2 top-1/2 h-3 w-3 -translate-y-1/2 text-muted-foreground" />
            <input
              ref={inputRef}
              className={`${inputCls} pl-7`}
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={t('models.searchProviders')}
            />
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-2 [scrollbar-gutter:stable]">
          {showCustom ? (
            <button
              type="button"
              onClick={() => onSelect(null)}
              className="mb-2 flex w-full items-center gap-3 rounded-md border border-dashed border-border px-2 py-2 text-left hover:bg-surface-2"
            >
              <span className="grid h-8 w-8 shrink-0 place-items-center rounded-md border border-dashed border-border text-muted-foreground">
                <Plus className="h-4 w-4" />
              </span>
              <span className="min-w-0 flex-1">
                <span className="block text-[12px] font-medium">{t('models.customProvider')}</span>
                <span className="block text-[10px] text-muted-foreground">{t('models.customProviderHint')}</span>
              </span>
            </button>
          ) : null}

          {recommended.length > 0 ? (
            <>
              <div className="px-2 pb-1 pt-1.5 text-[10px] font-semibold uppercase tracking-[0.06em] text-muted-foreground/80">
                {t('models.recommendedProviders')}
              </div>
              {recommended.map(renderRow)}
            </>
          ) : null}

          {rest.length > 0 ? (
            <>
              <div className="px-2 pb-1 pt-2.5 text-[10px] font-semibold uppercase tracking-[0.06em] text-muted-foreground/80">
                {t('models.allProviders')}
              </div>
              {rest.map(renderRow)}
            </>
          ) : null}

          {!showCustom && recommended.length === 0 && rest.length === 0 ? (
            <div className="px-2 py-8 text-center text-[12px] text-muted-foreground">{t('models.noMatches')}</div>
          ) : null}
        </div>
      </div>
    </div>
  )
}
