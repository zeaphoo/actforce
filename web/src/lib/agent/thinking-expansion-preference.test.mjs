import assert from 'node:assert/strict'
import test from 'node:test'

import {
  isThinkingExpandedByDefault,
  setThinkingExpandedByDefault,
  THINKING_EXPANDED_EVENT,
} from './thinking-expansion-preference.js'

function installWindow() {
  const store = new Map()
  const listeners = new Set()
  const fakeWindow = {
    localStorage: {
      getItem: (key) => (store.has(key) ? store.get(key) : null),
      setItem: (key, value) => store.set(key, String(value)),
      removeItem: (key) => store.delete(key),
    },
    addEventListener: (_type, handler) => listeners.add(handler),
    removeEventListener: (_type, handler) => listeners.delete(handler),
    dispatchEvent: (event) => {
      for (const handler of listeners) handler(event)
      return true
    },
  }
  globalThis.window = fakeWindow
  return { fakeWindow, listeners, store }
}

test('defaults to collapsed when no preference is stored', () => {
  installWindow()
  assert.equal(isThinkingExpandedByDefault(), false)
})

test('persists the preference and notifies listeners on change', () => {
  const { store } = installWindow()
  let notified = 0
  globalThis.window.addEventListener(THINKING_EXPANDED_EVENT, () => notified++)

  setThinkingExpandedByDefault(true)
  assert.equal(isThinkingExpandedByDefault(), true)
  assert.equal(store.get('actforce-thinking-expanded'), 'true')
  assert.equal(notified, 1)

  setThinkingExpandedByDefault(false)
  assert.equal(isThinkingExpandedByDefault(), false)
  assert.equal(store.get('actforce-thinking-expanded'), 'false')
  assert.equal(notified, 2)
})

test('falls back to collapsed when accessing window.localStorage throws', () => {
  const { fakeWindow } = installWindow()
  Object.defineProperty(fakeWindow, 'localStorage', {
    get() { throw new DOMException('blocked', 'SecurityError') },
  })
  let notified = 0
  fakeWindow.addEventListener(THINKING_EXPANDED_EVENT, () => notified++)

  assert.equal(isThinkingExpandedByDefault(), false)
  assert.doesNotThrow(() => setThinkingExpandedByDefault(true))
  assert.equal(isThinkingExpandedByDefault(), false)
  assert.equal(notified, 0, 'nothing was saved, so nothing is announced')
})

test('returns false when window is unavailable (SSR)', () => {
  const original = globalThis.window
  delete globalThis.window
  try {
    assert.equal(isThinkingExpandedByDefault(), false)
    assert.doesNotThrow(() => setThinkingExpandedByDefault(true))
  } finally {
    if (original !== undefined) globalThis.window = original
  }
})
