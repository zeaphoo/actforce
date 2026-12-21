import assert from 'node:assert/strict'
import test from 'node:test'
import {
  cacheHitRate,
  contextUsageTone,
  formatCacheHitRate,
  formatContextUsage,
  formatCost,
  formatDurationMs,
  formatTokenCount,
  mergeToolsResult,
  normalizeContextUsage,
  normalizeToolPreset,
  canonicalToolPreset,
  normalizeToolSelection,
  normalizeToolsResponse,
} from './vitals.js'
import {
  normalizeSessionModel,
  runtimeStateToThreadPatch,
  snapshotToThreadPatch,
} from './session-client.js'

test('normalizes and formats context usage with threshold tones', () => {
  const usage = normalizeContextUsage({ tokens: 12345, contextWindow: 64000, percent: 19.289 })
  assert.deepEqual(usage, { tokens: 12345, contextWindow: 64000, percent: 19.289 })
  assert.equal(formatContextUsage(usage), '19% · 12.3k / 64k')
  assert.equal(formatTokenCount(999), '999')
  assert.equal(formatTokenCount(1500), '1.5k')
  assert.equal(formatTokenCount(1_250_000), '1.3M')
  assert.equal(contextUsageTone(20), 'normal')
  assert.equal(contextUsageTone(80), 'warning')
  assert.equal(contextUsageTone(95), 'danger')
  assert.equal(contextUsageTone(null), 'normal')

  // Missing percent is derived from tokens/window; snake_case aliases work too.
  assert.deepEqual(
    normalizeContextUsage({ context_tokens: 500, context_window: 2000 }),
    { tokens: 500, contextWindow: 2000, percent: 25 },
  )
  assert.equal(normalizeContextUsage(null), null)
})

test('formats cache hit rate, cost and active duration', () => {
  const tokens = { input: 100, output: 20, cacheRead: 300, cacheWrite: 100 }
  assert.equal(cacheHitRate(tokens), 60)
  assert.equal(formatCacheHitRate(tokens), '60.0%')
  assert.equal(formatCacheHitRate({ input: 10, cacheRead: 0 }), '—')
  assert.equal(formatCost(0.12345), '$0.1235')
  assert.equal(formatCost(0), '$0.00')
  assert.equal(formatDurationMs(42_000), '42s')
  assert.equal(formatDurationMs(125_000), '2m 5s')
  assert.equal(formatDurationMs(0), '')
})

test('parses model fallback flags from state and snapshot patches', () => {
  const model = normalizeSessionModel({
    provider: 'p1',
    modelId: 'm1',
    name: 'Fallback Model',
    fallback: true,
  })
  assert.equal(model.fallback, true)
  assert.equal(normalizeSessionModel({ provider: 'p1', modelId: 'm2' }).fallback, undefined)

  const statePatch = runtimeStateToThreadPatch({
    model: { provider: 'p1', id: 'm2', name: 'M2', fallback: true },
    modelFallback: true,
    contextUsage: { tokens: 100, contextWindow: 1000, percent: 10 },
  })
  assert.equal(statePatch.modelFallback, true)
  assert.equal(statePatch.sessionModel.fallback, true)
  assert.deepEqual(statePatch.contextUsage, { tokens: 100, contextWindow: 1000, percent: 10 })

  const snapshotPatch = snapshotToThreadPatch({
    info: {
      name: 'Demo',
      model: { provider: 'p1', modelId: 'm2', name: 'M2', fallback: true },
      modelFallback: true,
    },
    stats: { totalMessages: 2 },
    contextUsage: { tokens: 250, contextWindow: 1000 },
    context: { messages: [], entryIds: [] },
  })
  assert.equal(snapshotPatch.modelFallback, true)
  assert.equal(snapshotPatch.sessionModel.fallback, true)
  assert.deepEqual(snapshotPatch.contextUsage, {
    tokens: 250,
    contextWindow: 1000,
    percent: 25,
  })

  const legacyPatch = snapshotToThreadPatch({
    info: { name: 'Legacy' },
    context: { messages: [], entryIds: [] },
  }, {
    contextUsage: { tokens: 1, contextWindow: 10, percent: 10 },
    modelFallback: true,
  })
  assert.equal(legacyPatch.modelFallback, true)
  assert.deepEqual(legacyPatch.contextUsage, { tokens: 1, contextWindow: 10, percent: 10 })
})

test('normalizes tool presets and getTools/setTools shapes', () => {
  assert.equal(normalizeToolPreset('read-only'), 'readonly')
  assert.equal(normalizeToolPreset(' CONFIGURED '), 'configured')
  assert.equal(normalizeToolPreset('full'), 'full')
  assert.equal(normalizeToolPreset(''), null)
  assert.equal(canonicalToolPreset('configured'), 'all')
  assert.equal(canonicalToolPreset('default'), 'all')
  assert.equal(canonicalToolPreset('full'), 'all')
  assert.equal(canonicalToolPreset('read-only'), 'readonly')
  assert.equal(canonicalToolPreset('none'), 'none')
  assert.equal(canonicalToolPreset(null), 'all')
  assert.deepEqual(normalizeToolSelection({ preset: 'read-only', tools: ['read', 'read'] }), {
    preset: 'readonly',
    tools: ['read'],
  })

  const tools = normalizeToolsResponse({
    all: [
      { name: 'read', description: 'Read a file', active: true },
      { name: 'write', description: 'Write a file', active: false },
    ],
    active: ['read'],
    preset: 'readonly',
  })
  assert.equal(tools.preset, 'readonly')
  assert.deepEqual(tools.active, ['read'])
  assert.equal(tools.all[0].description, 'Read a file')
  assert.equal(tools.all[0].active, true)
  assert.equal(tools.all[1].active, false)

  const legacy = normalizeToolsResponse([
    { name: 'bash', active: true },
    { name: 'grep', active: false },
  ])
  assert.deepEqual(legacy.active, ['bash'])
  assert.equal(legacy.preset, null)

  const merged = mergeToolsResult(tools, {
    active: ['read', 'grep'],
    preset: 'all',
    tools: ['read', 'grep'],
  })
  assert.equal(merged.preset, 'all')
  assert.deepEqual(merged.active, ['read', 'grep'])
  assert.equal(merged.all.find((tool) => tool.name === 'write').active, false)
  assert.equal(merged.all.length, 2)
})
