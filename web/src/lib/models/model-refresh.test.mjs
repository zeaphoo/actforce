import assert from 'node:assert/strict'
import test from 'node:test'
import {
  MIN_MODELS_REFRESH_INTERVAL_MS,
  MODELS_REFRESHED_EVENT,
  dispatchModelsRefreshed,
  onModelsRefreshed,
  requestStaleModelRefresh,
  resetModelRefreshState,
} from './model-refresh.js'

function okJson(body) {
  return {
    ok: true,
    status: 200,
    text: async () => JSON.stringify(body),
  }
}

test('stale refresh throttles automatic triggers to a 10s minimum interval', async () => {
  resetModelRefreshState()
  let now = 1_000
  const calls = []
  const fetchImpl = async (url, init) => {
    calls.push({ url, init })
    return okJson({ completed: true, changed: false })
  }
  assert.equal(MIN_MODELS_REFRESH_INTERVAL_MS, 10_000)
  assert.equal(await requestStaleModelRefresh({ fetchImpl, now: () => now }), false)
  assert.equal(calls.length, 1)
  assert.equal(calls[0].url, '/api/llm/models/refresh')
  assert.deepEqual(JSON.parse(calls[0].init.body), { stale: true })

  now += 5_000
  assert.equal(await requestStaleModelRefresh({ fetchImpl, now: () => now }), false)
  assert.equal(calls.length, 1)

  now += 5_000
  assert.equal(await requestStaleModelRefresh({ fetchImpl, now: () => now }), false)
  assert.equal(calls.length, 2)
})

test('single-flight coalesces concurrent triggers and forces bypass throttle', async () => {
  resetModelRefreshState()
  let resolveFetch
  let count = 0
  const fetchImpl = () => {
    count += 1
    return new Promise((resolve) => { resolveFetch = resolve })
  }
  const first = requestStaleModelRefresh({ fetchImpl, now: () => 100 })
  const second = requestStaleModelRefresh({ fetchImpl, now: () => 101 })
  assert.equal(first, second)
  await new Promise((resolve) => setTimeout(resolve, 0))
  assert.equal(count, 1)
  resolveFetch(okJson({ changed: true }))
  assert.equal(await first, true)

  const forced = requestStaleModelRefresh({ force: true, fetchImpl: async (url, init) => {
    assert.deepEqual(JSON.parse(init.body), { stale: true, force: true })
    return okJson({ changed: false })
  }, now: () => 101 })
  assert.equal(await forced, false)
})

test('changed=true dispatches models-refreshed and bridges catalog event', async () => {
  resetModelRefreshState()
  const target = new EventTarget()
  const previousWindow = globalThis.window
  globalThis.window = target
  try {
    let refreshed = 0
    let catalogChanged = 0
    const removeRefreshed = onModelsRefreshed(() => { refreshed += 1 })
    target.addEventListener('actforce:model-catalog-changed', () => { catalogChanged += 1 })
    const result = await requestStaleModelRefresh({
      fetchImpl: async () => okJson({ completed: true, changed: true }),
      now: () => 50,
    })
    assert.equal(result, true)
    assert.equal(refreshed, 1)
    assert.equal(catalogChanged, 1)
    removeRefreshed()
    dispatchModelsRefreshed()
    assert.equal(refreshed, 1)
  } finally {
    globalThis.window = previousWindow
    resetModelRefreshState()
  }
})

test('unchanged and failed requests resolve false without dispatching', async () => {
  resetModelRefreshState()
  const target = new EventTarget()
  const previousWindow = globalThis.window
  globalThis.window = target
  try {
    let events = 0
    target.addEventListener(MODELS_REFRESHED_EVENT, () => { events += 1 })
    target.addEventListener('actforce:model-catalog-changed', () => { events += 1 })
    let now = 1_000
    assert.equal(await requestStaleModelRefresh({
      fetchImpl: async () => okJson({ completed: true, changed: false }),
      now: () => now,
    }), false)
    assert.equal(events, 0)

    now += 11_000
    assert.equal(await requestStaleModelRefresh({
      fetchImpl: async () => { throw new Error('network down') },
      now: () => now,
    }), false)
    assert.equal(events, 0)

    now += 11_000
    assert.equal(await requestStaleModelRefresh({
      fetchImpl: async () => ({ ok: false, status: 500, text: async () => '{"detail":"boom"}' }),
      now: () => now,
    }), false)
    assert.equal(events, 0)
  } finally {
    globalThis.window = previousWindow
    resetModelRefreshState()
  }
})

test('onModelsRefreshed falls back to in-module listeners without window', () => {
  const previousWindow = globalThis.window
  delete globalThis.window
  try {
    let count = 0
    const remove = onModelsRefreshed(() => { count += 1 })
    dispatchModelsRefreshed()
    assert.equal(count, 1)
    remove()
    dispatchModelsRefreshed()
    assert.equal(count, 1)
  } finally {
    if (previousWindow === undefined) delete globalThis.window
    else globalThis.window = previousWindow
  }
})
