import assert from 'node:assert/strict'
import test from 'node:test'
import {
  formatAtMention,
  insertAtCompletion,
  isBrowseQuery,
  joinBrowsePath,
  parseAtToken,
  splitBrowseQuery,
} from './at-path.js'

test('parses @ tokens only at word boundaries and respects the caret', () => {
  assert.deepEqual(parseAtToken('@src', 4), {
    start: 0,
    end: 4,
    raw: '@src',
    query: 'src',
    quoted: false,
  })
  assert.equal(parseAtToken('hello @src/main.rs', 18).query, 'src/main.rs')
  assert.equal(parseAtToken('email@example.com', 17), null)
  assert.equal(parseAtToken('@foo ', 5), null)
  assert.equal(parseAtToken('hello @src/main.rs tail', 10).query, 'src')
  assert.equal(parseAtToken('look @../pkg/file').query, '../pkg/file')
  assert.equal(parseAtToken('look @/tmp/file').query, '/tmp/file')
})

test('parses quoted @ tokens with spaces', () => {
  const token = parseAtToken('open @"My Folder/file.txt"', 26)
  assert.equal(token.start, 5)
  assert.equal(token.query, 'My Folder/file.txt')
  assert.equal(token.quoted, true)
  // Closed quote is part of the token so insertion replaces it cleanly.
  assert.equal(token.end, 26)

  const open = parseAtToken('open @"My Folder/co', 20)
  assert.equal(open.quoted, true)
  assert.equal(open.query, 'My Folder/co')
})

test('splits browse queries into directory and prefix', () => {
  assert.equal(isBrowseQuery('src'), false)
  assert.equal(isBrowseQuery('src/co'), true)
  assert.equal(isBrowseQuery('../pkg'), true)
  assert.equal(isBrowseQuery('~/Docs'), true)
  assert.equal(isBrowseQuery('/tmp/a'), true)
  assert.equal(isBrowseQuery('..'), true)

  assert.deepEqual(splitBrowseQuery('src/co'), {
    dir: 'src', prefix: 'co', baseDir: 'src/', sep: '/',
  })
  assert.deepEqual(splitBrowseQuery('../pkg/ma'), {
    dir: '../pkg', prefix: 'ma', baseDir: '../pkg/', sep: '/',
  })
  assert.deepEqual(splitBrowseQuery('/tmp/a'), {
    dir: '/tmp', prefix: 'a', baseDir: '/tmp/', sep: '/',
  })
  assert.deepEqual(splitBrowseQuery('~/Doc'), {
    dir: '~', prefix: 'Doc', baseDir: '~/', sep: '/',
  })
  assert.deepEqual(splitBrowseQuery('..'), {
    dir: '..', prefix: '', baseDir: '../', sep: '/',
  })
  assert.equal(joinBrowsePath('src/', 'main.rs', false), 'src/main.rs')
  assert.equal(joinBrowsePath('src/', 'nested', true), 'src/nested/')
  assert.equal(joinBrowsePath('../', 'pkg', true), '../pkg/')
})

test('inserts completions with quoting and keeps caret after insertion', () => {
  const plain = parseAtToken('check @sr', 9)
  const edited = insertAtCompletion('check @sr', plain, 'src/main.rs', { appendSpace: true })
  assert.equal(edited.value, 'check @src/main.rs ')
  assert.equal(edited.start, edited.value.length)
  assert.equal(edited.end, edited.value.length)

  const spaced = parseAtToken('check @"My Fo', 14)
  const quoted = insertAtCompletion('check @"My Fo', spaced, 'My Folder/', { appendSpace: false })
  assert.equal(quoted.value, 'check @"My Folder/"')
  assert.equal(quoted.start, quoted.value.length)

  // Inserting before existing text preserves the trailing text and caret.
  const middle = parseAtToken('ask @sr about it', 7)
  const replaced = insertAtCompletion('ask @sr about it', middle, 'src/lib.rs', { appendSpace: true })
  assert.equal(replaced.value, 'ask @src/lib.rs  about it')
  assert.equal(replaced.start, 'ask @src/lib.rs '.length)
  assert.equal(formatAtMention('a b.txt'), '@"a b.txt"')
  assert.equal(formatAtMention('a.txt'), '@a.txt')
})
