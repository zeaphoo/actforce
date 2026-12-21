import assert from 'node:assert/strict'
import test from 'node:test'
import {
  KEYBOARD_MIN_HEIGHT_PX,
  composerMaxHeight,
  isMobileWidth,
  normalizeViewportHeight,
  shouldUseVisualViewportHeight,
} from './responsive.js'

test('normalizes viewport height preferring visualViewport and falling back to innerHeight', () => {
  assert.equal(normalizeViewportHeight({ visualHeight: 512.4, innerHeight: 800 }), 512)
  assert.equal(normalizeViewportHeight({ visualHeight: 0, innerHeight: 700.6 }), 701)
  assert.equal(normalizeViewportHeight({ visualHeight: null, innerHeight: 640 }), 640)
  assert.equal(normalizeViewportHeight({}), 0)
})

test('detects a keyboard shrink only for a focused editable and non-zoomed viewport', () => {
  assert.equal(shouldUseVisualViewportHeight({
    hasFocusedEditable: true,
    innerHeight: 800,
    viewportHeight: 420,
    viewportScale: 1,
  }), true)
  assert.equal(shouldUseVisualViewportHeight({
    hasFocusedEditable: false,
    innerHeight: 800,
    viewportHeight: 420,
    viewportScale: 1,
  }), false)
  // Toolbar/safe-area shrink smaller than threshold is not a keyboard.
  assert.equal(shouldUseVisualViewportHeight({
    hasFocusedEditable: true,
    innerHeight: 800,
    viewportHeight: 800 - KEYBOARD_MIN_HEIGHT_PX,
    viewportScale: 1,
  }), false)
  // Zoomed pages shrink visualViewport without a keyboard.
  assert.equal(shouldUseVisualViewportHeight({
    hasFocusedEditable: true,
    innerHeight: 800,
    viewportHeight: 400,
    viewportScale: 2,
  }), false)
})

test('composer max height scales with viewport and never drops below the minimum', () => {
  assert.equal(composerMaxHeight(800), 240)
  assert.equal(composerMaxHeight(300), 90)
  assert.equal(composerMaxHeight(200), 80)
  assert.equal(composerMaxHeight(0), 80)
  assert.equal(composerMaxHeight(800, { ratio: 0.25, min: 100 }), 200)
})

test('mobile breakpoint check is inclusive and guards invalid widths', () => {
  assert.equal(isMobileWidth(375), true)
  assert.equal(isMobileWidth(767), true)
  assert.equal(isMobileWidth(768), false)
  assert.equal(isMobileWidth('640'), true)
  assert.equal(isMobileWidth(undefined), false)
})
