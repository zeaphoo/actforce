/**
 * Local notification/sound preferences. Stored in localStorage so they work
 * without a backend round-trip and stay in sync across tabs.
 */

export const NOTIFICATIONS_ENABLED_KEY = 'actforce:notifications:enabled'
export const SOUND_ENABLED_KEY = 'actforce:notifications:sound'
export const NOTIFICATION_PREFS_EVENT = 'actforce:notification-preferences'

function readBool(key, fallback = true) {
  try {
    if (typeof localStorage === 'undefined') return fallback
    const stored = localStorage.getItem(key)
    if (stored === null) return fallback
    return stored === 'true'
  } catch {
    return fallback
  }
}

function writeBool(key, value) {
  try {
    if (typeof localStorage !== 'undefined') {
      localStorage.setItem(key, String(Boolean(value)))
    }
  } catch {
    // Browser storage is best-effort.
  }
  try {
    if (typeof window !== 'undefined' && typeof CustomEvent !== 'undefined') {
      window.dispatchEvent(new CustomEvent(NOTIFICATION_PREFS_EVENT, {
        detail: { key, value: Boolean(value) },
      }))
    }
  } catch {
    // Ignore environments without window/events.
  }
}

export function getNotificationsEnabled() {
  return readBool(NOTIFICATIONS_ENABLED_KEY, true)
}

export function setNotificationsEnabled(enabled) {
  writeBool(NOTIFICATIONS_ENABLED_KEY, enabled)
}

export function getSoundEnabled() {
  return readBool(SOUND_ENABLED_KEY, true)
}

export function setSoundEnabled(enabled) {
  writeBool(SOUND_ENABLED_KEY, enabled)
}

export function subscribeNotificationPreferences(listener) {
  if (typeof window === 'undefined' || typeof listener !== 'function') {
    return () => {}
  }
  const onPreferences = (event) => listener(event?.detail || null)
  const onStorage = (event) => {
    if (event?.key === NOTIFICATIONS_ENABLED_KEY || event?.key === SOUND_ENABLED_KEY) {
      listener({ key: event.key, value: event.newValue === 'true' })
    }
  }
  window.addEventListener(NOTIFICATION_PREFS_EVENT, onPreferences)
  window.addEventListener('storage', onStorage)
  return () => {
    window.removeEventListener(NOTIFICATION_PREFS_EVENT, onPreferences)
    window.removeEventListener('storage', onStorage)
  }
}
