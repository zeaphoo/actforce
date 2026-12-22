const STORAGE_KEY = 'actforce-thinking-expanded'

// Broadcast so already-mounted ThinkingBlock instances update when the
// preference changes in the settings panel.
export const THINKING_EXPANDED_EVENT = 'actforce-thinking-expanded-changed'

export function isThinkingExpandedByDefault() {
  if (typeof window === 'undefined') return false
  try {
    return window.localStorage.getItem(STORAGE_KEY) === 'true'
  } catch {
    return false
  }
}

export function setThinkingExpandedByDefault(expanded) {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.setItem(STORAGE_KEY, String(Boolean(expanded)))
  } catch {
    // Nothing was saved, so there is no change to announce.
    return
  }
  try {
    window.dispatchEvent(new Event(THINKING_EXPANDED_EVENT))
  } catch {
    // Environments without Event/window dispatch still keep the stored value.
  }
}
