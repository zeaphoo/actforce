import assert from 'node:assert/strict'
import test from 'node:test'

import {
  MAX_SESSION_REFERENCES,
  MIN_REFERENCE_MAX_CHARS,
  SESSION_REFERENCE_TAG,
  TOTAL_REFERENCE_MAX_CHARS,
  buildReferenceBlock,
  canAddSessionReference,
  countSessionReferences,
  expandSessionReferences,
  expandSessionReferencesDetailed,
  extractHashQuery,
  fetchSessionReference,
  findSessionReferences,
  matchSessionCandidates,
  messageSegments,
  parseHashToken,
  referenceTitle,
  sessionReferenceToken,
  unreadableReferenceNote,
  unquotedBudgetNote,
  unquotedLimitNote,
} from './session-reference.js'

const ID = '11111111-2222-3333-4444-555555555555'
const ID2 = 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee'

const session = {
  id: ID,
  title: 'Fix the reconnect race',
  markdown: 'User: hi\n\nAssistant: hello',
  truncated: false,
}

const resolve = async (id) => (id === ID ? session : null)

test('the composer writes a compact token that survives the draft', () => {
  assert.equal(
    sessionReferenceToken({ id: ID, title: 'Fix the reconnect race' }),
    `[Fix the reconnect race](#session:${ID})`,
  )
  // A multi-line title (an unnamed session's first message) becomes one line,
  // and brackets become spaces so the token reads back.
  assert.equal(
    sessionReferenceToken({ id: ID, title: 'line one\nline [two]' }),
    `[line one line  two ](#session:${ID})`,
  )
  assert.equal(
    sessionReferenceToken({ id: ID, title: '   ' }),
    `[${ID.slice(0, 8)}](#session:${ID})`,
  )
  assert.equal(referenceTitle({ id: ID, title: '  ' }), ID.slice(0, 8))
})

test('backticks in the title never put a token inside a code span', () => {
  assert.equal(
    sessionReferenceToken({ id: ID, title: 'why does `npm run dev fail' }),
    `[why does  npm run dev fail](#session:${ID})`,
  )
  assert.equal(referenceTitle({ id: ID, title: ' a\n b ' }), 'a b')
})

test('a token inside code or escaped stays text', () => {
  const token = sessionReferenceToken({ id: ID, title: 'quoted' })
  for (const text of [
    '```\n' + token + '\n```',
    '~~~\n' + token + '\n~~~',
    'run `' + token + '` first',
    '    ' + token,
    '\\' + token,
  ]) {
    assert.equal(findSessionReferences(text)[0]?.protected, true, text)
  }
  assert.equal(findSessionReferences('see ' + token)[0]?.protected, false)
  // Alternate marker format without the leading # in the target still reads.
  const alternate = `[quoted](session:${ID})`
  assert.equal(findSessionReferences(alternate)[0]?.id, ID)
})

test('the # picker token parser respects boundaries, code and emails', () => {
  const token = parseHashToken('look at #fix now', 'look at #fix'.length)
  assert.deepEqual(token, {
    start: 8,
    end: 12,
    raw: '#fix',
    query: 'fix',
  })
  assert.equal(parseHashToken('hello #fi', 9)?.query, 'fi')
  // A token that already ended before the caret is not under it.
  assert.equal(parseHashToken('hello #fix now', 14), null)
  // Boundary, escaped, code and email-like forms stay plain text.
  assert.equal(parseHashToken('C#', 2), null)
  assert.equal(parseHashToken('user#tag', 8), null)
  assert.equal(parseHashToken('mail me at user#tag@example.com', 28), null)
  assert.equal(parseHashToken('#foo@example.com', 16), null)
  assert.equal(parseHashToken('\\#tag', 5), null)
  assert.equal(parseHashToken('`#tag`', 5), null)
  assert.equal(parseHashToken('```\n#tag\n```', 8), null)
  // Prefix helper used by the composer.
  assert.deepEqual(extractHashQuery('please check #ali'), {
    start: 13,
    end: 17,
    query: 'ali',
    raw: '#ali',
  })
  assert.equal(extractHashQuery('plain text'), null)
})

test('candidate matching filters by title, cwd or id and prefers the project', () => {
  const candidates = [
    { id: 's1', title: 'Reconnect race', cwd: '/work/other', updatedAt: '2026-01-02T00:00:00Z' },
    { id: 's2', title: 'Fix reconnect', cwd: '/work/here', updatedAt: '2026-01-01T00:00:00Z' },
    { id: 's3', title: 'Unrelated', cwd: '/work/here', updatedAt: '2026-01-03T00:00:00Z' },
    { id: 's1', title: 'Duplicate id', cwd: '/work/here' },
    { id: 's4', title: 'Alpha', cwd: '/work/here', updatedAt: '2026-01-04T00:00:00Z' },
  ]
  const matched = matchSessionCandidates(candidates, 'reconnect', { cwd: '/work/here' })
  assert.deepEqual(matched.map((item) => item.id), ['s2', 's1'])
  assert.equal(matched[0].cwd, '/work/here')
  // Empty query keeps order by same project then newest, deduped.
  const all = matchSessionCandidates(candidates, '', { cwd: '/work/here' })
  assert.deepEqual(all.map((item) => item.id), ['s4', 's3', 's2', 's1'])
  assert.equal(matchSessionCandidates(candidates, ID).length, 0)
  assert.equal(matchSessionCandidates(candidates, '', { limit: 2 }).length, 2)
  assert.equal(matchSessionCandidates(candidates, '', { excludeId: 's2' }).some((item) => item.id === 's2'), false)
})

test('sending expands each reference into the block the model reads', async () => {
  const token = sessionReferenceToken({ id: ID, title: 'quoted' })
  const sent = await expandSessionReferences(`Compare with\n\n${token}`, resolve)
  assert.ok(sent.startsWith(`Compare with\n\n<${SESSION_REFERENCE_TAG} `))
  assert.match(sent, new RegExp(`id="${ID}"`))
  assert.match(sent, /title="Fix the reconnect race"/)
  assert.match(sent, /truncated="false"/)
  assert.match(sent, /Quoted from an earlier conversation for background only/)
  assert.match(sent, /User: hi\n\nAssistant: hello\n<\/session-reference>$/)
})

test('an unreadable session is named, never dropped, and reports failure', async () => {
  const token = sessionReferenceToken({ id: ID, title: 'gone' })
  const sent = await expandSessionReferences(token, async () => null)
  assert.equal(sent, unreadableReferenceNote('gone'))
  assert.equal(sent, '(A referenced session could not be read: gone.)')

  const detailed = await expandSessionReferencesDetailed(token, async () => {
    throw new Error('boom')
  })
  assert.equal(detailed.failed.length, 1)
  assert.equal(detailed.failed[0].id, ID)
  assert.equal(detailed.expanded, 0)
  assert.match(detailed.text, /could not be read/)
})

test('the references share one budget, taken in order, with a 200 char floor', async () => {
  assert.equal(TOTAL_REFERENCE_MAX_CHARS, 60000)
  assert.equal(MIN_REFERENCE_MAX_CHARS, 200)
  const token = sessionReferenceToken({ id: ID, title: 'quoted' })
  const calls = []
  const sent = await expandSessionReferences(`${token}\n\n${token}`, async (id, maxChars) => {
    calls.push(maxChars)
    return session
  }, { maxChars: 300 })
  assert.equal(calls.length, 1, 'the second reference is not fetched once the floor is reached')
  assert.equal(calls[0], 300)
  assert.match(sent, /<session-reference /)
  assert.match(sent, /reference budget is used up: quoted\./)
  assert.equal(
    await expandSessionReferences(token, resolve, { maxChars: 150 }),
    unquotedBudgetNote('quoted'),
  )
  assert.ok(TOTAL_REFERENCE_MAX_CHARS > 300)
})

test('one message quotes at most eight sessions', async () => {
  assert.equal(MAX_SESSION_REFERENCES, 8)
  const tokens = Array.from({ length: 9 }, (_, index) => (
    sessionReferenceToken({ id: `session-${index}`, title: `s${index}` })
  )).join('\n')
  const seen = []
  const sent = await expandSessionReferences(tokens, async (id, maxChars) => {
    seen.push([id, maxChars])
    return {
      id,
      title: id,
      markdown: 'User: short',
      truncated: false,
    }
  })
  assert.equal(seen.length, 8)
  assert.equal((sent.match(/<session-reference /g) || []).length, 8)
  assert.match(sent, /reference limit is used up: s8\./)
  assert.equal(unquotedLimitNote('s8'), '(A referenced session was not quoted: this message\'s reference limit is used up: s8.)')
  assert.equal(canAddSessionReference(new Array(8).fill({ id: 'x' }), 'y'), false)
  assert.equal(canAddSessionReference([{ id: 'x' }], 'x'), false)
  assert.equal(canAddSessionReference([{ id: 'x' }], 'y'), true)
})

test('a sent message reads back into text and reference segments', () => {
  const token = sessionReferenceToken({ id: ID, title: 'quoted' })
  const block = buildReferenceBlock(session, 'quoted')
  const segments = messageSegments(`Look here\n\n${block}\n\nand then this`)
  assert.deepEqual(segments.map((segment) => segment.kind), ['text', 'reference', 'text'])
  assert.equal(segments[0].text, 'Look here')
  assert.equal(segments[2].text, 'and then this')
  const reference = segments[1].reference
  assert.equal(reference.title, 'Fix the reconnect race')
  assert.equal(reference.id, ID)
  assert.equal(reference.truncated, false)
  assert.equal(reference.messages, null)
  assert.match(reference.body, /User: hi/)
  // A truncated block carries the flag and escapes attribute markup.
  const truncated = buildReferenceBlock({
    ...session,
    title: 'a "quoted" <title>',
    truncated: true,
  }, 'ignored')
  assert.match(truncated, /title="a &quot;quoted&quot; &lt;title&gt;"/)
  assert.equal(messageSegments(truncated)[0].reference.truncated, true)
  // The alternate underscore marker is readable too.
  const alternate = `<session_reference title="Old" id="${ID}">\nUser: old\n</session_reference>`
  assert.equal(messageSegments(alternate)[0].reference.title, 'Old')
  assert.equal(messageSegments(alternate)[0].reference.id, ID)
  // A message that only mentions the tag in prose has no block.
  assert.deepEqual(
    messageSegments(`a bare <session-reference ${token}> mention`).map((segment) => segment.kind),
    ['text'],
  )
})

test('fetchSessionReference queries the reference route and tolerates failure', async () => {
  const urls = []
  const fakeFetch = async (url) => {
    urls.push(url)
    return {
      ok: true,
      async json() {
        return { sessionId: ID, title: 'T', markdown: 'User: x', truncated: true }
      },
    }
  }
  const data = await fetchSessionReference(ID, 1234.8, { fetchImpl: fakeFetch, maxMessages: 12 })
  assert.equal(urls[0], `/api/sessions/${ID}/reference?maxChars=1234&maxMessages=12`)
  assert.equal(data.id, ID)
  assert.equal(data.title, 'T')
  assert.equal(data.markdown, 'User: x')
  assert.equal(data.truncated, true)
  assert.equal(await fetchSessionReference(ID, 10, { fetchImpl: async () => ({ ok: false }) }), null)
  assert.equal(await fetchSessionReference(ID, 10, {
    fetchImpl: async () => ({ ok: true, async json() { throw new Error('bad') } }),
  }), null)
})

test('countSessionReferences ignores protected tokens', () => {
  const token = sessionReferenceToken({ id: ID, title: 'one' })
  const token2 = sessionReferenceToken({ id: ID2, title: 'two' })
  assert.equal(countSessionReferences(`${token} and ${token2}`), 2)
  assert.equal(countSessionReferences(`\`${token}\` and ${token2}`), 1)
})
