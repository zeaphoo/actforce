import assert from 'node:assert/strict'
import test from 'node:test'
import { createStreamingCache } from './streaming-cache.js'

const message = (text) => ({
  role: 'assistant',
  content: [{ type: 'text', text }],
  timestamp: 1,
})

test('stores streaming message and agent phase and returns an isolated copy', () => {
  let now = 0
  const cache = createStreamingCache({ now: () => now++ })
  assert.equal(cache.set('s1', {
    isStreaming: true,
    streamingMessage: message('partial'),
    agentPhase: { kind: 'waiting_model' },
  }), true)
  const entry = cache.get('s1')
  assert.equal(entry.isStreaming, true)
  assert.equal(entry.agentPhase.kind, 'waiting_model')
  assert.deepEqual(entry.streamingMessage.content, [{ type: 'text', text: 'partial' }])
  entry.isStreaming = false
  entry.streamingMessage = null
  const fresh = cache.get('s1')
  assert.equal(fresh.isStreaming, true)
  assert.deepEqual(fresh.streamingMessage.content, [{ type: 'text', text: 'partial' }])
})

test('bounds running sessions to 8 entries using LRU order', () => {
  const cache = createStreamingCache()
  for (let i = 0; i < 9; i += 1) {
    cache.set(`s${i}`, { isStreaming: true, streamingMessage: message(`m${i}`) })
  }
  assert.equal(cache.size, 8)
  assert.equal(cache.has('s0'), false)
  assert.equal(cache.has('s8'), true)
  // Touch s1, then add another entry -> s2 is evicted instead of s1.
  cache.get('s1')
  cache.set('s9', { isStreaming: true, streamingMessage: message('m9') })
  assert.equal(cache.has('s1'), true)
  assert.equal(cache.has('s2'), false)
})

test('delete clears settled sessions and empty states remove entries', () => {
  const cache = createStreamingCache()
  cache.set('s1', { isStreaming: true, streamingMessage: message('x') })
  assert.equal(cache.delete('s1'), true)
  assert.equal(cache.get('s1'), null)

  cache.set('s2', { isStreaming: true, agentPhase: { kind: 'waiting_model' } })
  assert.ok(cache.has('s2'))
  assert.equal(cache.set('s2', { isStreaming: false, streamingMessage: null, agentPhase: null }), false)
  assert.equal(cache.has('s2'), false)
})
