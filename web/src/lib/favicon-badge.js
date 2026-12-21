/**
 * Favicon badge + document title helpers. The pure count/format functions are
 * safe to import under `node --test`; DOM work only runs in the browser.
 */

export const FAVICON_BASE_ICON_URL = '/actforce-logo-a0.svg'
export const FAVICON_BADGE_MAX_COUNT = 99

export const FAVICON_BADGE_COLORS = Object.freeze({
  awaiting: '#d97706',
  unread: '#0891b2',
  running: '#2563eb',
})

function cleanCount(value) {
  const number = Number(value)
  if (!Number.isFinite(number)) return 0
  return Math.max(0, Math.floor(number))
}

function toIdSet(value) {
  if (value instanceof Set) return new Set([...value].map((id) => String(id)))
  if (Array.isArray(value)) return new Set(value.map((id) => String(id)))
  return new Set()
}

/**
 * Count unread markers plus hidden-tab completions, without double-counting an
 * id that is already in the persisted unread set.
 */
export function countFaviconUnread(unreadSessionIds, hiddenFinishedSessionIds) {
  const unread = toIdSet(unreadSessionIds)
  const hidden = toIdSet(hiddenFinishedSessionIds)
  if (hidden.size === 0) return unread.size
  let extra = 0
  for (const id of hidden) {
    if (!unread.has(id)) extra += 1
  }
  return unread.size + extra
}

export function getFaviconBadge(counts = {}) {
  const awaiting = cleanCount(counts.awaiting)
  const unread = cleanCount(counts.unread)
  const running = cleanCount(counts.running)
  const attention = awaiting + unread
  if (attention > 0) {
    return {
      kind: awaiting > 0 ? 'awaiting' : 'unread',
      count: Math.min(attention, FAVICON_BADGE_MAX_COUNT),
    }
  }
  if (running > 0) {
    return {
      kind: 'running',
      count: Math.min(running, FAVICON_BADGE_MAX_COUNT),
    }
  }
  return null
}

export function faviconBadgeKey(badge) {
  return badge ? `${badge.kind}:${badge.count}` : 'none'
}

export function formatDocumentTitle(baseTitle, counts = {}) {
  const base = String(baseTitle || '').trim() || 'ActForce'
  const awaiting = cleanCount(counts.awaiting)
  const unread = cleanCount(counts.unread)
  const running = cleanCount(counts.running)
  const attention = awaiting + unread
  if (attention > 0) {
    const label = attention > FAVICON_BADGE_MAX_COUNT
      ? `${FAVICON_BADGE_MAX_COUNT}+`
      : String(attention)
    return `(${label}) ${base}`
  }
  if (running > 0) return `● ${base}`
  return base
}

// ── Browser state (guarded so importing this module in node is safe) ────────

let baseTitle = typeof document !== 'undefined' ? document.title : 'ActForce'
let lastTitleCounts = {}
let baseFaviconHref = null
let currentBadge = null
let currentBadgeKey = 'none'
let drawSeq = 0
let baseImage = null
let baseImageSrc = null
let baseImageLoader = null
const originalIconHrefs = new Map()

function getIconLinks() {
  if (typeof document === 'undefined') return []
  return [...document.querySelectorAll('link[rel~="icon"]')]
}

function ensureIconLink(href) {
  if (typeof document === 'undefined') return []
  let links = getIconLinks()
  if (!links.length) {
    const link = document.createElement('link')
    link.rel = 'icon'
    document.head.appendChild(link)
    links = [link]
  }
  if (href) {
    for (const link of links) {
      link.href = href
      originalIconHrefs.set(link, href)
    }
  }
  return links
}

function applyTitle() {
  if (typeof document === 'undefined') return
  const next = formatDocumentTitle(baseTitle, lastTitleCounts)
  if (document.title !== next) document.title = next
}

export function setBaseDocumentTitle(title) {
  if (typeof title !== 'string' || !title.trim()) return
  baseTitle = title.trim()
  applyTitle()
}

export function syncDocumentTitle(title, counts = {}) {
  if (typeof title === 'string' && title.trim()) baseTitle = title.trim()
  lastTitleCounts = {
    awaiting: cleanCount(counts.awaiting),
    unread: cleanCount(counts.unread),
    running: cleanCount(counts.running),
  }
  applyTitle()
}

function notifyIconLinks(href) {
  for (const link of getIconLinks()) link.href = href
}

function loadBaseImage(src) {
  if (!src || typeof Image === 'undefined') return Promise.resolve(null)
  if (baseImage && baseImageSrc === src) return Promise.resolve(baseImage)
  if (baseImageLoader && baseImageSrc === src) return baseImageLoader
  baseImageSrc = src
  baseImageLoader = new Promise((resolve) => {
    const image = new Image()
    image.onload = () => {
      baseImage = image
      resolve(image)
    }
    image.onerror = () => resolve(null)
    image.src = src
  })
  return baseImageLoader
}

async function drawBadgedIcon(badge, key) {
  if (typeof document === 'undefined') return
  const baseSrc = baseFaviconHref || FAVICON_BASE_ICON_URL
  const image = await loadBaseImage(baseSrc)
  if (currentBadgeKey !== key) return
  const size = 192
  const canvas = document.createElement('canvas')
  canvas.width = size
  canvas.height = size
  const context = canvas.getContext('2d')
  if (!context) return
  context.clearRect(0, 0, size, size)
  if (image) {
    context.drawImage(image, 0, 0, size, size)
  } else {
    context.fillStyle = '#1f2937'
    context.beginPath()
    context.arc(size / 2, size / 2, size * 0.42, 0, Math.PI * 2)
    context.fill()
  }
  const hasCount = badge.count > 1
  const radius = hasCount ? 56 : 42
  const centerX = size - radius - 10
  const centerY = radius + 10
  context.beginPath()
  context.arc(centerX, centerY, radius, 0, Math.PI * 2)
  context.fillStyle = FAVICON_BADGE_COLORS[badge.kind] || '#2563eb'
  context.fill()
  context.lineWidth = 10
  context.strokeStyle = '#ffffff'
  context.stroke()
  if (hasCount) {
    context.fillStyle = '#ffffff'
    context.font = `bold ${badge.count > 9 ? 56 : 68}px system-ui, sans-serif`
    context.textAlign = 'center'
    context.textBaseline = 'middle'
    context.fillText(String(badge.count), centerX, centerY + 4)
  }
  if (currentBadgeKey !== key) return
  const url = canvas.toDataURL('image/png')
  notifyIconLinks(url)
}

export function setBaseFavicon(href) {
  if (typeof href !== 'string' || !href.trim()) return
  baseFaviconHref = href.trim()
  const links = ensureIconLink(baseFaviconHref)
  if (!links.length) return
  if (!currentBadge) {
    notifyIconLinks(baseFaviconHref)
    return
  }
  // Base changed while a badge is displayed: reload and redraw.
  baseImage = null
  baseImageLoader = null
  baseImageSrc = null
  const key = currentBadgeKey
  drawSeq += 1
  const seq = drawSeq
  if (seq > 0) void drawBadgedIcon(currentBadge, key)
}

export function syncFaviconBadge(counts = {}) {
  if (typeof document === 'undefined') return
  const badge = getFaviconBadge(counts)
  const key = faviconBadgeKey(badge)
  if (key === currentBadgeKey) return
  currentBadgeKey = key
  currentBadge = badge
  drawSeq += 1
  if (!badge) {
    for (const link of getIconLinks()) {
      const href = originalIconHrefs.get(link) || baseFaviconHref || FAVICON_BASE_ICON_URL
      link.href = href
    }
    return
  }
  const links = ensureIconLink(baseFaviconHref)
  if (links.length) {
    for (const link of links) {
      if (!baseFaviconHref && !originalIconHrefs.has(link)) {
        originalIconHrefs.set(link, link.href)
      }
    }
    if (!baseFaviconHref) {
      const firstHref = originalIconHrefs.get(links[0])
      if (firstHref) baseFaviconHref = firstHref
    }
  }
  void drawBadgedIcon(badge, key)
}
