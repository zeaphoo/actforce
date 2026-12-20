import assert from 'node:assert/strict'
import test from 'node:test'
import {
  artifactMergeKey,
  collectCheckpointArtifacts,
  collectEngineArtifacts,
  collectSessionArtifacts,
  extractTurnWrittenFiles,
  extractWrittenFileEvents,
  getRelativeFilePath,
  loadSessionArtifacts,
  mergeSessionArtifacts,
  resolveLocalFilePath,
  summarizeArtifactEvents,
} from './artifacts.js'

const CWD = '/work/app'

function call(toolCallId, toolName, input) {
  return { type: 'toolCall', toolCallId, toolName, input }
}

function assistant(toolCalls, timestamp = 1_000, extra = {}) {
  return { role: 'assistant', content: toolCalls, model: 'm', provider: 'p', timestamp, ...extra }
}

function result(toolCallId, toolName, { timestamp = 2_000, isError = false, details } = {}) {
  return { role: 'toolResult', toolCallId, toolName, content: [], isError, details, timestamp }
}

test('path helpers normalize relative and Windows-like paths', () => {
  assert.equal(resolveLocalFilePath('src/a.ts', CWD), '/work/app/src/a.ts')
  assert.equal(resolveLocalFilePath('/work/app/./src/../src/a.ts'), '/work/app/src/a.ts')
  assert.equal(resolveLocalFilePath('https://example.com/a.txt', CWD), null)
  assert.equal(resolveLocalFilePath('C:\\repo\\a.txt', 'C:\\repo'), 'C:/repo/a.txt')
  assert.equal(getRelativeFilePath('/work/app/src/a.ts', CWD), 'src/a.ts')
  assert.equal(getRelativeFilePath('/other/a.ts', CWD), '/other/a.ts')
  assert.equal(artifactMergeKey({ filePath: '/work/app/a.ts' }), 'file:/work/app/a.ts')
  assert.equal(artifactMergeKey({ kind: 'image', url: '/api/x.png' }), 'image:/api/x.png')
})

test('collects successful write/edit/apply_patch tool artifacts and ignores failures', () => {
  const messages = [
    assistant([
      call('w1', 'write', { file_path: 'src/a.ts' }),
      call('e1', 'edit', { file_path: 'src/b.ts' }),
      call('p1', 'apply_patch', { input: '*** Begin Patch\n*** Update File: src/c.ts\n*** End Patch' }),
      call('w2', 'write', { file_path: 'src/broken.ts' }),
      call('r1', 'read', { file_path: 'src/read-only.ts' }),
      call('w3', 'write', { file_path: 'src/a.ts' }),
    ], 900),
    result('w1', 'write', { timestamp: 1_000 }),
    result('e1', 'edit', { timestamp: 3_000 }),
    result('p1', 'apply_patch', { timestamp: 2_000, details: { result: { appliedFiles: ['/work/app/src/c.ts'] } } }),
    result('w2', 'write', { isError: true, timestamp: 4_000 }),
    result('r1', 'read', { timestamp: 5_000 }),
    result('w3', 'write', { timestamp: 6_000 }),
  ]
  const artifacts = collectSessionArtifacts(messages, undefined, CWD)
  assert.deepEqual(
    artifacts.map((item) => [item.relativePath, item.lastWriteAt, item.writes, item.sources]),
    [
      ['src/a.ts', 6_000, 2, ['tool']],
      ['src/b.ts', 3_000, 1, ['tool']],
      ['src/c.ts', 2_000, 1, ['tool']],
    ],
  )
  assert.equal(artifacts[0].kind, 'file')
  assert.equal(artifacts[0].id, 'file:/work/app/src/a.ts')
  assert.equal(artifacts[0].name, 'a.ts')
  assert.equal(artifacts[0].missing, false)

  const toolResults = new Map(messages.filter((m) => m.role === 'toolResult').map((m) => [m.toolCallId, m]))
  const events = extractWrittenFileEvents(messages[0].content, toolResults, CWD)
  assert.deepEqual(events.map((event) => event.filePath), [
    '/work/app/src/a.ts',
    '/work/app/src/b.ts',
    '/work/app/src/c.ts',
    '/work/app/src/a.ts',
  ])
  assert.deepEqual(extractTurnWrittenFiles(messages[0].content, toolResults, CWD), [
    { filePath: '/work/app/src/a.ts' },
    { filePath: '/work/app/src/b.ts' },
    { filePath: '/work/app/src/c.ts' },
  ])
})

test('apply_patch respects deletes, move targets and reported failures', () => {
  const messages = [
    assistant([
      call('d1', 'apply_patch', { input: '*** Begin Patch\n*** Delete File: src/old.ts\n*** End Patch' }),
      call('p2', 'apply_patch', {
        input: '*** Begin Patch\n*** Update File: src/oldname.ts\n*** Move to: src/newname.ts\n*** End Patch',
      }),
      call('f1', 'apply_patch', { input: '*** Begin Patch\n*** Add File: src/failed.ts\n+hi\n*** End Patch' }),
    ]),
    result('d1', 'apply_patch', { timestamp: 1_000, details: { result: { appliedFiles: ['/work/app/src/old.ts'] } } }),
    result('p2', 'apply_patch', { timestamp: 2_000 }),
    result('f1', 'apply_patch', { timestamp: 3_000, details: { result: { failures: [{ path: 'x' }] } } }),
  ]
  const artifacts = collectSessionArtifacts(messages, undefined, CWD)
  assert.deepEqual(artifacts.map((item) => item.relativePath), ['src/newname.ts'])
})

test('checkpoint files map to contract artifacts and skip deletes and baselines', () => {
  const turnCheckpoints = [
    {
      kind: 'turn',
      afterEntryId: 'e10',
      oid: 't2',
      parent: 't1',
      turn: 2,
      createdAt: '2026-01-01T00:00:03.000Z',
      files: [
        { filePath: '/work/app/a.txt', status: 'modified' },
        { filePath: '/work/app/new.txt', status: 'added' },
        { filePath: '/work/app/b.txt', status: 'renamed', originalPath: '/work/app/old.txt' },
        { filePath: '/work/app/gone.txt', status: 'deleted' },
      ],
    },
    {
      kind: 'baseline',
      turn: 0,
      files: [{ filePath: '/work/app/base.txt', status: 'added' }],
    },
  ]
  const artifacts = collectCheckpointArtifacts(turnCheckpoints, CWD)
  assert.deepEqual(artifacts.map((item) => [item.relativePath, item.status, item.writes, item.sources]), [
    ['a.txt', 'modified', 0, ['checkpoint']],
    ['b.txt', 'renamed', 0, ['checkpoint']],
    ['new.txt', 'added', 0, ['checkpoint']],
  ])
  const renamed = artifacts.find((item) => item.relativePath === 'b.txt')
  assert.equal(renamed.originalPath, '/work/app/old.txt')
  assert.equal(renamed.afterEntryId, 'e10')
  assert.equal(renamed.turn, 2)
  assert.equal(renamed.lastWriteAt, Date.parse('2026-01-01T00:00:03.000Z'))
  assert.equal(artifacts.some((item) => item.relativePath === 'gone.txt'), false)
})

test('extracts engine/attachment outputs from custom entries, attachments and image blocks', () => {
  const messages = [
    {
      role: 'user',
      timestamp: 50,
      entryId: 'e1',
      attachments: [{
        file_name: 'spec.pdf',
        content_type: 'application/pdf',
        url: '/api/sessions/s1/files/spec.pdf',
        path: 's1/spec.pdf',
      }],
    },
    {
      role: 'assistant',
      timestamp: 60,
      content: [
        {
          type: 'image',
          source: { type: 'url', url: '/api/sessions/s1/files/chart.png', media_type: 'image/png' },
        },
      ],
    },
    {
      role: 'custom',
      customType: 'actforce:artifact',
      timestamp: 70,
      details: {
        artifact: {
          kind: 'url',
          url: 'https://example.com/report',
          name: 'Report',
          mime: 'text/html',
          afterEntryId: 'e9',
        },
      },
    },
  ]
  const artifacts = collectEngineArtifacts(messages, { cwd: CWD })
  assert.deepEqual(
    artifacts.map((item) => [item.kind, item.name, item.sources]),
    [
      ['url', 'Report', ['engine']],
      ['image', 'chart.png', ['engine']],
      ['document', 'spec.pdf', ['engine']],
    ],
  )
  const spec = artifacts.find((item) => item.name === 'spec.pdf')
  assert.equal(spec.url, '/api/sessions/s1/files/spec.pdf')
  assert.equal(spec.mime, 'application/pdf')
  assert.equal(spec.filePath, undefined)
  assert.equal(spec.afterEntryId, 'e1')
})

test('summarize and merge apply max writes, max time, source union and latest status', () => {
  const summary = summarizeArtifactEvents([
    { filePath: '/work/app/z.ts' },
    { filePath: '/work/app/a.ts' },
    { filePath: '/work/app/z.ts', timestamp: 10 },
  ], CWD)
  assert.deepEqual(summary.map((item) => [item.relativePath, item.writes, item.lastWriteAt]), [
    ['z.ts', 2, 10],
    ['a.ts', 1, undefined],
  ])

  const server = [{
    id: 'file:/work/app/a.ts',
    kind: 'file',
    filePath: '/work/app/a.ts',
    relativePath: 'a.ts',
    lastWriteAt: 100,
    writes: 0,
    status: 'modified',
    sources: ['checkpoint'],
    missing: true,
  }]
  const live = [{
    kind: 'file',
    filePath: '/work/app/a.ts',
    relativePath: 'a.ts',
    lastWriteAt: 200,
    writes: 1,
    sources: ['tool'],
    missing: false,
  }]
  const merged = mergeSessionArtifacts(server, live)
  assert.equal(merged.length, 1)
  assert.equal(merged[0].writes, 1)
  assert.equal(merged[0].lastWriteAt, 200)
  assert.equal(merged[0].status, 'modified')
  assert.deepEqual(merged[0].sources, ['checkpoint', 'tool'])
  assert.equal(merged[0].missing, false)
  // Inputs are not mutated.
  assert.deepEqual(server[0].sources, ['checkpoint'])
  assert.equal(server[0].missing, true)

  const newerRename = [{
    kind: 'file',
    filePath: '/work/app/a.ts',
    relativePath: 'a.ts',
    lastWriteAt: 300,
    writes: 2,
    status: 'renamed',
    originalPath: '/work/app/old.ts',
    sources: ['checkpoint'],
  }]
  const mergedRename = mergeSessionArtifacts(merged, newerRename)
  assert.equal(mergedRename[0].writes, 2)
  assert.equal(mergedRename[0].status, 'renamed')
  assert.equal(mergedRename[0].originalPath, '/work/app/old.ts')
  assert.deepEqual(mergedRename[0].sources, ['checkpoint', 'tool'])
})

test('loadSessionArtifacts supports positional and options signatures with fetch', async () => {
  const realFetch = globalThis.fetch
  const calls = []
  globalThis.fetch = async (url) => {
    calls.push(String(url))
    return {
      ok: true,
      json: async () => ({
        artifacts: [{
          filePath: '/work/app/src/SystemSettings.jsx',
          relativePath: 'src/SystemSettings.jsx',
          lastWriteAt: 400,
          writes: 0,
          status: 'modified',
          sources: ['checkpoint'],
          missing: false,
        }],
      }),
    }
  }
  try {
    const artifacts = await loadSessionArtifacts('session 1', 'leaf-1')
    assert.equal(artifacts.length, 1)
    assert.equal(artifacts[0].status, 'modified')
    assert.match(calls[0], /\/api\/sessions\/session%201\/artifacts\?leafId=leaf-1$/)

    await loadSessionArtifacts({ sessionId: 's2', leafId: 'leaf-2' })
    assert.match(calls[1], /\/api\/sessions\/s2\/artifacts\?leafId=leaf-2$/)

    await loadSessionArtifacts('s3')
    assert.match(calls[2], /\/api\/sessions\/s3\/artifacts$/)
  } finally {
    globalThis.fetch = realFetch
  }

  assert.equal(await loadSessionArtifacts('s4', null, {
    fetchImpl: async () => ({ ok: true, json: async () => ({ artifacts: [] }) }),
  }).then((result) => result.length), 0)
  await assert.rejects(
    loadSessionArtifacts('s5', null, { fetchImpl: async () => ({ ok: false, status: 404 }) }),
    /HTTP 404/,
  )
})
