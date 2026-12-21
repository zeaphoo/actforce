import assert from 'node:assert/strict'
import test from 'node:test'
import {
  codemodeCalls,
  codemodeScript,
  codemodeScriptPreview,
  codemodeTotalCost,
  codemodeView,
  formatCodemodeCost,
  formatCodemodeDuration,
  getCodemodeProgress,
  parseCodemodeHeader,
  stripCodemodeHeader,
  truncateCodemodeArgs,
  visibleCodemodeCalls,
} from './codemode-view.js'

test('normalizes codemode script input, including streaming partial JSON', () => {
  assert.equal(codemodeScript({ code: 'return 1' }), 'return 1')
  assert.equal(codemodeScript({}), null)
  assert.equal(
    codemodeScript({}, '{"code":"const x = 1;\\nawait tools.read({ path: \\"a\\" });'),
    'const x = 1;\nawait tools.read({ path: "a" });',
  )
  assert.equal(codemodeScript({}, '{"other": true}'), null)
})

test('normalizes details.calls, omittedCalls and per-call fields', () => {
  const details = {
    calls: [
      {
        id: 'c/1',
        name: 'read',
        args: '{"path":"a"}',
        preview: 'read a',
        status: 'ok',
        durationMs: 12.4,
      },
      {
        id: 'c/2',
        name: 'bash',
        args: '{"command":"false"}',
        status: 'error',
        durationMs: 3,
        error: 'boom',
        result: 'legacy result',
        cost: 0.002,
      },
      { id: 'bad' },
      { id: 'c/3', toolName: 'ls', status: 'completed', args: { path: '.' } },
    ],
    omittedCalls: 4.9,
  }
  const normalized = codemodeCalls(details)
  assert.equal(normalized.omitted, 4)
  assert.equal(normalized.calls.length, 3)
  assert.deepEqual(normalized.calls[0], {
    id: 'c/1',
    name: 'read',
    args: '{"path":"a"}',
    preview: 'read a',
    status: 'ok',
    durationMs: 12.4,
  })
  assert.deepEqual(normalized.calls[1], {
    id: 'c/2',
    name: 'bash',
    args: '{"command":"false"}',
    preview: '',
    status: 'error',
    durationMs: 3,
    error: 'boom',
    result: 'legacy result',
    cost: 0.002,
  })
  assert.equal(normalized.calls[2].name, 'ls')
  assert.equal(normalized.calls[2].status, 'ok')
  assert.equal(normalized.calls[2].args, '{"path":"."}')
  assert.deepEqual(codemodeCalls(null), { calls: [], omitted: 0 })
  assert.deepEqual(codemodeCalls({ calls: [], omittedCalls: -2 }), { calls: [], omitted: 0 })
})

test('strips the script header, parses duration and formats helpers', () => {
  const content = [
    { type: 'text', text: 'Script completed\nWall time 1.2 seconds\nOutput:\n' },
    { type: 'text', text: 'hello' },
  ]
  assert.deepEqual(stripCodemodeHeader(content), [{ type: 'text', text: 'hello' }])
  assert.deepEqual(stripCodemodeHeader([{ type: 'text', text: 'plain' }]), [
    { type: 'text', text: 'plain' },
  ])
  assert.deepEqual(parseCodemodeHeader({ content }), { ok: true, wallTimeMs: 1200 })
  assert.equal(parseCodemodeHeader({ content: [{ type: 'text', text: 'raw' }] }), null)
  assert.equal(stripCodemodeHeader('Script failed\nWall time 0.1 seconds\nOutput:\nbad'), 'bad')
  assert.equal(formatCodemodeDuration(999), '999ms')
  assert.equal(formatCodemodeDuration(1200), '1.2s')
  assert.equal(formatCodemodeDuration(undefined), '')
  assert.equal(formatCodemodeCost(0.002), '$0.0020')
  assert.equal(formatCodemodeCost(1.5), '$1.50')
  assert.equal(codemodeTotalCost([{ cost: 0.01 }, { cost: 0.02 }]), 0.03)
  assert.equal(codemodeTotalCost([{ cost: 0.01 }]), null)
})

test('script preview skips blank and @options lines', () => {
  assert.equal(codemodeScriptPreview('\n// @options: {"timeout_ms":100}\n\nconst a = 1;'), 'const a = 1;')
  assert.equal(codemodeScriptPreview(''), '')
})

test('progress and trimmed call list reflect streaming snapshots', () => {
  const partial = {
    details: {
      calls: [
        { id: '1', name: 'read', args: '{"path":"a"}', status: 'ok', durationMs: 1 },
        { id: '2', name: 'bash', args: 'x'.repeat(150), status: 'running', durationMs: 0 },
      ],
    },
  }
  assert.equal(truncateCodemodeArgs('a'.repeat(10), 6), 'aaa...')
  assert.equal(getCodemodeProgress(partial), `bash ${'x'.repeat(117)}...`)
  assert.equal(
    getCodemodeProgress({ details: { calls: [{ name: 'ls', status: 'ok', args: '' }] } }),
    'ls',
  )
  assert.equal(getCodemodeProgress({ details: {} }), null)

  const calls = Array.from({ length: 25 }, (_, index) => ({ id: String(index), name: 'read' }))
  const folded = visibleCodemodeCalls(calls)
  assert.equal(folded.hidden, 5)
  assert.equal(folded.calls.length, 20)
  assert.equal(folded.calls[0].id, '5')
  assert.equal(visibleCodemodeCalls(calls, true).hidden, 0)
  assert.equal(visibleCodemodeCalls(calls, true).calls.length, 25)
})

test('codemodeView combines script, calls, progress and preview', () => {
  const view = codemodeView({
    input: { code: 'await tools.read({path:"a"})' },
    result: {
      details: {
        calls: [
          { id: '1', name: 'read', args: '{"path":"a"}', status: 'ok', durationMs: 2 },
        ],
        omittedCalls: 1,
      },
    },
    status: 'running',
  })
  assert.equal(view.preview, 'await tools.read({path:"a"})')
  assert.equal(view.callCount, 2)
  assert.equal(view.running, true)
  assert.equal(view.progress, 'read {"path":"a"}')
  assert.equal(view.omitted, 1)
})
