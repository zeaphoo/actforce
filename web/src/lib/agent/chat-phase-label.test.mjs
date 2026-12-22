import assert from 'node:assert/strict'
import test from 'node:test'
import { phaseLabel, runStatePhase } from './chat-phase-label.js'

/** Translate that echoes the key plus params, so assertions read as intent. */
const t = (key, params = {}) => (Object.keys(params).length ? `${key}:${JSON.stringify(params)}` : key)

test('reports the phase the stream is actually in', () => {
  assert.equal(phaseLabel({ kind: 'waiting_model' }, t), 'chat.waitingModel')
  assert.equal(phaseLabel({ kind: 'running_command' }, t), 'chat.runningCommand')
  assert.equal(phaseLabel(null, t), null)
  assert.equal(phaseLabel(undefined, t), null)
})

test('describes the tools currently running', () => {
  const one = phaseLabel({ kind: 'running_tools', tools: [{ name: 'Read' }] }, t)
  assert.equal(one, 'chat.runningNamedTool:{"name":"Read"}')
  assert.equal(
    phaseLabel({ kind: 'running_tools', tools: [{ name: 'Read' }, { name: 'Grep' }] }, t),
    'chat.runningTools:{"names":"Read, Grep"}',
  )
  assert.equal(phaseLabel({ kind: 'running_tools', tools: [] }, t), 'chat.runningTool')
  assert.equal(
    phaseLabel({ kind: 'running_tools', tools: [{ name: 'Read' }, { name: 'Bash', progress: '3/5' }] }, t),
    'chat.runningNamedTool:{"name":"Bash"} 3/5',
  )
})

test('compaction overrides the model phase', () => {
  assert.equal(phaseLabel({ kind: 'waiting_model' }, t, true), 'chat.compacting')
  assert.equal(phaseLabel({ kind: 'running_tools', tools: [{ name: 'Read' }] }, t, true), 'chat.compacting')
  assert.equal(phaseLabel(null, t, true), 'chat.compacting')
  assert.equal(phaseLabel(null, t, true, 2), 'chat.compactingQueued:{"count":2}')
})

test('a coarse run state does not downgrade a running tool', () => {
  const running = { kind: 'running_tools', tools: [{ name: 'Bash' }] }
  assert.equal(runStatePhase(running, true), running)
  assert.equal(runStatePhase(running, false), running)
  assert.deepEqual(runStatePhase(null, true), { kind: 'waiting_model' })
  assert.deepEqual(runStatePhase({ kind: 'waiting_model' }, true), { kind: 'waiting_model' })
  assert.deepEqual(runStatePhase({ kind: 'waiting_model' }, false), { kind: 'running_command' })
  assert.deepEqual(runStatePhase({ kind: 'running_tools', tools: [] }, true), { kind: 'waiting_model' })
})
