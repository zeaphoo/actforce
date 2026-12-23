import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Loader2, RotateCcw, ZoomIn } from 'lucide-react'
import { useI18n } from '../lib/i18n'
import { AVATAR_MAX_DIMENSION } from '../lib/avatar'
import { Modal } from './ui/modal'
import { Button } from './ui/button'

const MIN_ZOOM = 1
const MAX_ZOOM = 3

function clampNumber(value, min, max) {
  return Math.min(max, Math.max(min, value))
}

export function AvatarCropDialog({ open, imageUrl, fileType, onCancel, onConfirm }) {
  const { t } = useI18n()
  const viewportRef = useRef(null)
  const imageRef = useRef(null)
  const dragRef = useRef(null)
  const [viewportSize, setViewportSize] = useState(256)
  const [imageSize, setImageSize] = useState(null)
  const [loadFailed, setLoadFailed] = useState(false)
  const [zoom, setZoom] = useState(1)
  const [offset, setOffset] = useState({ x: 0, y: 0 })

  useEffect(() => {
    const viewport = viewportRef.current
    if (!viewport) return undefined
    const update = () => setViewportSize(viewport.clientWidth || 256)
    update()
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(update) : null
    observer?.observe(viewport)
    window.addEventListener('resize', update)
    return () => {
      observer?.disconnect()
      window.removeEventListener('resize', update)
    }
  }, [])

  useEffect(() => {
    setImageSize(null)
    setLoadFailed(false)
    setZoom(1)
    setOffset({ x: 0, y: 0 })
  }, [imageUrl])

  const metrics = useMemo(() => {
    if (!imageSize?.width || !imageSize?.height) return null
    const baseScale = Math.max(viewportSize / imageSize.width, viewportSize / imageSize.height)
    const scale = baseScale * zoom
    const width = imageSize.width * scale
    const height = imageSize.height * scale
    return {
      scale,
      width,
      height,
      maxOffsetX: Math.max(0, (width - viewportSize) / 2),
      maxOffsetY: Math.max(0, (height - viewportSize) / 2),
    }
  }, [imageSize, viewportSize, zoom])

  const clampOffset = useCallback((next, currentMetrics = metrics) => {
    if (!currentMetrics) return next
    return {
      x: clampNumber(next.x, -currentMetrics.maxOffsetX, currentMetrics.maxOffsetX),
      y: clampNumber(next.y, -currentMetrics.maxOffsetY, currentMetrics.maxOffsetY),
    }
  }, [metrics])

  useEffect(() => {
    if (!metrics) return
    setOffset((current) => clampOffset(current, metrics))
  }, [metrics, clampOffset])

  const handlePointerDown = (event) => {
    if (event.button !== undefined && event.button !== 0) return
    event.currentTarget.setPointerCapture?.(event.pointerId)
    dragRef.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      origin: offset,
    }
  }

  const handlePointerMove = (event) => {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== event.pointerId) return
    setOffset(clampOffset({
      x: drag.origin.x + event.clientX - drag.startX,
      y: drag.origin.y + event.clientY - drag.startY,
    }))
  }

  const endDrag = (event) => {
    if (dragRef.current?.pointerId === event.pointerId) {
      dragRef.current = null
      event.currentTarget.releasePointerCapture?.(event.pointerId)
    }
  }

  const resetView = () => {
    setZoom(1)
    setOffset({ x: 0, y: 0 })
  }

  const handleConfirm = () => {
    const image = imageRef.current
    if (!image || !metrics || loadFailed) return
    const canvas = document.createElement('canvas')
    canvas.width = AVATAR_MAX_DIMENSION
    canvas.height = AVATAR_MAX_DIMENSION
    const context = canvas.getContext('2d')
    if (!context) return
    const scaledWidth = imageSize.width * metrics.scale
    const scaledHeight = imageSize.height * metrics.scale
    const imageLeft = viewportSize / 2 + offset.x - scaledWidth / 2
    const imageTop = viewportSize / 2 + offset.y - scaledHeight / 2
    const sourceX = -imageLeft / metrics.scale
    const sourceY = -imageTop / metrics.scale
    const sourceSize = viewportSize / metrics.scale
    context.drawImage(
      image,
      sourceX,
      sourceY,
      sourceSize,
      sourceSize,
      0,
      0,
      AVATAR_MAX_DIMENSION,
      AVATAR_MAX_DIMENSION,
    )
    const outputType = fileType === 'image/png' ? 'image/png' : 'image/jpeg'
    let dataUrl = canvas.toDataURL(outputType, 0.9)
    if (dataUrl.length > 1_500_000) {
      dataUrl = canvas.toDataURL('image/jpeg', 0.8)
    }
    onConfirm?.(dataUrl)
  }

  const imageStyle = metrics && imageSize ? {
    width: `${metrics.width}px`,
    height: `${metrics.height}px`,
    transform: `translate3d(${viewportSize / 2 + offset.x - metrics.width / 2}px, ${viewportSize / 2 + offset.y - metrics.height / 2}px, 0)`,
  } : undefined

  return (
    <Modal
      open={open}
      onClose={onCancel}
      title={t('settings.cropAvatarTitle')}
      width="max-w-md"
      closeLabel={t('common.close')}
      footer={(
        <>
          <Button type="button" size="sm" variant="secondary" onClick={onCancel}>
            {t('common.cancel')}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outlineAction"
            disabled={!imageSize || loadFailed}
            onClick={handleConfirm}
          >
            {t('settings.cropAvatarConfirm')}
          </Button>
        </>
      )}
    >
      <div className="space-y-4">
        <div className="flex justify-center">
          <div
            ref={viewportRef}
            className="relative aspect-square w-64 max-w-full cursor-grab touch-none select-none overflow-hidden rounded-full bg-surface-2 ring-1 ring-border active:cursor-grabbing"
            onPointerDown={handlePointerDown}
            onPointerMove={handlePointerMove}
            onPointerUp={endDrag}
            onPointerCancel={endDrag}
          >
            {imageUrl ? (
              <img
                ref={imageRef}
                src={imageUrl}
                alt=""
                draggable={false}
                className={`pointer-events-none absolute left-0 top-0 max-w-none origin-top-left select-none transition-opacity ${metrics ? 'opacity-100' : 'opacity-0'}`}
                style={imageStyle}
                onLoad={(event) => {
                  const target = event.currentTarget
                  setImageSize({
                    width: target.naturalWidth || target.width,
                    height: target.naturalHeight || target.height,
                  })
                  setLoadFailed(false)
                }}
                onError={() => setLoadFailed(true)}
              />
            ) : null}
            {!imageSize && !loadFailed ? (
              <span className="absolute inset-0 grid place-items-center text-muted-foreground">
                <Loader2 className="h-5 w-5 animate-spin" />
              </span>
            ) : null}
            {loadFailed ? (
              <span className="absolute inset-0 grid place-items-center px-4 text-center text-[12px] text-destructive">
                {t('settings.cropAvatarLoadFailed')}
              </span>
            ) : null}
          </div>
        </div>

        <p className="text-center text-[12px] text-muted-foreground">
          {t('settings.cropAvatarHint')}
        </p>

        <div className="flex items-center gap-3">
          <ZoomIn className="h-4 w-4 shrink-0 text-muted-foreground" />
          <input
            type="range"
            min={MIN_ZOOM}
            max={MAX_ZOOM}
            step={0.01}
            value={zoom}
            onChange={(event) => setZoom(Number(event.target.value))}
            aria-label={t('settings.cropAvatarZoom')}
            className="h-1.5 w-full cursor-pointer accent-primary"
          />
          <span className="w-10 shrink-0 text-right font-mono text-[11px] text-muted-foreground">
            {Math.round(zoom * 100)}%
          </span>
        </div>

        <div className="flex justify-center">
          <button
            type="button"
            onClick={resetView}
            className="inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
          >
            <RotateCcw className="h-3.5 w-3.5" />
            {t('settings.cropAvatarReset')}
          </button>
        </div>
      </div>
    </Modal>
  )
}
