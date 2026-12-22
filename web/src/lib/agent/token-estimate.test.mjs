import assert from 'node:assert/strict'
import test from 'node:test'
import {
  estimateTokens,
  estimateUpdatedTokens,
  getTokenEstimateText,
  streamRateKey,
  streamRateStart,
  streamTokensPerSecond,
  updateTokenEstimateCache,
} from './token-estimate.js'

test('CJK characters count about one token and other text a quarter token each', () => {
  assert.equal(estimateTokens(''), 0)
  assert.equal(estimateTokens('abcd'), 1)
  assert.equal(estimateTokens('你好'), 2)
  assert.equal(estimateTokens('你好abc'), 2.75)
  assert.equal(estimateTokens('😀'), 0.25, 'an emoji is one non-CJK code point')
})

test('token estimate text covers text, thinking and tool-call inputs only', () => {
  assert.equal(getTokenEstimateText({ type: 'text', text: 'answer' }), 'answer')
  assert.equal(getTokenEstimateText({ type: 'thinking', thinking: 'plan' }), 'plan')
  assert.equal(
    getTokenEstimateText({ type: 'toolCall', rawInput: '{"a":1}', input: { a: 2 } }),
    '{"a":1}',
  )
  assert.equal(
    getTokenEstimateText({ type: 'toolCall', input: { a: 1 } }),
    '{"a":1}',
  )
  assert.equal(getTokenEstimateText({ type: 'image', url: 'x' }), null)
  assert.equal(getTokenEstimateText(null), null)
})

test('updated estimates add the appended suffix to the previous block count', () => {
  const previous = { text: '你好', tokens: estimateTokens('你好') }
  assert.equal(estimateUpdatedTokens(previous, '你好ab'), 2.5)
  // A changed/pathological prefix falls back to a full estimate.
  assert.equal(estimateUpdatedTokens(previous, 'different'), estimateTokens('different'))
  assert.equal(estimateUpdatedTokens(undefined, 'abcd'), 1)
})

test('a delta completing a surrogate pair adjusts the previously counted lone high surrogate', () => {
  const loneHigh = 'a\uD83D'
  const completed = 'a\uD83D\uDE00'
  const previous = { text: loneHigh, tokens: estimateTokens(loneHigh) }
  assert.equal(estimateUpdatedTokens(previous, completed), estimateTokens(completed))
})

test('the per-block cache updates only estimable blocks and totals them', () => {
  const first = updateTokenEstimateCache(new Map(), [
    { type: 'text', text: 'abcd' },
    { type: 'image' },
    { type: 'thinking', thinking: '你好' },
  ])
  assert.equal(first.total, 3)
  assert.equal(first.cache.size, 2)
  assert.equal(first.cache.get(2).tokens, 2)

  const second = updateTokenEstimateCache(first.cache, [
    { type: 'text', text: 'abcdefgh' },
    { type: 'image' },
    { type: 'thinking', thinking: '你好' },
  ])
  assert.equal(second.total, 4)
  assert.equal(updateTokenEstimateCache(null, null).total, 0)
})

test('a reply rate keeps its first-token start when the chat remounts', () => {
  const reply = (timestamp, model = 'm') => ({ provider: 'p', model, timestamp })
  const key = streamRateKey(reply(1_000))
  const start = streamRateStart(key, 20, 10_000)
  assert.equal(streamTokensPerSecond(start, 520, 20_000), 50)
  // Back from another session 20 s later: the view is new, the reply is not.
  const remounted = streamRateStart(key, 1_520, 30_000)
  assert.deepEqual(remounted, { at: 10_000, tokens: 20 })
  assert.equal(streamTokensPerSecond(remounted, 1_520, 30_000), 75)
})

test('rate waits 500 ms and joining an unrecorded reply counts only later tokens', () => {
  const reply = (timestamp, model = 'm') => ({ provider: 'p', model, timestamp })
  const start = streamRateStart(streamRateKey(reply(2_000)), 3_000, 50_000)
  assert.equal(streamTokensPerSecond(start, 3_000, 50_400), null)
  assert.equal(streamTokensPerSecond(start, 3_100, 50_500), null)
  assert.equal(streamTokensPerSecond(start, 3_100, 51_000), 100)
})

test('reply keys include request time and model, and timestamps are required', () => {
  const reply = (timestamp, model = 'm') => ({ provider: 'p', model, timestamp })
  assert.notEqual(streamRateKey(reply(3_000)), streamRateKey(reply(3_001)))
  assert.notEqual(streamRateKey(reply(3_000, 'a')), streamRateKey(reply(3_000, 'b')))
  assert.equal(streamRateKey({ provider: 'p', model: 'm' }), null)
  assert.equal(streamRateKey(null), null)
  const unkeyed = streamRateStart(null, 10, 0)
  assert.notEqual(streamRateStart(null, 10, 0), unkeyed)
  assert.equal(streamTokensPerSecond(null, 10, 1000), null)
})

test('only the newest reply starts are remembered', () => {
  const reply = (timestamp) => ({ provider: 'p', model: 'm', timestamp })
  const first = streamRateKey(reply(4_000))
  streamRateStart(first, 1, 0)
  for (let index = 1; index <= 32; index += 1) {
    streamRateStart(streamRateKey(reply(4_000 + index)), 1, 0)
  }
  assert.deepEqual(streamRateStart(first, 7, 99), { at: 99, tokens: 7 })
})
