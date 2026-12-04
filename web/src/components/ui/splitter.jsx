import { useCallback, useEffect, useRef, useState } from 'react'
import { cn } from '../../lib/utils'

const STORAGE_PREFIX = 'actforce.split.'

const clamp = (value, min, max) => Math.min(max, Math.max(min, value))

function readStored(key, { initial, min, max }) {
  try {
    const raw = Number(window.localStorage.getItem(key))
    if (Number.isFinite(raw) && raw > 0) return clamp(raw, min, max)
  } catch {
    // localStorage can be unavailable (private mode, disabled storage)
  }
  return clamp(initial, min, max)
}

/**
 * Width state for a resizable column, dragged by the split handle next to it.
 *
 * `invert` is for panes that sit to the *right* of the handle: dragging the
 * handle to the right makes those panes narrower. Double-clicking the handle
 * restores `initial`. The width is persisted, clamped and re-read on mount.
 */
export function useSplitWidth(storageKey, { initial, min = 160, max = 640, invert = false }) {
  const key = STORAGE_PREFIX + storageKey
  const [width, setWidth] = useState(() => readStored(key, { initial, min, max }))
  const [dragging, setDragging] = useState(false)
  const dragRef = useRef(null)

  const onPointerDown = useCallback(
    (event) => {
      if (event.button !== 0 || event.pointerType === 'touch' && event.isPrimary === false) return
      event.preventDefault()
      dragRef.current = { startX: event.clientX, startWidth: width }
      setDragging(true)
    },
    [width],
  )

  useEffect(() => {
    if (!dragging) return undefined
    const onMove = (event) => {
      const drag = dragRef.current
      if (!drag) return
      const delta = (event.clientX - drag.startX) * (invert ? -1 : 1)
      setWidth(clamp(drag.startWidth + delta, min, max))
    }
    const stop = () => {
      dragRef.current = null
      setDragging(false)
    }
    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', stop)
    window.addEventListener('pointercancel', stop)
    const { body } = document
    const previousCursor = body.style.cursor
    const previousSelect = body.style.userSelect
    body.style.cursor = 'col-resize'
    body.style.userSelect = 'none'
    return () => {
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', stop)
      window.removeEventListener('pointercancel', stop)
      body.style.cursor = previousCursor
      body.style.userSelect = previousSelect
    }
  }, [dragging, invert, min, max])

  useEffect(() => {
    if (dragging) return
    try {
      window.localStorage.setItem(key, String(Math.round(width)))
    } catch {
      // ignore quota / disabled storage
    }
  }, [dragging, key, width])

  const reset = useCallback(() => setWidth(clamp(initial, min, max)), [initial, min, max])

  return { width, dragging, onPointerDown, reset }
}

/** The 1px divider itself, widening the hit area to 7px without taking space. */
export function SplitHandle({ onPointerDown, onReset, dragging = false, className }) {
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      onPointerDown={onPointerDown}
      onDoubleClick={onReset}
      title="拖动调整宽度,双击恢复默认"
      className={cn(
        'group relative z-10 -mx-[3px] w-[7px] shrink-0 cursor-col-resize touch-none select-none',
        className,
      )}
    >
      <span
        className={cn(
          'pointer-events-none absolute inset-y-0 left-1/2 w-px -translate-x-1/2 transition-colors',
          dragging ? 'bg-primary/60' : 'bg-border group-hover:bg-primary/40',
        )}
      />
    </div>
  )
}
