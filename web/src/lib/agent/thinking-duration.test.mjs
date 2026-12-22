import assert from 'node:assert/strict'
import test from 'node:test'

import {
  computeThinkingDurationSeconds,
  recordedDurationMs,
} from './thinking-duration.js'

test('recorded durationMs takes precedence over timestamp difference', () => {
  assert.equal(recordedDurationMs(0), 0)
  assert.equal(recordedDurationMs(-1), undefined)
  assert.equal(recordedDurationMs(Number.NaN), undefined)
  assert.equal(recordedDurationMs(Number.POSITIVE_INFINITY), undefined)
  assert.equal(recordedDurationMs('1200'), undefined)

  assert.equal(computeThinkingDurationSeconds({
    durationMs: 2500,
    timestamp: 10000,
    prevTimestamp: 1000,
  }), 3)
})

test('falls back to timestamp difference when durationMs is absent or invalid', () => {
  assert.equal(computeThinkingDurationSeconds({
    timestamp: 10000,
    prevTimestamp: 4500,
  }), 6)
  assert.equal(computeThinkingDurationSeconds({
    durationMs: Number.NaN,
    timestamp: 10000,
    prevTimestamp: 5000,
  }), 5)
  assert.equal(computeThinkingDurationSeconds({
    durationMs: -10,
    timestamp: 3200,
    prevTimestamp: 1700,
  }), 2)
})

test('zero, negative and invalid durations are not shown', () => {
  assert.equal(computeThinkingDurationSeconds({ durationMs: 0, timestamp: 10000, prevTimestamp: 1000 }), undefined)
  assert.equal(computeThinkingDurationSeconds({ durationMs: 499, timestamp: 10000, prevTimestamp: 1000 }), undefined)
  assert.equal(computeThinkingDurationSeconds({ timestamp: 1000, prevTimestamp: 1000 }), undefined)
  assert.equal(computeThinkingDurationSeconds({ timestamp: 1000, prevTimestamp: 2000 }), undefined)
  assert.equal(computeThinkingDurationSeconds({ durationMs: Number.POSITIVE_INFINITY }), undefined)
  assert.equal(computeThinkingDurationSeconds({ durationMs: Number.NaN }), undefined)
  assert.equal(computeThinkingDurationSeconds({ timestamp: 1000, prevTimestamp: Number.NaN }), undefined)
  assert.equal(computeThinkingDurationSeconds({}), undefined)
  assert.equal(computeThinkingDurationSeconds(), undefined)
})
