import assert from 'node:assert/strict'
import test from 'node:test'
import {
  clearCheckpointCaches,
  loadCheckpointStatus,
  normalizeCheckpointFiles,
  normalizeCheckpointStatus,
} from './checkpoints.js'

test('normalizes checkpoint files and status payloads', () => {
  const files = normalizeCheckpointFiles([
    { filePath: '/work/app/src/a.ts', status: 'M' },
    { path: 'src/old.ts', status: 'renamed', originalPath: 'src/before.ts' },
    { status: 'deleted' },
  ], '/work/app')
  assert.equal(files.length, 2)
  assert.deepEqual(files[0], {
    filePath: '/work/app/src/a.ts',
    relativePath: 'src/a.ts',
    path: 'src/a.ts',
    status: 'modified',
  })
  assert.equal(files[1].filePath, '/work/app/src/old.ts')
  assert.equal(files[1].status, 'renamed')
  assert.equal(files[1].originalPath, '/work/app/src/before.ts')

  const status = normalizeCheckpointStatus({
    enabled: true,
    state: 'ready',
    rev: 'abc',
    base: 'def',
    turn: 2,
    files: [{ path: 'a.txt', status: 'added' }],
  })
  assert.equal(status.enabled, true)
  assert.equal(status.rev, 'abc')
  assert.equal(status.base, 'def')
  assert.equal(status.turn, 2)
  assert.equal(status.files.length, 1)
})

test('loadCheckpointStatus caches successful requests by session and rev', async () => {
  clearCheckpointCaches()
  let calls = 0
  const fetchImpl = async (url) => {
    calls += 1
    assert.match(url, /\/api\/sessions\/s1\/checkpoints\/status\?rev=turn1/)
    return {
      ok: true,
      status: 200,
      json: async () => ({ enabled: true, state: 'ready', rev: 'turn1', files: [] }),
    }
  }
  const first = await loadCheckpointStatus('s1', 'turn1', { fetchImpl })
  const second = await loadCheckpointStatus('s1', 'turn1', { fetchImpl })
  assert.equal(calls, 1)
  assert.equal(first.rev, 'turn1')
  assert.equal(second.rev, 'turn1')
})
