import { useSyncExternalStore } from 'react'
import { MOBILE_BREAKPOINT_PX } from '../lib/responsive.js'

const MOBILE_QUERY = `(max-width: ${MOBILE_BREAKPOINT_PX}px)`

function subscribe(callback) {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return () => {}
  }
  const mql = window.matchMedia(MOBILE_QUERY)
  if (typeof mql.addEventListener === 'function') {
    mql.addEventListener('change', callback)
    return () => mql.removeEventListener('change', callback)
  }
  mql.addListener(callback)
  return () => mql.removeListener(callback)
}

function getSnapshot() {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false
  return window.matchMedia(MOBILE_QUERY).matches
}

function getServerSnapshot() {
  return false
}

/**
 * Returns true on phone-sized viewports (<= 767px). Used to collapse the
 * composer's secondary controls behind a More button and use touch sizing.
 */
export function useIsMobile() {
  return useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot)
}

export default useIsMobile
