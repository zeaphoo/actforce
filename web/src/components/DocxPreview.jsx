import { useEffect, useRef, useState } from 'react'
import { renderAsync } from 'docx-preview'
import JSZip from 'jszip'
import { getAuthHeaders } from '../lib/auth'
import { useI18n } from '../lib/i18n'

function DocxPreview({ src, blob, arrayBuffer, filename = '', className = '' } = {}) {
  const { t } = useI18n()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const containerRef = useRef(null)
  const loadReqIdRef = useRef({ v: 0 })

  useEffect(() => {
    if (!src && !blob && !arrayBuffer) {
      setError('')
      setLoading(false)
      return
    }

    // 提前检查文件名扩展名
    const fileName = filename || (src ? String(src).split('/').pop() || '' : '')
    const ext = fileName.split('.').pop()?.toLowerCase()
    
    // .doc 格式提示（但不阻止，因为可能是扩展名错误）
    if (ext === 'doc') {
      console.log('File has .doc extension, will attempt to parse as docx')
    }

    const rid = (loadReqIdRef.current.v += 1)
    setLoading(true)
    setError('')

    ;(async () => {
      try {
        let data = arrayBuffer
        if (!data && blob) {
          data = await blob.arrayBuffer()
        }
        if (!data) {
          const resp = await fetch(String(src), {
            credentials: 'include',
            headers: getAuthHeaders(),
          })
          if (!resp.ok) throw new Error(resp.statusText || t('files.downloadFailed'))
          data = await resp.arrayBuffer()
        }
        if (loadReqIdRef.current.v !== rid) return

        // 等待一帧确保 DOM 已更新
        await new Promise(resolve => requestAnimationFrame(resolve))
        
        const container = containerRef.current
        if (!container) {
          throw new Error('DOCX_NO_CONTAINER')
        }
        
        // 清空容器内容，避免重复渲染
        container.innerHTML = ''

        // 验证数据是否有效
        if (!data || data.byteLength === 0) {
          throw new Error('DOCX_EMPTY')
        }

        // 验证 docx 文件结构是否有效
        try {
          const zip = await JSZip.loadAsync(data)
          // 检查是否包含必需的 word/document.xml 文件
          if (!zip.file('word/document.xml')) {
            // 可能是旧的 .doc 格式或其他格式
            const isDocExt = ext === 'doc'
            throw new Error(isDocExt ? 'DOCX_LEGACY' : 'DOCX_INVALID')
          }
          // 如果 .doc 文件包含 word/document.xml，说明它实际上是 docx 格式
          if (ext === 'doc') {
            console.log('File has .doc extension but contains docx structure, will render normally')
          }
        } catch (zipError) {
          // JSZip 验证失败：.doc 视为旧格式，其它视为损坏
          if (zipError.message.startsWith('DOCX_')) throw zipError
          const isDocExt = ext === 'doc'
          throw new Error(isDocExt ? 'DOCX_LEGACY' : 'DOCX_CORRUPT')
        }

        await renderAsync(data, container, container, {
          className: 'docx-wrapper',
          inWrapper: true,
          ignoreWidth: false,
          ignoreHeight: false,
          ignoreFonts: false,
          breakPages: true,
          debug: false,
        })

        if (loadReqIdRef.current.v !== rid) return
      } catch (e) {
        if (loadReqIdRef.current.v !== rid) return
        console.error('DocxPreview render error:', e)
        
        const code = e?.message || ''
        let errorMsg
        if (code === 'DOCX_EMPTY') errorMsg = t('files.docxEmpty')
        else if (code === 'DOCX_INVALID' || code === 'DOCX_NO_CONTAINER') errorMsg = t('files.docxInvalid')
        else if (code === 'DOCX_LEGACY') errorMsg = t('files.docxLegacy')
        else if (code === 'DOCX_CORRUPT' || code.includes('childNodes') || code.includes('null'))
          errorMsg = t('files.docxCorrupt')
        else errorMsg = t('files.docxRenderFailed')

        setError(errorMsg)
      } finally {
        if (loadReqIdRef.current.v !== rid) return
        setLoading(false)
      }
    })()
  }, [src, blob, arrayBuffer])

  const title = filename || (src ? String(src).split('/').pop() || '' : '')

  if (!src && !blob && !arrayBuffer) {
    return <div className={`text-sm text-muted-foreground ${className}`}>{t('files.noContent')}</div>
  }

  return (
    <div className={`flex flex-col min-h-0 ${className}`}>
      <div className="flex items-center justify-between gap-2 mb-2 flex-wrap">
        <div className="min-w-0">
          <div className="text-sm font-semibold truncate" title={title}>
            {title || t('files.wordDocument')}
          </div>
          <div className="text-xs text-muted-foreground">{t('files.wordPreview')}</div>
        </div>
      </div>

      {/* loading 和 error 提示覆盖在容器上方 */}
      {loading && (
        <div className="py-16 flex justify-center">
          <span className="loading loading-spinner loading-lg"></span>
        </div>
      )}
      {error && (
        <div className="text-sm text-destructive break-words px-2 whitespace-pre-wrap">{error}</div>
      )}
      {/* 容器始终渲染，docx-preview 需要实际存在的 DOM 节点 */}
      <div
        className="flex-1 min-h-0 border border-border rounded bg-background overflow-auto p-4"
      >
        <div ref={containerRef} className="docx-container" />
      </div>
    </div>
  )
}

export default DocxPreview
