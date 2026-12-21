import assert from 'node:assert/strict'
import test from 'node:test'

import { buildQuotedSelection, isQuoteKey, quoteSeparator } from './quoted-selection.js'

test('buildQuotedSelection turns selected lines into a Markdown blockquote', () => {
  assert.equal(buildQuotedSelection('hello\nworld'), '> hello\n> world\n\n')
  assert.equal(buildQuotedSelection('  spaced  '), '> spaced\n\n')
})

test('quoteSeparator starts the quote in its own paragraph', () => {
  assert.equal(quoteSeparator(''), '')
  assert.equal(quoteSeparator('   '), '')
  assert.equal(quoteSeparator('text'), '\n\n')
  assert.equal(quoteSeparator('text\n'), '\n')
  assert.equal(quoteSeparator('text\n\n'), '')
})

test('isQuoteKey ignores fields, modifiers and repeats', () => {
  const base = {
    key: 'q',
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    repeat: false,
    target: null,
  }
  assert.equal(isQuoteKey(base), true)
  assert.equal(isQuoteKey({ ...base, key: 'Q' }), true)
  assert.equal(isQuoteKey({ ...base, key: 'x' }), false)
  assert.equal(isQuoteKey({ ...base, ctrlKey: true }), false)
  assert.equal(isQuoteKey({ ...base, repeat: true }), false)
  assert.equal(isQuoteKey({
    ...base,
    target: { closest: (selector) => selector.includes('textarea') },
  }), false)
})
