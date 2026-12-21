import { useEffect, useMemo, useState } from 'react'
import { useI18n } from '../../lib/i18n'
import { useTheme } from '../../lib/theme'
import { cn } from '../../lib/utils'

const CACHE_LIMIT = 64
const svgCache = new Map()
const inFlight = new Map()
let renderQueue = Promise.resolve()
let mermaidPromise = null

function loadMermaid() {
  if (!mermaidPromise) {
    mermaidPromise = import('mermaid').then((mod) => mod.default)
  }
  return mermaidPromise
}

function cacheKey(code, isDark) {
  return `${isDark ? 'dark' : 'light'}\n${code}`
}

function cacheSvg(key, svg) {
  if (svgCache.has(key)) svgCache.delete(key)
  svgCache.set(key, svg)
  if (svgCache.size > CACHE_LIMIT) {
    const oldest = svgCache.keys().next().value
    if (oldest !== undefined) svgCache.delete(oldest)
  }
}

async function renderMermaidSvg(code, isDark) {
  const key = cacheKey(code, isDark)
  const cached = svgCache.get(key)
  if (cached !== undefined) {
    cacheSvg(key, cached)
    return cached
  }
  const pending = inFlight.get(key)
  if (pending) return pending

  const run = renderQueue.then(async () => {
    const mermaid = await loadMermaid()
    mermaid.initialize({
      startOnLoad: false,
      securityLevel: 'strict',
      suppressErrorRendering: true,
      theme: isDark ? 'dark' : 'default',
    })
    const parsed = await mermaid.parse(code, { suppressErrors: true })
    if (!parsed) throw new Error('Invalid Mermaid diagram')
    const id = `mermaid-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`
    const result = await mermaid.render(id, code)
    const svg = result?.svg || ''
    if (!svg) throw new Error('Empty Mermaid diagram')
    cacheSvg(key, svg)
    return svg
  })
  renderQueue = run.then(() => undefined, () => undefined)
  const tracked = run.finally(() => {
    if (inFlight.get(key) === tracked) inFlight.delete(key)
  })
  inFlight.set(key, tracked)
  return tracked
}

export function MermaidBlock({ code, isStreaming = false, className = '' }) {
  const { t } = useI18n()
  const { resolved } = useTheme()
  const isDark = resolved === 'dark'
  const source = String(code || '').trimEnd()
  const key = useMemo(() => cacheKey(source, isDark), [source, isDark])
  const [showSource, setShowSource] = useState(false)
  const cached = !isStreaming ? svgCache.get(key) : undefined
  const [state, setState] = useState(() => (
    cached !== undefined
      ? { key, status: 'ready', svg: cached }
      : { key, status: 'idle', svg: '' }
  ))

  useEffect(() => {
    if (isStreaming || showSource) return undefined
    const hit = svgCache.get(key)
    if (hit !== undefined) {
      cacheSvg(key, hit)
      setState({ key, status: 'ready', svg: hit })
      return undefined
    }
    let cancelled = false
    setState({ key, status: 'loading', svg: '' })
    renderMermaidSvg(source, isDark).then(
      (svg) => {
        if (!cancelled) setState({ key, status: 'ready', svg })
      },
      (error) => {
        if (!cancelled) {
          setState({
            key,
            status: 'error',
            svg: '',
            error: error?.message || String(error || ''),
          })
        }
      },
    )
    return () => {
      cancelled = true
    }
  }, [isDark, isStreaming, key, showSource, source])

  const ready = state.key === key && state.status === 'ready' && state.svg
  const loading = isStreaming || state.key !== key || state.status === 'loading' || state.status === 'idle'
  const failed = state.key === key && state.status === 'error'

  return (
    <div className={cn('my-2 overflow-hidden rounded-lg border border-border bg-surface-1', className)}>
      <div className="flex items-center justify-between gap-2 border-b border-border/70 px-2.5 py-1.5 text-[11px] text-muted-foreground">
        <span className="font-mono">mermaid</span>
        <button
          type="button"
          onClick={() => setShowSource((value) => !value)}
          className="rounded px-1.5 py-0.5 transition-colors hover:bg-surface-2 hover:text-foreground"
        >
          {showSource ? t('chat.markdown.mermaidPreview') : t('chat.markdown.mermaidSource')}
        </button>
      </div>
      {showSource || isStreaming ? (
        <pre className="max-h-[60vh] overflow-auto whitespace-pre-wrap break-words p-3 font-mono text-[11px] leading-5 text-foreground">
          {source}
        </pre>
      ) : failed ? (
        <div className="p-3 text-[12px] text-destructive">
          <div>{t('chat.markdown.mermaidError')}</div>
          {state.error ? (
            <div className="mt-1 break-words font-mono text-[11px] opacity-80">{state.error}</div>
          ) : null}
          <pre className="mt-2 max-h-[40vh] overflow-auto whitespace-pre-wrap break-words rounded border border-border bg-background p-2 font-mono text-[11px] leading-5 text-foreground">
            {source}
          </pre>
        </div>
      ) : ready ? (
        <div className="mermaid-block overflow-x-auto p-3">
          <div className="flex min-w-0 justify-center" dangerouslySetInnerHTML={{ __html: state.svg }} />
        </div>
      ) : (
        <div className="p-3 text-[12px] text-muted-foreground">
          {loading ? t('chat.markdown.mermaidLoading') : ''}
        </div>
      )}
    </div>
  )
}

export default MermaidBlock
