import assert from 'node:assert/strict'
import test from 'node:test'
import {
  SEARCH_QUERY_MAX,
  buildSearchTarget,
  buildSessionSearchUrl,
  findMessageIndexForTarget,
  isSearchableQuery,
  normalizeSessionSearchHit,
  normalizeSessionSearchResponse,
  parseSearchTerms,
  resolveLocateTarget,
  snippetSegments,
  splitHighlightParts,
  targetBelongsToThread,
} from './session-search.js'

test('parses quoted phrases and unicode terms like the backend', () => {
  assert.deepEqual(parseSearchTerms('alpha beta'), ['alpha', 'beta'])
  assert.deepEqual(parseSearchTerms('alpha\u3000beta'), ['alpha', 'beta'])
  assert.deepEqual(parseSearchTerms('"alpha beta" gamma'), ['alpha beta', 'gamma'])
  assert.deepEqual(parseSearchTerms('foo"bar'), ['foo"bar'])
  assert.deepEqual(parseSearchTerms('"中文 片段" 搜索'), ['中文 片段', '搜索'])
  assert.deepEqual(parseSearchTerms('""'), [])
})

test('normalizes search queries, urls and length validation', () => {
  assert.equal(isSearchableQuery('   '), false)
  assert.equal(isSearchableQuery('  needle  '), true)
  assert.equal(isSearchableQuery('中'.repeat(SEARCH_QUERY_MAX)), true)
  assert.equal(isSearchableQuery('中'.repeat(SEARCH_QUERY_MAX + 1)), false)
  assert.equal(buildSessionSearchUrl(' 中文 片段 '), '/api/sessions/search?q=%E4%B8%AD%E6%96%87%20%E7%89%87%E6%AE%B5')
})

test('normalizes server hits and response shapes', () => {
  const response = normalizeSessionSearchResponse({
    query: 'needle',
    truncated: true,
    results: [
      {
        sessionId: 's1',
        title: 'Planning',
        entryId: 'u1',
        blockIndex: 2,
        role: 'assistant',
        before: '...before ',
        match: 'NEEDLE',
        after: ' after...',
        snippet: '...before NEEDLE after...',
        modified: '2026-01-01T00:00:00.000Z',
        cwd: '/repo',
      },
      { sessionId: '', title: 'drop me' },
      { session: { id: 's2', name: 'Nested' }, match_text: 'x', block_index: 1 },
    ],
  }, 'fallback')
  assert.equal(response.query, 'needle')
  assert.equal(response.truncated, true)
  assert.equal(response.results.length, 2)
  const first = response.results[0]
  assert.equal(first.sessionId, 's1')
  assert.equal(first.matchText, 'NEEDLE')
  assert.equal(first.blockIndex, 2)
  assert.equal(first.titleMatch, false)
  assert.equal(first.updatedAt, '2026-01-01T00:00:00.000Z')
  assert.equal(first.projectName, null)

  const nested = response.results[1]
  assert.equal(nested.sessionId, 's2')
  assert.equal(nested.title, 'Nested')
  assert.equal(nested.matchText, 'x')
  assert.equal(nested.blockIndex, 1)

  const titleHit = normalizeSessionSearchHit({ sessionId: 's3', titleMatch: true, blockIndex: null })
  assert.equal(titleHit.titleMatch, true)
  assert.equal(titleHit.blockIndex, null)
  assert.equal(normalizeSessionSearchHit({ sessionId: 's4', title: '', session: { firstMessage: '(no messages)' } }).title, '')
})

test('builds and resolves locate targets, and finds loaded messages', () => {
  const target = buildSearchTarget({
    sessionId: 's1',
    entryId: 'a1',
    blockIndex: 2,
    titleMatch: false,
  })
  assert.deepEqual(target, {
    sessionId: 's1',
    entryId: 'a1',
    blockIndex: 2,
    titleMatch: false,
  })
  assert.equal(buildSearchTarget({ sessionId: '' }), null)

  const resolved = resolveLocateTarget({
    sessionId: 's1',
    entryId: ' ',
    blockIndex: -1,
    titleMatch: true,
    nonce: 42,
  })
  assert.deepEqual(resolved, {
    sessionId: 's1',
    entryId: null,
    blockIndex: null,
    titleMatch: true,
    query: '',
    nonce: '42',
  })
  assert.equal(resolveLocateTarget(null), null)
  assert.equal(resolveLocateTarget({ entryId: 'x' }), null)

  assert.equal(targetBelongsToThread(target, 's1'), true)
  assert.equal(targetBelongsToThread(target, 's2'), false)

  const messages = [
    { role: 'user', entryId: 'u1' },
    { role: 'assistant' },
    { role: 'user' },
  ]
  assert.equal(findMessageIndexForTarget(messages, ['u1', 'a1', 'u2'], target), 1)
  assert.equal(findMessageIndexForTarget(messages, ['u1', 'a1', 'u2'], { entryId: 'missing' }), -1)
  assert.equal(findMessageIndexForTarget(messages, ['u1'], { entryId: null }), -1)
})

test('highlights query terms and respects server match boundaries', () => {
  assert.deepEqual(
    splitHighlightParts('Alpha beta ALPHA', ['alpha']),
    [
      { text: 'Alpha', match: true },
      { text: ' beta ', match: false },
      { text: 'ALPHA', match: true },
    ],
  )
  assert.deepEqual(
    splitHighlightParts('nothing here', ['needle']),
    [{ text: 'nothing here', match: false }],
  )

  assert.deepEqual(
    snippetSegments({
      before: '...before ',
      matchText: 'NEEDLE',
      after: ' after...',
      snippet: '...before NEEDLE after...',
    }),
    [
      { text: '...before ', match: false },
      { text: 'NEEDLE', match: true },
      { text: ' after...', match: false },
    ],
  )

  assert.deepEqual(
    snippetSegments({ snippet: 'a 中文 片段 b' }, '"中文 片段"'),
    [
      { text: 'a ', match: false },
      { text: '中文 片段', match: true },
      { text: ' b', match: false },
    ],
  )
})
