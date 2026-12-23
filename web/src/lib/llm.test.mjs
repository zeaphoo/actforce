import assert from 'node:assert/strict'
import test from 'node:test'
import {
  cancelOAuth,
  connectProvider,
  createProvider,
  deleteProvider,
  discoverProvider,
  discoverModels,
  getModelCatalog,
  getProviderPresets,
  getProviders,
  importModels,
  logoutProviderOAuth,
  probeLocalProviders,
  queryProviderUsage,
  refreshModels,
  replyOAuth,
  request,
  sanitizeErrorText,
  setDefaultModel,
  startOAuth,
  updateProvider,
  testModel,
} from './llm.js'

function jsonResponse(body, { status = 200 } = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => (body === undefined ? '' : JSON.stringify(body)),
  }
}

function withFetch(impl, fn) {
  const original = globalThis.fetch
  globalThis.fetch = impl
  return Promise.resolve().then(fn).finally(() => {
    globalThis.fetch = original
  })
}

test('existing llm exports remain compatible and use the expected endpoints', async () => {
  const calls = []
  await withFetch(async (url, init) => {
    calls.push({ url, init })
    if (url === '/api/llm/catalog') return jsonResponse({ providers: [] })
    if (url === '/api/llm/providers') return jsonResponse([])
    if (url === '/api/llm/provider-presets') return jsonResponse({ presets: [] })
    if (url.includes('/test')) return jsonResponse({ ok: true })
    if (url.includes('/default')) return jsonResponse({ id: 'm1' })
    return jsonResponse({ ok: true })
  }, async () => {
    assert.deepEqual(await getModelCatalog(), { providers: [] })
    assert.deepEqual(await getProviders(), [])
    assert.deepEqual(await getProviderPresets(), { presets: [] })
    await createProvider({ name: 'P' })
    await updateProvider('p/1', { name: 'Q' })
    await deleteProvider('p/1')
    await discoverModels('p 1')
    await importModels('p 1', [{ model_id: 'm' }])
    await setDefaultModel('m/1')
    await testModel('m/1')
  })
  assert.equal(calls[0].url, '/api/llm/catalog')
  assert.equal(calls[3].url, '/api/llm/providers')
  assert.equal(calls[3].init.method, 'POST')
  assert.equal(calls[3].init.headers['Content-Type'], 'application/json')
  assert.equal(calls[4].url, '/api/llm/providers/p%2F1')
  assert.equal(calls[4].init.method, 'PATCH')
  assert.equal(calls[5].init.method, 'DELETE')
  assert.equal(calls[6].url, '/api/llm/providers/p%201/discover')
  assert.equal(calls[7].url, '/api/llm/providers/p%201/models/import')
  assert.equal(calls[8].url, '/api/llm/models/m%2F1/default')
  assert.equal(calls[9].url, '/api/llm/models/m%2F1/test')
  assert.equal(calls[9].init.method, 'POST')
})

test('204 and empty responses resolve to null', async () => {
  await withFetch(async () => ({ ok: true, status: 204, text: async () => '' }), async () => {
    assert.equal(await request('/api/empty'), null)
    assert.equal(await deleteProvider('x'), null)
  })
})

test('new API client methods send expected method, URL and JSON payload', async () => {
  const calls = []
  await withFetch(async (url, init) => {
    calls.push({ url, init })
    return jsonResponse({ ok: true })
  }, async () => {
    await discoverProvider({ baseUrl: 'https://x.test/v1', api: 'openai-completions', apiKey: 'sk-secret' })
    await connectProvider({ intent: 'custom', name: 'X', api: 'openai-completions', baseUrl: 'https://x.test/v1', auth: { method: 'none' } })
    await refreshModels({ stale: true })
    await probeLocalProviders()
    await queryProviderUsage('deepseek')
    await queryProviderUsage({ providerId: 'openrouter' })
    await startOAuth('anthropic')
    await replyOAuth('flow 1', { token: 't1', value: 'code' })
    await replyOAuth('flow 2', 'pasted-code')
    await cancelOAuth('flow/1')
    await logoutProviderOAuth('prov 1')
  })
  const summary = calls.map(({ url, init }) => ({
    url,
    method: init.method || 'GET',
    body: init.body,
  }))
  assert.deepEqual(summary[0], {
    url: '/api/llm/providers/discover',
    method: 'POST',
    body: JSON.stringify({ baseUrl: 'https://x.test/v1', api: 'openai-completions', apiKey: 'sk-secret' }),
  })
  assert.equal(summary[1].url, '/api/llm/providers/connect')
  assert.equal(JSON.parse(summary[1].body).auth.method, 'none')
  assert.deepEqual(JSON.parse(summary[2].body), { stale: true })
  assert.equal(summary[3].url, '/api/llm/local-providers/probe')
  assert.equal(summary[3].method, 'POST')
  assert.equal(summary[3].body, undefined)
  assert.deepEqual(JSON.parse(summary[4].body), { providerId: 'deepseek' })
  assert.deepEqual(JSON.parse(summary[5].body), { providerId: 'openrouter' })
  assert.equal(summary[6].url, '/api/llm/oauth/anthropic/start')
  assert.equal(summary[7].url, '/api/llm/oauth/flow%201/reply')
  assert.deepEqual(JSON.parse(summary[7].body), { token: 't1', value: 'code' })
  assert.deepEqual(JSON.parse(summary[8].body), { value: 'pasted-code' })
  assert.equal(summary[9].url, '/api/llm/oauth/flow%2F1/cancel')
  assert.equal(summary[10].url, '/api/llm/providers/prov%201/oauth')
  assert.equal(summary[10].method, 'DELETE')
})

test('request supports AbortSignal and bounded timeout without throwing secrets', async () => {
  const hangingFetch = (url, init) => new Promise((resolve, reject) => {
    init.signal?.addEventListener('abort', () => {
      const error = new Error('aborted')
      error.name = 'AbortError'
      reject(error)
    })
  })
  await assert.rejects(
    () => request('/api/slow', { fetchImpl: hangingFetch, timeoutMs: 20 }),
    (error) => error.name === 'TimeoutError' && error.code === 'timeout' && error.timeout === true,
  )
  const controller = new AbortController()
  const promise = request('/api/slow', { fetchImpl: hangingFetch, signal: controller.signal, timeoutMs: 5000 })
  controller.abort()
  await assert.rejects(promise, (error) => error.name === 'AbortError' && error.code === 'aborted')
  const pre = new AbortController()
  pre.abort()
  await assert.rejects(
    () => request('/api/never', { fetchImpl: hangingFetch, signal: pre.signal }),
    (error) => error.name === 'AbortError',
  )
})

test('error text is sanitized and never includes submitted credentials', async () => {
  const secret = 'sk-very-secret-key-12345'
  const bearer = 'oauth-access-token-999'
  await withFetch(async (url, init) => {
    if (url === '/api/echo') {
      return jsonResponse({ detail: `upstream rejected ${secret} and Bearer ${bearer}` }, { status: 400 })
    }
    return jsonResponse({
      ok: false,
      error: 'upstream_error',
      detail: `failed with ${secret}`,
      field: 'apiKey',
    }, { status: 502 })
  }, async () => {
    await assert.rejects(
      () => connectProvider({ auth: { method: 'apiKey', apiKey: secret } }),
      (error) => {
        assert.equal(error.status, 502)
        assert.equal(error.code, 'upstream_error')
        assert.equal(error.field, 'apiKey')
        assert.equal(error.message.includes(secret), false)
        assert.match(error.message, /\*\*\*/)
        return true
      },
    )
    await assert.rejects(
      () => request('/api/echo', {
        method: 'POST',
        body: JSON.stringify({ token: bearer }),
        headers: { Authorization: `Bearer ${bearer}` },
      }),
      (error) => {
        assert.equal(error.message.includes(bearer), false)
        assert.equal(error.message.includes(secret), false)
        return true
      },
    )
    const message = sanitizeErrorText('Bearer abcdef123456 token=xyz', ['abcdef123456'])
    assert.equal(message.includes('abcdef123456'), false)
    assert.equal(message.includes('xyz'), false)
  })
})
