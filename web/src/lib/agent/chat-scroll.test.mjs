import assert from 'node:assert/strict'
import test from 'node:test'
import {
  captureScrollAnchor,
  computeRestoreScrollTop,
  createScrollPositionStore,
  isNearBottom,
  isScrollAtTail,
  normalizeScrollAnchor,
  pickAnchorEntry,
  resolveFoldAnchorScroll,
} from './chat-scroll.js'

const entries = [
  { entryId: 'e1', top: -200, bottom: 100 },
  { entryId: 'e2', top: 120, bottom: 300 },
  { entryId: 'e3', top: 320, bottom: 600 },
]

test('near-bottom detection and entry picking', () => {
  assert.equal(isNearBottom({ scrollTop: 900, scrollHeight: 1200, clientHeight: 300 }), true)
  assert.equal(isNearBottom({ scrollTop: 500, scrollHeight: 1200, clientHeight: 300 }), false)
  const picked = pickAnchorEntry(entries, 0, 400)
  assert.equal(picked.entryId, 'e1')
  assert.equal(pickAnchorEntry(entries.slice(1), 0, 400).entryId, 'e2')
})

test('captures atBottom or entryId + offset and restores the same anchor', () => {
  const bottom = captureScrollAnchor({ atBottom: true, scrollTop: 900 })
  assert.deepEqual(bottom, { atBottom: true, entryId: null, offset: 0, scrollTop: null })
  assert.equal(computeRestoreScrollTop(bottom, { maxScrollTop: 1234 }), 1234)

  const anchor = captureScrollAnchor({
    entries,
    viewportTop: 50,
    viewportBottom: 450,
    atBottom: false,
    scrollTop: 300,
  })
  assert.equal(anchor.entryId, 'e1')
  assert.equal(anchor.offset, -250)

  // Simulate scrolling down by 100px: same entry is now at top -250.
  const shifted = entries.map((entry) => ({
    ...entry,
    top: entry.top - 100,
    bottom: entry.bottom - 100,
  }))
  const restored = computeRestoreScrollTop(anchor, {
    scrollTop: 400,
    viewportTop: 50,
    entries: shifted,
    maxScrollTop: 2000,
  })
  assert.equal(restored, 300)
  assert.equal(computeRestoreScrollTop({ atBottom: false, entryId: 'missing', offset: 0 }, {
    maxScrollTop: 1000,
  }), null)
})

test('scroll position store keeps per-session anchors and falls back to scrollTop', () => {
  const store = createScrollPositionStore({ maxEntries: 2 })
  store.set('s1', { atBottom: false, entryId: 'e1', offset: 12, scrollTop: 50 })
  store.set('s2', { atBottom: true })
  assert.equal(store.get('s1').entryId, 'e1')
  store.set('s3', { atBottom: false, entryId: 'e3', offset: 0 })
  assert.equal(store.get('s2'), null)
  assert.equal(store.size, 2)
  assert.deepEqual(
    normalizeScrollAnchor({ atBottom: false, entryId: null, offset: 0, scrollTop: 42 }),
    { atBottom: false, entryId: null, offset: 0, scrollTop: 42 },
  )
})

test('isScrollAtTail uses the shared tail tolerance', () => {
  assert.equal(isScrollAtTail(700, 300, 1000), true)
  assert.equal(isScrollAtTail(690, 300, 1000), false)
  assert.equal(isScrollAtTail(695, 300, 1000), true)
  assert.equal(isScrollAtTail(695, 300, 1000, 2), false)
})

test('resolveFoldAnchorScroll keeps the anchored element at its offset', () => {
  // The anchor moved down by 40px after expansion: scroll follows it.
  assert.equal(resolveFoldAnchorScroll(200, 100, 140), 240)
  // Collapsing moves it up by 40px: scroll back up, clamped at 0.
  assert.equal(resolveFoldAnchorScroll(20, 100, 60), 0)
  assert.equal(resolveFoldAnchorScroll(200, 100, 60), 160)
})

