import assert from 'node:assert/strict'
import test from 'node:test'
import { fuzzyFilter, fuzzyScore } from './file-fuzzy.js'

test('fuzzyScore ranks substring and basename matches above subsequences', () => {
  assert.equal(fuzzyScore('', 'src/main.rs'), 0)
  assert.ok(fuzzyScore('main', 'src/main.rs') > fuzzyScore('mnr', 'src/main.rs'))
  assert.ok(fuzzyScore('main', 'src/main.rs') > fuzzyScore('main', 'src/domain.rs'))
  assert.ok(fuzzyScore('mn', 'src/main.rs') > 0)
  assert.equal(fuzzyScore('zzz', 'src/main.rs'), -1)
})

test('fuzzyFilter filters non-matches and keeps input order on ties', () => {
  const items = [
    { path: 'src/main.rs' },
    { path: 'README.md' },
    { path: 'src/lib.rs' },
  ]
  assert.deepEqual(
    fuzzyFilter(items, 'sr', (item) => item.path).map((item) => item.path),
    ['src/main.rs', 'src/lib.rs'],
  )
  assert.deepEqual(
    fuzzyFilter(items, '', (item) => item.path).map((item) => item.path),
    ['src/main.rs', 'README.md', 'src/lib.rs'],
  )
  assert.deepEqual(fuzzyFilter(items, 'nope', (item) => item.path), [])
})
