import assert from 'node:assert/strict'
import test from 'node:test'
import {
  extractSubagentFromToolStep,
  formatDurationMs,
  isSubagentNotificationMessage,
  normalizeProfileForm,
  normalizeSubagentStatus,
  parseSubagentNotification,
  profileFormErrors,
  profileToForm,
  subagentStatusTone,
} from './subagent.js'

test('parses actforce subagent notification custom messages and legacy shapes', () => {
  const message = {
    role: 'custom',
    customType: 'actforce:subagent-notification',
    display: true,
    content: 'found 2 issues',
    details: {
      childSessionId: 'child-1',
      parentSessionId: 'parent-1',
      profile: 'explore',
      description: 'Inspect code',
      status: 'completed',
      result: 'found 2 issues',
      error: null,
      durationMs: 1234,
      createdAt: '2026-01-01T00:00:00.000Z',
      completedAt: '2026-01-01T00:00:01.234Z',
    },
  }
  assert.equal(isSubagentNotificationMessage(message), true)
  assert.equal(isSubagentNotificationMessage({ role: 'custom', customType: 'actforce:process' }), false)
  const parsed = parseSubagentNotification(message)
  assert.deepEqual(
    {
      childSessionId: parsed.childSessionId,
      status: parsed.status,
      result: parsed.result,
      error: parsed.error,
      durationMs: parsed.durationMs,
      profile: parsed.profile,
      description: parsed.description,
    },
    {
      childSessionId: 'child-1',
      status: 'completed',
      result: 'found 2 issues',
      error: null,
      durationMs: 1234,
      profile: 'explore',
      description: 'Inspect code',
    },
  )

  const legacy = parseSubagentNotification({
    role: 'custom',
    customType: 'pi-star:subagent-notification',
    content: 'boom',
    details: { sessionId: 'child-2', status: 'failed', error: 'boom' },
  })
  assert.equal(legacy.childSessionId, 'child-2')
  assert.equal(legacy.status, 'failed')
  assert.equal(legacy.error, 'boom')

  // Computes elapsed time from ISO timestamps when durationMs is absent.
  const timed = parseSubagentNotification({
    customType: 'actforce:subagent-notification',
    content: 'ok',
    details: {
      childSessionId: 'c3',
      status: 'completed',
      createdAt: '2026-01-01T00:00:00.000Z',
      completedAt: '2026-01-01T00:00:02.500Z',
    },
  })
  assert.equal(timed.durationMs, 2500)

  assert.equal(parseSubagentNotification({ customType: 'actforce:process', content: 'x' }), null)
  assert.equal(parseSubagentNotification(null), null)
})

test('recognizes subagent tool steps and derives status, child id and duration', () => {
  assert.equal(normalizeSubagentStatus('success'), 'completed')
  assert.equal(normalizeSubagentStatus('cancelled'), 'aborted')
  assert.equal(subagentStatusTone('running'), 'running')
  assert.equal(subagentStatusTone('completed'), 'success')
  assert.equal(subagentStatusTone('failed'), 'error')
  assert.equal(subagentStatusTone('interrupted'), 'warning')

  const step = {
    toolName: 'Agent',
    status: 'success',
    input: { subagent_type: 'explore', description: 'Inspect' },
    assistantTimestamp: 1000,
    result: {
      role: 'toolResult',
      toolName: 'Agent',
      isError: false,
      timestamp: 1350,
      content: [{ type: 'text', text: 'Subagent child-9 completed.' }],
      details: {
        sessionId: 'child-9',
        parentSessionId: 'parent-1',
        profile: 'explore',
        description: 'Inspect',
        status: 'running',
        createdAt: '2026-01-01T00:00:00.000Z',
        completedAt: null,
      },
    },
  }
  const info = extractSubagentFromToolStep(step)
  assert.equal(info.childSessionId, 'child-9')
  assert.equal(info.profile, 'explore')
  assert.equal(info.description, 'Inspect')
  assert.equal(info.status, 'running')
  assert.equal(info.durationMs, 350)
  assert.equal(info.resultText, 'Subagent child-9 completed.')

  const resumeStep = {
    toolName: 'resume',
    status: 'running',
    input: { agent_id: 'child-9', prompt: 'again' },
    result: undefined,
  }
  const resumed = extractSubagentFromToolStep(resumeStep)
  assert.equal(resumed.childSessionId, 'child-9')
  assert.equal(resumed.status, 'running')
  assert.equal(resumed.task, 'again')

  assert.equal(extractSubagentFromToolStep({ toolName: 'bash', input: {}, result: {} }), null)
  assert.equal(formatDurationMs(350), '350ms')
  assert.equal(formatDurationMs(1500), '1.5s')
  assert.equal(formatDurationMs(125000), '2m 5s')
})

test('normalizes profile form payloads and validates core fields', () => {
  const profile = {
    name: 'review',
    displayName: 'Reviewer',
    description: 'Reviews code',
    systemPrompt: 'Be strict',
    tools: ['read', 'grep'],
    disallowedTools: ['bash'],
    readOnly: false,
    model: 'provider/model',
    thinking: 'high',
    maxTurns: 5,
    enabled: false,
  }
  const form = profileToForm(profile)
  assert.equal(form.tools, 'read, grep')
  assert.equal(form.disallowedTools, 'bash')
  assert.equal(form.maxTurns, '5')
  assert.equal(form.enabled, false)

  const payload = normalizeProfileForm({
    ...form,
    name: '  review  ',
    displayName: '  ',
    tools: 'read, grep,  bash',
    disallowedTools: 'bash\nwrite',
    model: '  ',
    thinking: ' ',
    maxTurns: '12',
    enabled: true,
  })
  assert.deepEqual(payload, {
    name: 'review',
    displayName: null,
    description: 'Reviews code',
    systemPrompt: 'Be strict',
    tools: ['read', 'grep', 'bash'],
    disallowedTools: ['bash', 'write'],
    readOnly: false,
    model: null,
    thinking: null,
    maxTurns: 12,
    enabled: true,
  })

  assert.deepEqual(profileFormErrors(payload), [])
  assert.deepEqual(
    profileFormErrors({ name: 'bad name', maxTurns: '0', readOnly: true, tools: 'read, bash' }),
    ['nameInvalid', 'maxTurnsInvalid', 'readOnlyWriteTool'],
  )
  assert.deepEqual(profileFormErrors({ name: '', thinking: 'ultra' }), [
    'nameRequired',
    'thinkingInvalid',
  ])
  assert.equal(normalizeProfileForm({ name: 'x', maxTurns: '' }).maxTurns, null)
})
