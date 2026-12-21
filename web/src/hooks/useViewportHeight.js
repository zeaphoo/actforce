import { useEffect } from 'react'
import {
  normalizeViewportHeight,
  shouldUseVisualViewportHeight,
} from '../lib/responsive.js'

function hasFocusedEditableElement() {
  if (typeof document === 'undefined') return false
  const active = document.activeElement
  if (!active) return false
  const tag = String(active.tagName || '').toUpperCase()
  return Boolean(active.isContentEditable)
    || tag === 'INPUT'
    || tag === 'SELECT'
    || tag === 'TEXTAREA'
}

/**
 * Keep `--app-viewport-height` aligned with the visual viewport so the mobile
 * soft keyboard cannot cover the composer. Falls back to window.innerHeight
 * when visualViewport is unavailable.
 */
export function useViewportHeight() {
  useEffect(() => {
    if (typeof window === 'undefined' || typeof document === 'undefined') {
      return undefined
    }
    const root = document.documentElement
    const viewport = window.visualViewport || null
    let frameId = null

    const update = () => {
      frameId = null
      const height = normalizeViewportHeight({
        visualHeight: viewport?.height,
        innerHeight: window.innerHeight,
      })
      if (!height) return
      root.style.setProperty('--app-viewport-height', `${height}px`)

      const keyboardOpen = shouldUseVisualViewportHeight({
        hasFocusedEditable: hasFocusedEditableElement(),
        innerHeight: window.innerHeight,
        viewportHeight: viewport?.height,
        viewportScale: viewport?.scale,
      })
      if (keyboardOpen) root.dataset.keyboardOpen = 'true'
      else delete root.dataset.keyboardOpen
    }

    const scheduleUpdate = () => {
      if (frameId !== null) {
        window.cancelAnimationFrame(frameId)
      }
      frameId = window.requestAnimationFrame(update)
    }

    update()
    if (viewport) {
      viewport.addEventListener('resize', scheduleUpdate)
      viewport.addEventListener('scroll', scheduleUpdate)
    }
    window.addEventListener('resize', scheduleUpdate)
    window.addEventListener('orientationchange', scheduleUpdate)
    window.addEventListener('focusin', scheduleUpdate)
    window.addEventListener('focusout', scheduleUpdate)
    window.addEventListener('pageshow', scheduleUpdate)

    return () => {
      if (frameId !== null) {
        window.cancelAnimationFrame(frameId)
        frameId = null
      }
      if (viewport) {
        viewport.removeEventListener('resize', scheduleUpdate)
        viewport.removeEventListener('scroll', scheduleUpdate)
      }
      window.removeEventListener('resize', scheduleUpdate)
      window.removeEventListener('orientationchange', scheduleUpdate)
      window.removeEventListener('focusin', scheduleUpdate)
      window.removeEventListener('focusout', scheduleUpdate)
      window.removeEventListener('pageshow', scheduleUpdate)
      root.style.removeProperty('--app-viewport-height')
      delete root.dataset.keyboardOpen
    }
  }, [])
}

export default useViewportHeight
