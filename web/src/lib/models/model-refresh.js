/**
 * Opportunity-based model-list freshness (ActForce §D11/D14).
 *
 * The server owns provider TTL, failure backoff and single-flight. The client
 * only coalesces trigger bursts: at most one request in flight and a minimum
 * 10 second gap between automatic triggers. A `changed=true` response
 * dispatches `actforce:models-refreshed` and bridges the legacy catalog event.
 */

import { notifyModelCatalogChanged, refreshModels } from '../llm.js'

export const MODELS_REFRESHED_EVENT = 'actforce:models-refreshed'
export const MIN_MODELS_REFRESH_INTERVAL_MS = 10_000

const localListeners = new Set()
let lastTriggeredAt = -Infinity
let inFlight = null

/** Test helper / hard reset; not needed in normal UI code. */
export function resetModelRefreshState() {
  lastTriggeredAt = -Infinity
  inFlight = null
}

function dispatchToLocalListeners() {
  for (const listener of [...localListeners]) {
    try {
      listener()
    } catch {
      // Listener failures must not break refresh flow.
    }
  }
}

export function dispatchModelsRefreshed() {
  if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
    try {
      window.dispatchEvent(new Event(MODELS_REFRESHED_EVENT))
    } catch {
      // Fall through to in-module listeners.
    }
  }
  dispatchToLocalListeners()
}

/**
 * Ask the server to refresh stale providers in the background.
 * Resolves true only when at least one provider's model list actually changed.
 *
 * @param {{
 *   force?: boolean,
 *   fetchImpl?: Function,
 *   now?: () => number,
 *   clock?: () => number,
 *   minIntervalMs?: number,
 *   timeoutMs?: number,
 *   signal?: AbortSignal
 * }} [options]
 */
export function requestStaleModelRefresh(options = {}) {
  const {
    force = false,
    fetchImpl,
    now = options.clock || (() => Date.now()),
    minIntervalMs = MIN_MODELS_REFRESH_INTERVAL_MS,
    timeoutMs,
    signal,
  } = options

  if (inFlight) return inFlight
  if (!fetchImpl && typeof fetch === 'undefined') return Promise.resolve(false)

  const current = Number(now())
  const last = Number(lastTriggeredAt)
  if (!force && Number.isFinite(current) && Number.isFinite(last)
    && current - last < Math.max(0, Number(minIntervalMs) || 0)) {
    return Promise.resolve(false)
  }
  lastTriggeredAt = Number.isFinite(current) ? current : Date.now()

  const body = { stale: true, ...(force ? { force: true } : {}) }
  const request = (async () => {
    try {
      const data = await refreshModels(body, {
        ...(fetchImpl ? { fetchImpl } : {}),
        ...(signal ? { signal } : {}),
        ...(timeoutMs !== undefined ? { timeoutMs } : {}),
      })
      const changed = Boolean(data && data.changed === true)
      if (changed) {
        dispatchModelsRefreshed()
        try {
          notifyModelCatalogChanged()
        } catch {
          // Catalog event bridge is best-effort.
        }
      }
      return changed
    } catch {
      return false
    }
  })()

  inFlight = request
  void request.finally(() => {
    if (inFlight === request) inFlight = null
  })
  return request
}

/** Subscribe to completed background refreshes that changed the model list. */
export function onModelsRefreshed(listener) {
  if (typeof listener !== 'function') return () => {}
  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    const handler = () => listener()
    window.addEventListener(MODELS_REFRESHED_EVENT, handler)
    return () => window.removeEventListener(MODELS_REFRESHED_EVENT, handler)
  }
  localListeners.add(listener)
  return () => localListeners.delete(listener)
}
