// Small pure helpers shared by mobile layout hooks and components.

export const MOBILE_BREAKPOINT_PX = 767

// Smallest visual-viewport shrink that can only come from the on-screen
// keyboard. Safari toolbar and safe-area changes stay below this threshold.
export const KEYBOARD_MIN_HEIGHT_PX = 60

export function normalizeViewportHeight({ visualHeight, innerHeight } = {}) {
  const visual = Number(visualHeight)
  if (Number.isFinite(visual) && visual > 0) return Math.round(visual)
  const fallback = Number(innerHeight)
  if (Number.isFinite(fallback) && fallback > 0) return Math.round(fallback)
  return 0
}

export function shouldUseVisualViewportHeight({
  hasFocusedEditable = false,
  innerHeight,
  viewportHeight,
  viewportScale = 1,
  threshold = KEYBOARD_MIN_HEIGHT_PX,
} = {}) {
  if (!hasFocusedEditable) return false
  const inner = Number(innerHeight)
  const height = Number(viewportHeight)
  if (!Number.isFinite(inner) || !Number.isFinite(height) || height <= 0) return false
  const scale = Number.isFinite(Number(viewportScale)) && Number(viewportScale) > 0
    ? Number(viewportScale)
    : 1
  return inner / scale - height > threshold
}

export function composerMaxHeight(viewportHeight, { ratio = 0.3, min = 80 } = {}) {
  const height = Number(viewportHeight)
  if (!Number.isFinite(height) || height <= 0) return min
  return Math.max(min, Math.floor(height * ratio))
}

export function isMobileWidth(width, breakpoint = MOBILE_BREAKPOINT_PX) {
  const value = Number(width)
  if (!Number.isFinite(value)) return false
  return value <= breakpoint
}
