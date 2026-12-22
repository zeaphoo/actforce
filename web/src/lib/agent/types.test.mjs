import assert from 'node:assert/strict'
import test from 'node:test'
import * as types from './types.js'

test('frozen contract enums cover wire events, commands and artifact fields', () => {
  assert.equal(types.SESSION_VERSION, 3)
  assert.equal(types.STREAM_PROTOCOL_VERSION, 1)
  assert.deepEqual(
    [...types.COMMAND_TYPES].sort(),
    [
      'abort',
      'abortCompaction',
      'clearQueue',
      'compact',
      'clone',
      'forkBranch',
      'followUp',
      'getState',
      'getSubagentResult',
      'getTools',
      'navigateTree',
      'prompt',
      'resumeSubagent',
      'setAutoCompaction',
      'setBackend',
      'setModel',
      'setSessionName',
      'setThinkingLevel',
      'setTools',
      'steer',
      'stopSubagent',
    ].sort(),
  )
  assert.deepEqual([...types.ARTIFACT_KINDS], ['file', 'url', 'document', 'image', 'custom'])
  assert.deepEqual([...types.ARTIFACT_STATUSES], ['added', 'modified', 'renamed', 'deleted'])
  assert.deepEqual([...types.ARTIFACT_SOURCES], ['checkpoint', 'engine', 'tool'])
  assert.ok(types.WIRE_EVENT_TYPES.includes('message_update'))
  assert.ok(types.WIRE_EVENT_TYPES.includes('process_update'))
  assert.ok(types.WIRE_EVENT_TYPES.includes('turn_checkpoint'))
  assert.ok(types.WIRE_EVENT_TYPES.includes('agent_settled'))
  assert.ok(types.WIRE_EVENT_TYPES.includes('prompt_done'))
  assert.ok(types.WIRE_EVENT_TYPES.includes('prompt_error'))
  assert.ok(types.OMITTED_WIRE_EVENT_TYPES.includes('entry_appended'))
  assert.ok(types.THINKING_LEVELS.includes('xhigh'))
  assert.ok(types.CUSTOM_TYPES.CHECKPOINTS === 'actforce:checkpoints')
  assert.ok(types.ARTIFACT_FIELDS.includes('originalPath'))
  assert.ok(types.SESSION_SNAPSHOT_FIELDS.includes('turnCheckpoints'))
  assert.ok(types.TURN_CHECKPOINT_FIELDS.includes('afterEntryId'))
  assert.equal(Object.isFrozen(types.COMMAND_TYPES), true)
  assert.equal(Object.isFrozen(types.CUSTOM_TYPES), true)
  assert.equal(types.getBackendCapabilities('quickpi').compaction, true)
  assert.equal(types.getBackendCapabilities('agentcore').compaction, false)
  assert.equal(types.getBackendCapabilities('agentcore').toolCatalog, false)
  assert.equal(types.getBackendCapabilities('unknown').queue, false)
})
