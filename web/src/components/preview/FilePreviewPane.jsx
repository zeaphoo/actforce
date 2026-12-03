import { lazy, Suspense, useEffect, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { FileWarning, Loader2 } from 'lucide-react'
const CsvPreview = lazy(() => import('../CsvPreview'))
const ExcelPreview = lazy(() => import('../ExcelPreview'))
const DocxPreview = lazy(() => import('../DocxPreview'))
const AuPageFileLoader = lazy(() =>
  import('../AuPageRenderer').then((m) => ({ default: m.AuPageFileLoader })),
)

function PreviewFallback() {
  return (
    <div className="flex h-40 items-center justify-center gap-2 text-xs text-muted-foreground">
      <Loader2 className="h-4 w-4 animate-spin" />
    </div>
  )
}
import { getAuthHeaders } from '../../lib/auth'
import { useI18n } from '../../lib/i18n'

const IMAGE = new Set(['jpg', 'jpeg', 'png', 'gif', 'webp', 'svg', 'bmp', 'ico', 'avif'])
const VIDEO = new Set(['mp4', 'webm', 'ogg', 'mov', 'm4v'])
const AUDIO = new Set(['mp3', 'wav', 'flac', 'aac', 'ogg', 'opus', 'm4a', 'oga', 'weba'])
const TEXT = new Set([
  'txt', 'md', 'markdown', 'json', 'xml', 'html', 'htm', 'css', 'scss', 'js', 'jsx',
  'ts', 'tsx', 'py', 'java', 'c', 'h', 'cpp', 'go', 'rs', 'sh', 'yaml', 'yml',
  'toml', 'ini', 'conf', 'log', 'sql', 'csv',
])

function extOf(name) {
  return String(name || '').split('.').pop()?.toLowerCase() || ''
}

function isAuPage(name) {
  const n = String(name || '').toLowerCase()
  return n.endsWith('.aupage.json') || n.endsWith('.aupage')
}

export function FilePreviewPane({ name, url, mime, className = '', compact = false, hideToolbar = false }) {
  const { t } = useI18n()
  const ext = extOf(name)
  const [text, setText] = useState('')
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')

  const isText = TEXT.has(ext) || (mime && mime.startsWith('text/')) || ext === 'md'
  const isMarkdown = ext === 'md' || ext === 'markdown'

  useEffect(() => {
    let cancelled = false
    setText('')
    setError('')
    if (!isText || !url) return undefined
    setLoading(true)
    fetch(url, { headers: getAuthHeaders() })
      .then((resp) => {
        if (!resp.ok) throw new Error(`HTTP ${resp.status}`)
        return resp.text()
      })
      .then((value) => {
        if (!cancelled) setText(value)
      })
      .catch((e) => {
        if (!cancelled) setError(e.message)
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [isText, url])

  if (!url) {
    return (
      <div className={`flex h-full items-center justify-center p-6 text-center text-xs text-muted-foreground ${className}`}>
        {t('files.previewEmpty')}
      </div>
    )
  }

  let body = null
  if (IMAGE.has(ext) || (mime && mime.startsWith('image/'))) {
    body = (
      <div className="flex h-full items-center justify-center overflow-auto p-3">
        <img src={url} alt={name} className="max-h-full max-w-full rounded-sm object-contain" />
      </div>
    )
  } else if (VIDEO.has(ext) || (mime && mime.startsWith('video/'))) {
    body = (
      <div className="flex h-full items-center justify-center bg-black/90 p-2">
        <video src={url} controls className="max-h-full max-w-full" />
      </div>
    )
  } else if (AUDIO.has(ext) || (mime && mime.startsWith('audio/'))) {
    body = (
      <div className="flex h-full items-center justify-center p-6">
        <audio src={url} controls className="w-full" />
      </div>
    )
  } else if (ext === 'pdf') {
    body = <iframe src={url} title={name} className="h-full w-full border-0" />
  } else if (ext === 'csv') {
    body = <CsvPreview src={url} filename={name} className="h-full" />
  } else if (ext === 'xlsx' || ext === 'xls') {
    body = <ExcelPreview src={url} filename={name} className="h-full" />
  } else if (ext === 'docx' || ext === 'doc') {
    body = <DocxPreview src={url} filename={name} className="h-full" />
  } else if (isAuPage(name)) {
    body = (
      <div className="h-full overflow-auto">
        <AuPageFileLoader
          url={url}
          compact={compact}
          hideToolbar={hideToolbar}
          onExport={async ({ format }) => {
            const response = await fetch('/api/aupage/export', {
              method: 'POST',
              headers: { 'Content-Type': 'application/json', ...getAuthHeaders() },
              body: JSON.stringify({ input_file: name, format }),
            })
            if (!response.ok) throw new Error(`HTTP ${response.status}`)
            const blob = await response.blob()
            const link = document.createElement('a')
            link.href = URL.createObjectURL(blob)
            link.download = `${name.replace(/\.(aupage\.json|aupage)$/i, '')}.${format}`
            link.click()
            URL.revokeObjectURL(link.href)
          }}
        />
      </div>
    )
  } else if (isText) {
    if (loading) {
      body = (
        <div className="flex h-full items-center justify-center gap-2 text-xs text-muted-foreground">
          <Loader2 className="h-4 w-4 animate-spin" />
          {t('files.loading')}
        </div>
      )
    } else if (error) {
      body = <div className="p-4 text-xs text-destructive">{error}</div>
    } else if (isMarkdown) {
      body = (
        <div className="prose prose-sm max-w-none p-4 prose-headings:font-semibold prose-h1:text-[16px] prose-h2:text-[14px] prose-h3:text-[13px] prose-p:text-[12px] prose-p:leading-5 dark:prose-invert">
          <ReactMarkdown remarkPlugins={[remarkGfm]}>{text}</ReactMarkdown>
        </div>
      )
    } else {
      body = (
        <pre className="h-full overflow-auto whitespace-pre-wrap break-words p-4 font-mono text-[12px] leading-5">
          {text}
        </pre>
      )
    }
  } else {
    body = (
      <div className="flex h-full items-center justify-center p-6">
        <div className="text-center">
          <FileWarning className="mx-auto mb-2 h-8 w-8 text-muted-foreground/60" />
          <p className="text-xs text-muted-foreground">{t('files.previewUnsupported')}</p>
          <a
            href={url}
            download={name}
            className="mt-3 inline-flex h-7 items-center rounded-md border border-border px-2.5 text-xs hover:bg-surface-2"
          >
            {t('files.download')}
          </a>
        </div>
      </div>
    )
  }

  return (
    <div className={`h-full min-h-0 bg-background ${className}`}>
      <Suspense fallback={<PreviewFallback />}>{body}</Suspense>
    </div>
  )
}

export function isPreviewable(name, mime) {
  const ext = extOf(name)
  return (
    IMAGE.has(ext) || VIDEO.has(ext) || AUDIO.has(ext) || TEXT.has(ext) ||
    ['pdf', 'csv', 'xlsx', 'xls', 'docx', 'doc', 'aupage'].includes(ext) ||
    isAuPage(name) ||
    (mime && /^(image|video|audio|text)\//.test(mime))
  )
}

export default FilePreviewPane
