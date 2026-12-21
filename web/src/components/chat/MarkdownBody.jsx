import { Children, isValidElement, useEffect, useMemo, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import rehypeKatex from 'rehype-katex'
import 'katex/dist/katex.min.css'
import { MermaidBlock } from './MermaidBlock'
import { useI18n } from '../../lib/i18n'
import {
  isExternalMarkdownUrl,
  sanitizeMarkdownUrl,
  shouldUsePlainText,
  splitLongTextChunks,
} from '../../lib/markdown-safety.js'
import { cn } from '../../lib/utils'

function createMarkdownComponents(isStreaming) {
  return {
  a: ({ node: _node, href, children, ...props }) => {
    const safeHref = sanitizeMarkdownUrl(href, 'link')
    if (!safeHref) return <span>{children}</span>
    const external = isExternalMarkdownUrl(safeHref)
    return (
      <a
        {...props}
        href={safeHref}
        {...(external ? { target: '_blank', rel: 'noopener noreferrer nofollow' } : {})}
      >
        {children}
      </a>
    )
  },
  img: ({ node: _node, src, alt, ...props }) => {
    const safeSrc = sanitizeMarkdownUrl(src, 'image')
    if (!safeSrc) return null
    return (
      <img
        {...props}
        src={safeSrc}
        alt={alt || ''}
        loading="lazy"
        className="max-w-full rounded-md border border-border"
      />
    )
  },
  table: ({ node: _node, children, ...props }) => (
    <div className="my-2 max-w-full overflow-x-auto">
      <table {...props}>{children}</table>
    </div>
  ),
  pre: ({ node: _node, children, className, ...props }) => {
    const items = Children.toArray(children)
    if (items.length === 1 && isValidElement(items[0]) && items[0].type === MermaidBlock) {
      return items[0]
    }
    return (
      <pre {...props} className={cn('max-w-full overflow-x-auto', className)}>
        {children}
      </pre>
    )
  },
  code: ({ node: _node, className, children, ...props }) => {
    const match = /language-([a-zA-Z0-9_-]+)/.exec(className || '')
    const language = match?.[1]?.toLowerCase()
    if (language === 'mermaid') {
      const text = String(children ?? '').replace(/\n$/, '')
      return <MermaidBlock code={text} isStreaming={isStreaming} />
    }
    return (
      <code {...props} className={className}>
        {children}
      </code>
    )
  },
  }
}

function urlTransform(url, key) {
  return sanitizeMarkdownUrl(url, key === 'src' ? 'image' : 'link')
}

const DEFAULT_CHUNK_CHARS = 40_000

export function MarkdownBody({ text, className = '', isStreaming = false }) {
  const { t } = useI18n()
  const source = typeof text === 'string' ? text : String(text ?? '')
  const isLong = useMemo(() => shouldUsePlainText(source), [source])
  const chunks = useMemo(
    () => (isLong ? splitLongTextChunks(source, DEFAULT_CHUNK_CHARS) : [source]),
    [isLong, source],
  )
  const [visibleChunks, setVisibleChunks] = useState(1)
  const components = useMemo(() => createMarkdownComponents(isStreaming), [isStreaming])

  useEffect(() => {
    setVisibleChunks(1)
  }, [source])

  if (!source) return null

  if (isLong) {
    const shown = Math.max(1, Math.min(visibleChunks, chunks.length))
    const remainingChars = chunks
      .slice(shown)
      .reduce((total, chunk) => total + chunk.length, 0)
    return (
      <div className={cn('min-w-0 space-y-2', className)}>
        <div
          className="max-h-[70vh] overflow-y-auto rounded-md border border-border bg-surface-1 p-3 font-mono text-[12px] leading-5"
          data-long-message="plain"
        >
          {chunks.slice(0, shown).map((chunk, index) => (
            <pre
              key={`chunk-${index}`}
              className="whitespace-pre-wrap break-words [overflow-wrap:anywhere]"
            >
              {chunk}
            </pre>
          ))}
        </div>
        {shown < chunks.length ? (
          <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
            <button
              type="button"
              onClick={() => setVisibleChunks((value) => Math.min(chunks.length, value + 1))}
              className="rounded-md border border-border bg-surface-1 px-2 py-1 text-foreground transition-colors hover:bg-surface-2"
            >
              {t('chat.markdown.showMore', {
                remaining: remainingChars,
                chunks: chunks.length - shown,
              })}
            </button>
            <button
              type="button"
              onClick={() => setVisibleChunks(chunks.length)}
              className="rounded-md px-1.5 py-1 text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
            >
              {t('chat.markdown.showAll')}
            </button>
            <span>{t('chat.markdown.plainFallback')}</span>
          </div>
        ) : null}
      </div>
    )
  }

  return (
    <div className={cn('min-w-0', className)}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkMath]}
        rehypePlugins={[rehypeKatex]}
        urlTransform={urlTransform}
        components={components}
        skipHtml
      >
        {source}
      </ReactMarkdown>
    </div>
  )
}

export default MarkdownBody
