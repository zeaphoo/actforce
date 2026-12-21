import assert from 'node:assert/strict'
import test from 'node:test'
import {
  buildBashOutputUrl,
  extractPartialJsonString,
  getFullOutputPath,
  normalizeBashExecution,
  parseStreamingJson,
  prettyToolInput,
  toolFieldsOfInput,
  toolHasTruncatedOutput,
  toolInputSummary,
} from './tool-display.js'

test('toolFieldsOfInput accepts flat records and rejects nested/empty input', () => {
  assert.deepEqual(toolFieldsOfInput({ command: 'ls', timeout: 5, empty: '' }), [
    { key: 'command', value: 'ls', multiline: false },
    { key: 'timeout', value: '5', multiline: false },
    { key: 'empty', value: '(empty)', multiline: false },
  ])
  assert.equal(toolFieldsOfInput({ path: 'a', edits: [{ old: 'x' }] }), null)
  assert.equal(toolFieldsOfInput({}), null)
  assert.equal(toolFieldsOfInput([]), null)
  assert.deepEqual(toolFieldsOfInput({ code: 'a\nb' }), [
    { key: 'code', value: 'a\nb', multiline: true },
  ])
})

test('parseStreamingJson only retains completed primitive fields and never throws', () => {
  assert.deepEqual(parseStreamingJson('{"path":"/tmp/a","timeout":5,"ok":true}'), {
    path: '/tmp/a',
    timeout: 5,
    ok: true,
  })
  assert.deepEqual(
    parseStreamingJson('{"path":"/tmp/a","content":"hel'),
    { path: '/tmp/a' },
  )
  assert.deepEqual(
    parseStreamingJson('{"a":"line\\nnext","n":-2.5,"b":false,"rest":'),
    { a: 'line\nnext', n: -2.5, b: false },
  )
  assert.equal(parseStreamingJson('not json'), null)
  assert.equal(parseStreamingJson('{"nested":{"x":1}'), null)
  assert.equal(parseStreamingJson(''), null)
  assert.equal(parseStreamingJson('null'), null)
  assert.equal(extractPartialJsonString('{"code":"const a = 1;\\nconst b', 'code'), 'const a = 1;\nconst b')
  assert.equal(extractPartialJsonString('{"code":"done"}', 'code'), 'done')
  assert.equal(extractPartialJsonString('{}', 'code'), null)
})

test('pretty input and one-line summaries preserve complete data', () => {
  assert.equal(
    prettyToolInput({ path: '/tmp/a', count: 2 }),
    '{\n  "path": "/tmp/a",\n  "count": 2\n}',
  )
  assert.equal(
    prettyToolInput({}, '{"path":"/tmp/a","content":"hi'),
    '{"path":"/tmp/a","content":"hi',
  )
  assert.equal(
    prettyToolInput({}, '\x1b[31m{"path":"/tmp/a"}\x1b[0m'),
    '{\n  "path": "/tmp/a"\n}',
  )
  assert.equal(
    toolInputSummary({ command: 'echo hi', timeout: 10 }, null, 140),
    'echo hi · timeout: 10',
  )
  assert.match(toolInputSummary({}, '{"path":"/tmp/a","content":"hi', 140), /path/)
})

test('normalizes bashExecution messages and full-output path variants', () => {
  const running = normalizeBashExecution({ command: 'sleep 1', output: '' })
  assert.equal(running.pending, true)
  const failed = normalizeBashExecution({
    command: 'false',
    output: 'nope',
    exitCode: 1,
    truncated: true,
    full_output_path: '/tmp/tmp-x/bash-1.log',
    exclude_from_context: true,
  })
  assert.equal(failed.error, 'Command exited with code 1')
  assert.equal(failed.fullOutputPath, '/tmp/tmp-x/bash-1.log')
  assert.equal(failed.truncated, true)
  assert.equal(failed.excludeFromContext, true)
  assert.equal(normalizeBashExecution({ output: 'x', cancelled: true }).error, 'Command aborted')

  assert.equal(
    getFullOutputPath({
      details: { full_output_path: '/tmp/a/bash-1.log', truncation: { truncated: true } },
    }),
    '/tmp/a/bash-1.log',
  )
  assert.equal(
    getFullOutputPath({ details: { fullOutputPath: '/tmp/a/bash-2.log' } }),
    '/tmp/a/bash-2.log',
  )
  assert.equal(getFullOutputPath({ fullOutputPath: '/tmp/a/bash-3.log' }), '/tmp/a/bash-3.log')
  assert.equal(getFullOutputPath({ details: {} }), null)
  assert.equal(
    buildBashOutputUrl('s 1', '/tmp/a/bash-1.log'),
    '/api/agent/s%201/bash-output?path=%2Ftmp%2Fa%2Fbash-1.log',
  )
  assert.equal(
    buildBashOutputUrl('s1', '/tmp/a/bash-1.log', { download: true }),
    '/api/agent/s1/bash-output?path=%2Ftmp%2Fa%2Fbash-1.log&download=1',
  )
  assert.equal(buildBashOutputUrl('', '/tmp/a'), null)
  assert.equal(toolHasTruncatedOutput({ details: { truncation: { truncated: true } } }), true)
  assert.equal(toolHasTruncatedOutput({ details: {} }), false)
})
