import { useEffect, useMemo, useState } from 'react'
import { Activity, Check, ChevronDown, Wrench, X } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'
import { getAgentSystemPrompt, getAgentTools } from '../../lib/api'
import { getBackendCapabilities } from '../../lib/agent/types.js'
import {
  formatCacheHitRate,
  formatContextUsage,
  formatCost,
  formatDurationMs,
  formatTokenCount,
  contextUsageTone,
  normalizeContextUsage,
  canonicalToolPreset,
  normalizeToolsResponse,
} from '../../lib/agent/vitals.js'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '../ui/dropdown-menu'

const TOOL_PRESETS = ['all', 'readonly', 'none']

function presetLabel(t, preset) {
  const normalized = canonicalToolPreset(preset)
  const key = `chat.tools.preset.${normalized}`
  const translated = t(key)
  return translated === key ? normalized : translated
}


export function ContextUsageMeter({ contextUsage, className = '', showBar = true }) {
  const { t } = useI18n()
  const usage = normalizeContextUsage(contextUsage)
  if (!usage) return null
  const tone = contextUsageTone(usage.percent)
  const percent = Math.min(100, Math.max(0, usage.percent ?? 0))
  const toneText = tone === 'danger'
    ? 'text-danger'
    : tone === 'warning'
      ? 'text-warning'
      : 'text-muted-foreground'
  const toneBar = tone === 'danger'
    ? 'bg-danger'
    : tone === 'warning'
      ? 'bg-warning'
      : 'bg-primary'
  return (
    <div
      className={cn(
        'flex items-center gap-1.5 whitespace-nowrap text-[11px] leading-none tabular-nums',
        toneText,
        className,
      )}
      title={t('chat.context.usageTitle', {
        percent: usage.percent === null ? '?' : usage.percent.toFixed(1),
        tokens: formatTokenCount(usage.tokens),
        window: formatTokenCount(usage.contextWindow),
      })}
    >
      {showBar ? (
        <span className="h-1.5 w-10 overflow-hidden rounded-full bg-surface-2" aria-hidden="true">
          <span
            className={cn('block h-full rounded-full transition-[width]', toneBar)}
            style={{ width: `${percent}%` }}
          />
        </span>
      ) : null}
      <span>{formatContextUsage(usage)}</span>
    </div>
  )
}

export function ToolPresetPicker({
  preset,
  activeTools = [],
  disabled = false,
  running = false,
  onChange,
}) {
  const { t } = useI18n()
  const current = canonicalToolPreset(preset)
  const activeCount = activeTools.length
  const visibleActive = activeTools.slice(0, 12)
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          disabled={disabled || running}
          title={t('chat.tools.changeTitle', {
            preset: presetLabel(t, current),
            count: activeCount,
          })}
          className="flex h-7 max-w-[220px] items-center gap-1.5 rounded-md border border-transparent bg-transparent px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:border-border hover:bg-surface-2 hover:text-foreground focus-visible:border-border focus-visible:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50"
        >
          <Wrench className="h-3 w-3 shrink-0" />
          <span className="truncate">{presetLabel(t, current)}</span>
          <span className="rounded bg-surface-2 px-1 text-[10px] tabular-nums text-muted-foreground">
            {activeCount}
          </span>
          <ChevronDown className="h-2.5 w-2.5 shrink-0" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-[260px]">
        <DropdownMenuLabel>{t('chat.tools.label')}</DropdownMenuLabel>
        {TOOL_PRESETS.map((value) => (
          <DropdownMenuItem
            key={value}
            onSelect={() => onChange?.(value)}
            className="text-[13px]"
          >
            <span className="min-w-0 flex-1 truncate">{presetLabel(t, value)}</span>
            {value === current ? <Check className="h-3.5 w-3.5" /> : null}
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        <div className="px-2.5 py-1.5 text-[11px] leading-5 text-muted-foreground">
          <div>{t('chat.tools.activeCount', { count: activeCount })}</div>
          {visibleActive.length > 0 ? (
            <div className="mt-1 flex flex-wrap gap-1">
              {visibleActive.map((name) => (
                <code
                  key={name}
                  className="rounded bg-surface-2 px-1 py-0.5 text-[10px] text-foreground"
                >
                  {name}
                </code>
              ))}
              {activeTools.length > visibleActive.length ? (
                <span className="text-[10px]">
                  {t('chat.tools.moreActive', { count: activeTools.length - visibleActive.length })}
                </span>
              ) : null}
            </div>
          ) : null}
        </div>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function StatRow({ label, value }) {
  return (
    <div className="flex items-baseline justify-between gap-4 border-b border-border/50 py-1.5 last:border-b-0">
      <span className="shrink-0 text-[12px] text-muted-foreground">{label}</span>
      <span className="min-w-0 break-words text-right text-[12px] font-medium tabular-nums text-foreground">
        {value}
      </span>
    </div>
  )
}

function StatSection({ title, children }) {
  return (
    <section className="min-w-0 rounded-lg border border-border bg-surface-1/40 p-3">
      <h4 className="mb-1.5 text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
        {title}
      </h4>
      <div>{children}</div>
    </section>
  )
}

export function SessionVitalsDialog({
  open,
  onClose,
  thread,
  sessionId,
  contextUsage,
  stats,
}) {
  const { t } = useI18n()
  const [tab, setTab] = useState('overview')
  const [promptState, setPromptState] = useState({ loading: false, error: '', data: null })
  const [toolsState, setToolsState] = useState({ loading: false, error: '', data: null })
  const currentBackend = thread?.backend || 'quickpi'
  const backendCapabilities = getBackendCapabilities(currentBackend)
  const toolCatalogSupported = Boolean(backendCapabilities.toolCatalog)

  useEffect(() => {
    if (!open) return undefined
    setTab('overview')
    const onKeyDown = (event) => {
      if (event.key === 'Escape') onClose?.()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [open, onClose])

  useEffect(() => {
    if (!open || !sessionId) return undefined
    let cancelled = false
    setPromptState({ loading: true, error: '', data: null })
    if (!toolCatalogSupported) {
      setToolsState({ loading: false, error: '', data: null })
    } else {
      setToolsState({ loading: true, error: '', data: null })
      getAgentTools(sessionId)
        .then((response) => {
          if (cancelled) return
          setToolsState({
            loading: false,
            error: '',
            data: normalizeToolsResponse(response?.data ?? response),
          })
        })
        .catch((error) => {
          if (cancelled) return
          setToolsState({
            loading: false,
            error: error?.message || t('chat.vitals.toolsFailed'),
            data: null,
          })
        })
    }
    getAgentSystemPrompt(sessionId)
      .then((data) => {
        if (cancelled) return
        setPromptState({ loading: false, error: '', data: data || null })
      })
      .catch((error) => {
        if (cancelled) return
        setPromptState({
          loading: false,
          error: error?.message || t('chat.vitals.promptLoadFailed'),
          data: null,
        })
      })
    return () => {
      cancelled = true
    }
  }, [open, sessionId, t, toolCatalogSupported])

  useEffect(() => {
    if (!toolCatalogSupported && tab === 'tools') setTab('overview')
  }, [tab, toolCatalogSupported])

  const usage = useMemo(
    () => normalizeContextUsage(contextUsage ?? thread?.contextUsage),
    [contextUsage, thread?.contextUsage],
  )
  const tokenStats = stats && typeof stats === 'object' && stats.tokens ? stats.tokens : {}
  const toolData = toolsState.data
  const promptData = promptState.data
  const contextFiles = Array.isArray(promptData?.contextFiles) ? promptData.contextFiles : []
  const activeDuration = formatDurationMs(stats?.totalActiveMs ?? stats?.activeMs)
  const cacheRate = formatCacheHitRate(tokenStats)

  if (!open) return null

  const tabButton = (value, label) => (
    <button
      type="button"
      key={value}
      onClick={() => setTab(value)}
      className={cn(
        'h-7 rounded-md px-2.5 text-[12px] transition-colors',
        tab === value
          ? 'bg-surface-2 text-foreground'
          : 'text-muted-foreground hover:bg-surface-2/70 hover:text-foreground',
      )}
    >
      {label}
    </button>
  )

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-3"
      role="dialog"
      aria-modal="true"
      aria-label={t('chat.vitals.title')}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose?.()
      }}
    >
      <div className="flex h-[min(680px,calc(100vh-2rem))] w-full max-w-[820px] flex-col overflow-hidden rounded-xl border border-border bg-background shadow-dialog">
        <div className="flex h-12 shrink-0 items-center gap-2 border-b border-border px-3">
          <Activity className="h-4 w-4 text-muted-foreground" />
          <h3 className="min-w-0 flex-1 truncate text-[13px] font-semibold">
            {t('chat.vitals.title')}
          </h3>
          <div className="flex items-center gap-1">
            {tabButton('overview', t('chat.vitals.overview'))}
            {tabButton('prompt', t('chat.vitals.systemPrompt'))}
            {toolCatalogSupported ? tabButton('tools', t('chat.vitals.tools')) : null}
          </div>
          <button
            type="button"
            onClick={onClose}
            title={t('common.close')}
            aria-label={t('common.close')}
            className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          {tab === 'overview' ? (
            <div className="grid gap-3 md:grid-cols-2">
              <StatSection title={t('chat.vitals.session')}>
                <StatRow label={t('chat.vitals.sessionName')} value={thread?.title || t('chat.untitled')} />
                {activeDuration ? (
                  <StatRow label={t('chat.vitals.activeTime')} value={activeDuration} />
                ) : null}
              </StatSection>

              <StatSection title={t('chat.vitals.context')}>
                <div className="py-1.5">
                  <div className="mb-1 flex items-center justify-between text-[12px]">
                    <span className="text-muted-foreground">{t('chat.context.usage')}</span>
                    <span className="tabular-nums text-foreground">
                      {usage ? formatContextUsage(usage) : '—'}
                    </span>
                  </div>
                  <div className="h-2 overflow-hidden rounded-full bg-surface-2">
                    <div
                      className={cn(
                        'h-full rounded-full transition-[width]',
                        contextUsageTone(usage?.percent) === 'danger'
                          ? 'bg-danger'
                          : contextUsageTone(usage?.percent) === 'warning'
                            ? 'bg-warning'
                            : 'bg-primary',
                      )}
                      style={{ width: `${Math.min(100, Math.max(0, usage?.percent ?? 0))}%` }}
                    />
                  </div>
                  {usage ? (
                    <div className="mt-1 text-[11px] text-muted-foreground tabular-nums">
                      {t('chat.vitals.contextTokens', {
                        tokens: usage.tokens.toLocaleString(),
                        window: usage.contextWindow.toLocaleString(),
                      })}
                    </div>
                  ) : null}
                </div>
                <StatRow label={t('chat.vitals.cacheHitRate')} value={cacheRate} />
              </StatSection>

              <StatSection title={t('chat.vitals.messages')}>
                <StatRow label={t('chat.vitals.userMessages')} value={(stats?.userMessages ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.assistantMessages')} value={(stats?.assistantMessages ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.toolCalls')} value={(stats?.toolCalls ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.toolResults')} value={(stats?.toolResults ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.totalMessages')} value={(stats?.totalMessages ?? 0).toLocaleString()} />
              </StatSection>

              <StatSection title={t('chat.vitals.tokens')}>
                <StatRow label={t('chat.vitals.inputTokens')} value={(tokenStats.input ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.outputTokens')} value={(tokenStats.output ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.cacheRead')} value={(tokenStats.cacheRead ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.cacheWrite')} value={(tokenStats.cacheWrite ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.totalTokens')} value={(tokenStats.total ?? 0).toLocaleString()} />
                <StatRow label={t('chat.vitals.cost')} value={formatCost(stats?.cost)} />
              </StatSection>
            </div>
          ) : null}

          {tab === 'prompt' ? (
            <div className="space-y-3">
              <section className="rounded-lg border border-border bg-surface-1/40 p-3">
                <h4 className="mb-2 text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
                  {t('chat.vitals.contextFiles')}
                </h4>
                {contextFiles.length > 0 ? (
                  <ul className="space-y-1">
                    {contextFiles.map((file, index) => (
                      <li
                        key={`${file?.path || 'file'}:${index}`}
                        className="flex items-center justify-between gap-3 text-[12px]"
                      >
                        <code className="min-w-0 break-all text-foreground">{file?.path || ''}</code>
                        <span className="shrink-0 text-[11px] text-muted-foreground tabular-nums">
                          {file?.truncated ? `${t('chat.vitals.fileTruncated')} · ` : ''}
                          {t('chat.vitals.fileChars', { count: file?.chars ?? file?.bytes ?? 0 })}
                        </span>
                      </li>
                    ))}
                  </ul>
                ) : (
                  <div className="text-[12px] text-muted-foreground">
                    {t('chat.vitals.noContextFiles')}
                  </div>
                )}
              </section>
              <section className="rounded-lg border border-border bg-surface-1/40 p-3">
                <h4 className="mb-2 text-[11px] font-semibold uppercase tracking-[0.06em] text-muted-foreground">
                  {t('chat.vitals.systemPrompt')}
                </h4>
                {promptState.loading ? (
                  <div className="text-[12px] text-muted-foreground">{t('chat.vitals.promptLoading')}</div>
                ) : promptState.error ? (
                  <div className="text-[12px] text-destructive">{promptState.error}</div>
                ) : promptData?.systemPrompt ? (
                  <pre className="max-h-[48vh] overflow-auto whitespace-pre-wrap break-words rounded-md border border-border bg-background p-3 font-mono text-[11px] leading-5 text-foreground">
                    {promptData.systemPrompt}
                  </pre>
                ) : (
                  <div className="text-[12px] text-muted-foreground">{t('chat.vitals.promptEmpty')}</div>
                )}
              </section>
            </div>
          ) : null}

          {tab === 'tools' && toolCatalogSupported ? (
            <div className="space-y-2">
              <div className="flex items-center justify-between text-[12px] text-muted-foreground">
                <span>
                  {t('chat.tools.activeCount', { count: toolData?.active?.length ?? 0 })}
                  {toolData?.all?.length ? ` · ${t('chat.tools.totalCount', { count: toolData.all.length })}` : ''}
                </span>
                {toolData?.preset ? (
                  <span>{presetLabel(t, toolData.preset)}</span>
                ) : null}
              </div>
              {toolsState.loading ? (
                <div className="text-[12px] text-muted-foreground">{t('chat.vitals.toolsLoading')}</div>
              ) : toolsState.error ? (
                <div className="text-[12px] text-destructive">{toolsState.error}</div>
              ) : toolData?.all?.length ? (
                <div className="space-y-2">
                  {toolData.all.map((tool) => (
                    <details
                      key={tool.name}
                      className="group rounded-lg border border-border bg-surface-1/40 px-3 py-2"
                    >
                      <summary className="flex cursor-pointer list-none items-center gap-2">
                        <code className="text-[12px] font-semibold text-foreground">{tool.name}</code>
                        <span
                          className={cn(
                            'rounded px-1.5 py-0.5 text-[10px]',
                            tool.active
                              ? 'bg-success/15 text-success'
                              : 'bg-surface-2 text-muted-foreground',
                          )}
                        >
                          {t(tool.active ? 'chat.vitals.active' : 'chat.vitals.inactive')}
                        </span>
                        <span className="min-w-0 flex-1 truncate text-[12px] text-muted-foreground">
                          {tool.description}
                        </span>
                      </summary>
                      <div className="mt-2 space-y-1.5 border-t border-border/60 pt-2 text-[12px]">
                        {tool.description ? (
                          <p className="break-words text-muted-foreground">{tool.description}</p>
                        ) : null}
                        {tool.parameters ? (
                          <pre className="max-h-[30vh] overflow-auto whitespace-pre-wrap break-words rounded-md border border-border bg-background p-2 font-mono text-[10.5px] leading-4 text-muted-foreground">
                            {JSON.stringify(tool.parameters, null, 2)}
                          </pre>
                        ) : null}
                      </div>
                    </details>
                  ))}
                </div>
              ) : (
                <div className="text-[12px] text-muted-foreground">{t('chat.vitals.noTools')}</div>
              )}
            </div>
          ) : null}
        </div>
      </div>
    </div>
  )
}
