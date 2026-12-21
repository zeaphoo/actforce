import assert from 'node:assert/strict'
import test from 'node:test'
import { userMessageKey } from './agent/session-state.js'
import {
  classifyPromptError,
  classifyPromptResponse,
  promptExistsInRuntimeState,
  promptExistsInSnapshot,
  recoverPromptConfirmation,
  withTimeout,
} from './prompt-recovery.js'

const user = (text, timestamp = 1) => ({ role: 'user', content: text, timestamp })

test('classifies accepted, rejected and uncertain prompt responses/errors', () => {
  assert.equal(classifyPromptResponse({ success: true, data: { delivered: 'run' } }), 'accepted')
  assert.equal(classifyPromptResponse({ accepted: true }), 'accepted')
  assert.equal(classifyPromptResponse({ accepted: false }), 'rejected')
  assert.equal(classifyPromptResponse({ code: 'prompt_rejected' }), 'rejected')
  assert.equal(classifyPromptResponse({ success: true, data: { accepted: false } }), 'rejected')
  assert.equal(classifyPromptResponse({}), 'uncertain')

  assert.equal(classifyPromptError({ status: 400 }), 'rejected')
  assert.equal(classifyPromptError({ status: 409, code: 'session_busy' }), 'rejected')
  assert.equal(classifyPromptError({ code: 'prompt_rejected' }), 'rejected')
  assert.equal(classifyPromptError({ code: 'prompt_timeout', timeout: true }), 'timeout')
  assert.equal(classifyPromptError({ status: 503 }), 'uncertain')
})

test('withTimeout rejects with prompt_timeout for unconfirmed sends', async () => {
  await assert.rejects(
    withTimeout(new Promise(() => {}), 10),
    (error) => error.code === 'prompt_timeout' && error.timeout === true,
  )
  assert.equal(await withTimeout(Promise.resolve('ok'), 50), 'ok')
  await assert.rejects(
    withTimeout(Promise.reject(Object.assign(new Error('bad'), { status: 400 })), 50),
    (error) => error.status === 400,
  )
})

test('rejection recovery decides rollback when state/snapshot have no prompt', async () => {
  const result = await recoverPromptConfirmation({
    sessionId: 's1',
    text: 'hello',
    optimisticKey: userMessageKey(user('hello')),
    baselineCount: 0,
    getState: async () => ({ running: false, queuedMessages: { steering: [], followUp: [] } }),
    getSession: async () => ({ context: { messages: [user('older')], entryIds: ['e1'] } }),
  })
  assert.equal(result.confirmed, false)
  assert.equal(result.source, null)
})

test('timeout recovery keeps optimistic bubble when state contains the prompt', async () => {
  const prompt = user('recover me', 100)
  const result = await recoverPromptConfirmation({
    sessionId: 's1',
    text: 'recover me',
    optimisticKey: userMessageKey(prompt),
    baselineCount: 0,
    getState: async () => ({
      running: true,
      context: { messages: [prompt] },
    }),
    getSession: async () => { throw new Error('offline') },
  })
  assert.equal(result.confirmed, true)
  assert.equal(result.source, 'state')
})

test('snapshot confirmation requires a new occurrence and ignores stale duplicates', async () => {
  const old = user('same text', 10)
  const key = userMessageKey(old)
  assert.equal(
    promptExistsInSnapshot(
      { context: { messages: [old] } },
      { key, text: 'same text', baselineCount: 0 },
    ),
    true,
  )
  // The same old identical message must not confirm a newly rejected send.
  assert.equal(
    promptExistsInSnapshot(
      { context: { messages: [old] } },
      { key, text: 'same text', baselineCount: 1, sentAt: 1000 },
    ),
    false,
  )
  const fresh = user('same text', 2000)
  assert.equal(
    promptExistsInSnapshot(
      { context: { messages: [old, fresh] } },
      { key, text: 'same text', baselineCount: 1, sentAt: 1000 },
    ),
    true,
  )
  const result = await recoverPromptConfirmation({
    sessionId: 's1',
    text: 'same text',
    optimisticKey: key,
    baselineCount: 1,
    sentAt: 1000,
    getState: async () => ({ running: true }),
    getSession: async () => ({ context: { messages: [old, fresh] } }),
  })
  assert.equal(result.confirmed, true)
  assert.equal(result.source, 'snapshot')
})

test('queued prompts in runtime state count as confirmed', () => {
  const key = userMessageKey(user('queued prompt'))
  assert.equal(
    promptExistsInRuntimeState(
      { queuedMessages: { steering: [], followUp: ['queued prompt'] } },
      { key, text: 'queued prompt' },
    ),
    true,
  )
  assert.equal(
    promptExistsInRuntimeState(
      { queuedMessages: { steering: [], followUp: ['other'] } },
      { key, text: 'queued prompt' },
    ),
    false,
  )
})
