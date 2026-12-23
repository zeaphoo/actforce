import { ChevronDown, ChevronRight, Loader2, Plus, Search, Star } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { ProviderIcon } from '../ProviderIcon'
import { providerModelStats } from './helpers'

export function ModelSidebar({
  providers,
  loading,
  selection,
  expanded,
  onToggleExpanded,
  query,
  onQueryChange,
  onSelectProvider,
  onSelectModel,
  onAddModel,
  presetForProvider,
}) {
  const { t } = useI18n()
  const normalizedQuery = query.trim().toLowerCase()

  return (
    <aside className="flex min-h-0 min-w-0 flex-1 flex-col border-border md:border-r">
      <div className="flex h-10 shrink-0 items-center px-1">
        <span className="text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
          {t('models.providers')}
        </span>
      </div>

      <div className="shrink-0 px-1 pb-2">
        <div className="relative">
          <Search className="pointer-events-none absolute left-2 top-1/2 h-3 w-3 -translate-y-1/2 text-muted-foreground" />
          <input
            className="h-7 max-sm:min-h-11 w-full rounded-md border border-border bg-background pl-7 pr-2 text-[11px] text-foreground outline-none placeholder:text-muted-foreground/60 focus-visible:border-primary focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            aria-label={t('models.searchSidebar')}
            value={query}
            onChange={(e) => onQueryChange(e.target.value)}
            placeholder={t('models.searchSidebar')}
          />
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-1 pb-2">
        {loading ? (
          <div className="flex items-center gap-2 px-2 py-4 text-[12px] text-muted-foreground">
            <Loader2 className="h-3.5 w-3.5 animate-spin" /> {t('common.loading')}
          </div>
        ) : providers.length === 0 ? (
          <div className="px-2 py-8 text-center text-[12px] text-muted-foreground">{t('models.empty')}</div>
        ) : providers.map((provider) => {
          const providerMatches = !normalizedQuery
            || (provider.name || '').toLowerCase().includes(normalizedQuery)
            || (provider.id || '').toLowerCase().includes(normalizedQuery)
            || (provider.base_url || '').toLowerCase().includes(normalizedQuery)
          const models = (provider.models || []).filter((model) => (
            providerMatches
            || !normalizedQuery
            || (model.name || '').toLowerCase().includes(normalizedQuery)
            || (model.model_id || '').toLowerCase().includes(normalizedQuery)
          ))
          if (normalizedQuery && !providerMatches && models.length === 0) return null
          const isExpanded = expanded.has(provider.id) || Boolean(normalizedQuery && models.length > 0)
          const stats = providerModelStats(provider)
          const providerSelected = selection.providerId === provider.id && selection.type !== 'model' && selection.type !== 'new-model'
          const matchedPreset = presetForProvider?.(provider)

          return (
            <div key={provider.id} className="mb-1">
              <div className="flex items-center">
                <button
                  type="button"
                  onClick={() => onToggleExpanded(provider.id)}
                  className="grid h-8 w-5 max-sm:h-11 max-sm:w-8 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  title={isExpanded ? t('models.collapse') : t('models.expand')}
                  aria-label={isExpanded ? t('models.collapse') : t('models.expand')}
                  aria-expanded={isExpanded}
                >
                  {isExpanded ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
                </button>
                <button
                  type="button"
                  onClick={() => onSelectProvider(provider)}
                  className={`flex h-8 min-w-0 flex-1 items-center gap-2 rounded-md px-2 text-left text-[12px] transition-colors ${
                    providerSelected
                      ? 'bg-surface-2 font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground'
                  }`}
                >
                  <ProviderIcon id={matchedPreset?.id || provider.id} name={provider.name} size={16} />
                  <span className="min-w-0 flex-1 truncate">{provider.name}</span>
                  <span
                    className={`h-1.5 w-1.5 shrink-0 rounded-full ${provider.is_enabled ? 'bg-success' : 'bg-muted-foreground/40'}`}
                    title={provider.is_enabled ? t('models.enabled') : t('models.disabled')}
                  />
                  <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                    {stats.enabled}/{stats.total}
                  </span>
                </button>
              </div>

              {isExpanded ? (
                <>
                  {models.map((model) => {
                    const modelSelected = selection.type === 'model' && selection.modelId === model.id
                    return (
                      <button
                        key={model.id}
                        type="button"
                        onClick={() => onSelectModel(provider, model)}
                        className={`flex h-7 w-full items-center gap-1.5 rounded-md pl-7 pr-2 text-left text-[12px] transition-colors ${
                          modelSelected
                            ? 'bg-surface-2 font-medium text-foreground'
                            : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground'
                        }`}
                      >
                        <span
                          className={`h-1.5 w-1.5 shrink-0 rounded-full ${model.is_enabled ? 'bg-success' : 'bg-muted-foreground/30'}`}
                        />
                        <span className={`min-w-0 flex-1 truncate ${model.is_enabled ? '' : 'opacity-60 line-through'}`}>
                          {model.name || model.model_id}
                        </span>
                        {model.input?.includes('image') ? <span className="rounded bg-surface-2 px-1 text-[9px] text-muted-foreground">IMG</span> : null}
                        {model.reasoning ? <span className="rounded bg-primary-soft px-1 text-[9px] text-primary-text">T</span> : null}
                        {model.is_default ? <Star className="h-3 w-3 shrink-0 fill-current text-primary-text" /> : null}
                      </button>
                    )
                  })}
                  {normalizedQuery && models.length === 0 ? (
                    <div className="py-1 pl-7 pr-2 text-[10px] text-muted-foreground">{t('models.noMatches')}</div>
                  ) : null}
                  <button
                    type="button"
                    onClick={() => onAddModel(provider)}
                    className="flex h-7 w-full items-center gap-1 rounded-md pl-7 pr-2 text-left text-[11px] text-muted-foreground hover:bg-surface-2 hover:text-foreground"
                  >
                    <Plus className="h-3 w-3" /> {t('models.addModel')}
                  </button>
                </>
              ) : null}
            </div>
          )
        })}
      </div>

    </aside>
  )
}
