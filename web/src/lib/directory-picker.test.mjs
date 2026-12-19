import assert from 'node:assert/strict'
import test from 'node:test'
import {
  directoryFilterText,
  filterDirectoryEntries,
  formatDirectoryModified,
  sortDirectoryEntries,
} from './directory-picker.js'

const entries = [
  { name: 'zeta', modifiedMs: 30 },
  { name: 'Alpha', modifiedMs: 20 },
  { name: 'beta', modifiedMs: 10 },
]

test('sorts folders by name or newest modification', () => {
  assert.deepEqual(
    sortDirectoryEntries(entries, 'name', 'en').map((entry) => entry.name),
    ['Alpha', 'beta', 'zeta'],
  )
  assert.deepEqual(
    sortDirectoryEntries(entries, 'modified', 'en').map((entry) => entry.name),
    ['zeta', 'Alpha', 'beta'],
  )
  assert.deepEqual(
    sortDirectoryEntries(
      [
        { name: 'b', modifiedMs: 5 },
        { name: 'a', modifiedMs: 5 },
      ],
      'modified',
      'en',
    ).map((entry) => entry.name),
    ['a', 'b'],
  )
})

test('formats today as a clock time and earlier years as a date', () => {
  const now = new Date(2026, 0, 2, 15, 0)
  assert.equal(formatDirectoryModified(new Date(2026, 0, 2, 9, 5).getTime(), 'en-US', now), '09:05 AM')
  assert.equal(formatDirectoryModified(new Date(2025, 10, 20, 9, 5).getTime(), 'en-US', now), '11/20/2025')
  assert.equal(formatDirectoryModified(null, 'en-US', now), '')
})

test('the path input filters the folder shown by the name being typed', () => {
  assert.equal(directoryFilterText('/home/me/pro', '/home/me'), 'pro')
  assert.equal(directoryFilterText('pro', '/home/me'), 'pro')
  assert.equal(directoryFilterText('/home/me/src/co', '/home/me'), 'src')
  assert.equal(directoryFilterText('co', '/home/me/src'), 'co')
  assert.equal(directoryFilterText('/home/me', '/home/me'), '')
  assert.equal(directoryFilterText('/home/me/', '/home/me'), '')
  assert.equal(directoryFilterText('', '/home/me'), '')
  assert.equal(directoryFilterText('/srv/other', '/home/me'), '')
  assert.equal(directoryFilterText('~/pro', '/home/me'), '')
  assert.equal(directoryFilterText('..', '/home/me'), '')
  assert.equal(directoryFilterText('/hom', '/'), 'hom')
  assert.equal(directoryFilterText('hom', '/'), 'hom')
  assert.equal(directoryFilterText('C:\\repo\\pr', 'C:\\repo'), 'pr')
  assert.equal(directoryFilterText('C:\\repo', 'C:\\repo'), '')
  assert.equal(directoryFilterText('C:\\other', 'C:\\repo'), '')
})

test('filtering folders is case-insensitive and keeps the chosen order', () => {
  assert.deepEqual(
    filterDirectoryEntries(entries, 'AL').map((entry) => entry.name),
    ['Alpha'],
  )
  assert.deepEqual(
    filterDirectoryEntries(entries, 'et').map((entry) => entry.name),
    ['zeta', 'beta'],
  )
  assert.deepEqual(
    filterDirectoryEntries(entries, 'B').map((entry) => entry.name),
    ['beta'],
  )
  assert.deepEqual(
    filterDirectoryEntries(entries, '').map((entry) => entry.name),
    ['zeta', 'Alpha', 'beta'],
  )
  assert.deepEqual(filterDirectoryEntries(entries, 'nope'), [])
  const copy = filterDirectoryEntries(entries, '')
  assert.notEqual(copy, entries)
})
