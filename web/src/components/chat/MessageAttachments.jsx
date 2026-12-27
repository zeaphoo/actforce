import { useState } from 'react'
import { Download, Eye, Loader2, PanelRight, X } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import useUiStore from '../../lib/uiStore'
import { toast } from '../Toast'
import { FilePreviewPane } from '../preview/FilePreviewPane'

function extOf(name) {
  return String(name || '').split('.').pop()?.toLowerCase() || ''
}

function fileIconPath(name) {
  const lower = String(name || '').toLowerCase()
  if (lower.endsWith('.aupage.json') || lower.endsWith('.aupage')) return '/file-icons/aupage.png'
  const ext = extOf(lower)
  const map = {
    bmp: 'bmp', csv: 'csv', doc: 'doc', docx: 'docx', epub: 'epub',
    flac: 'flac', gif: 'gif', hex: 'hex', htm: 'htm', html: 'html',
    jpg: 'jpg', jpeg: 'jpg', md: 'md', mov: 'mov', mp3: 'mp3',
    mp4: 'mp4', pdf: 'pdf', png: 'png', ppt: 'ppt', pptx: 'pptx',
    psd: 'psd', rar: 'rar', svg: 'svg', txt: 'txt', wav: 'wav',
    xls: 'xlsx', xlsx: 'xlsx', xml: 'xml', zip: 'zip',
  }
  return `/file-icons/${map[ext] || 'default'}.png`
}

function formatFileSize(bytes) {
  if (!bytes) return ''
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

export function MessageAttachments({ attachments = [] }) {
  const { t } = useI18n()
  const openArtifact = useUiStore((s) => s.openArtifact)
  const [preview, setPreview] = useState(null)
  const [downloading, setDownloading] = useState(null)
  if (!attachments || attachments.length === 0) return null

  const handleDownload = async (file) => {
    if (!file?.url || downloading) return
    setDownloading(file.name)
    try {
      const response = await fetch(file.url)
      if (!response.ok) throw new Error(`HTTP ${response.status}`)
      const blob = await response.blob()
      const url = URL.createObjectURL(blob)
      const link = document.createElement('a')
      link.href = url
      link.download = file.name || 'download'
      document.body.appendChild(link)
      link.click()
      document.body.removeChild(link)
      URL.revokeObjectURL(url)
    } catch (error) {
      console.error('Download failed:', error)
      toast.error(t('files.operationFailed'))
    } finally {
      setDownloading(null)
    }
  }

  return (
    <>
      <div className="mt-1.5 flex flex-wrap gap-1.5">
        {attachments.map((file, index) => {
          const name = file.name || file.filename || 'attachment'
          const mime = file.mime || file.type || file.content_type || file.contentType || null
          const normalized = { ...file, name, mime, type: mime }
          return (
            <div
              key={`${name}-${index}`}
              className="flex min-w-[160px] max-w-[320px] items-center gap-2.5 rounded-lg border border-border bg-card px-2.5 py-2 transition-colors hover:border-border-strong hover:bg-surface-1"
            >
              <div className="flex h-8 w-8 shrink-0 items-center justify-center overflow-hidden rounded-md bg-surface-1">
                <img
                  src={fileIconPath(name)}
                  alt={extOf(name)}
                  className="h-5 w-5 object-contain"
                  onError={(event) => {
                    event.currentTarget.style.display = 'none'
                  }}
                />
              </div>
              <div className="min-w-0 flex-1">
                <div className="truncate text-xs font-medium leading-tight text-foreground" title={name}>
                  {name}
                </div>
                <div className="mt-0.5 text-[11px] text-muted-foreground">
                  {formatFileSize(file.size)}
                </div>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                {file.url ? (
                  <button
                    type="button"
                    onClick={() => setPreview(normalized)}
                    className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                    title={t('chat.attachment.preview')}
                  >
                    <Eye className="h-3.5 w-3.5" />
                  </button>
                ) : null}
                {file.url ? (
                  <button
                    type="button"
                    onClick={() => openArtifact(normalized)}
                    className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                    title={t('chat.artifact.title')}
                  >
                    <PanelRight className="h-3 w-3" />
                  </button>
                ) : null}
                {file.url ? (
                  <button
                    type="button"
                    onClick={() => void handleDownload(normalized)}
                    disabled={downloading === name}
                    className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-50"
                    title={downloading === name ? t('common.loading') : t('chat.attachment.download')}
                  >
                    {downloading === name ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : (
                      <Download className="h-3 w-3" />
                    )}
                  </button>
                ) : null}
              </div>
            </div>
          )
        })}
      </div>

      {preview ? (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
          onClick={() => setPreview(null)}
        >
          <div
            className="flex h-[95vh] w-full max-w-6xl flex-col overflow-hidden rounded-xl border border-border bg-background shadow-dialog"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="flex h-12 shrink-0 items-center justify-between border-b border-border px-3">
              <h3 className="truncate text-[13px] font-semibold">{preview.name}</h3>
              <button
                type="button"
                onClick={() => setPreview(null)}
                className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground"
                aria-label={t('chat.attachment.close')}
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="min-h-0 flex-1">
              <FilePreviewPane name={preview.name} url={preview.url} mime={preview.mime} />
            </div>
          </div>
        </div>
      ) : null}
    </>
  )
}

export default MessageAttachments
