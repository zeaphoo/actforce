import assert from 'node:assert/strict'
import test from 'node:test'
import {
  backAddFlow,
  createAddFlowState,
  defaultAddSegmentForView,
  escapeAddFlow,
  leaveAddFlow,
  openAddFlow,
  reduceAddFlow,
} from './model-add-flow.js'

const summary = {
  providerId: 'deepseek',
  providerName: 'DeepSeek',
  discoveredCount: 2,
  enabledCount: 2,
  defaultModel: { provider: 'deepseek', modelId: 'deepseek-chat', autoSet: true },
  discoveryWarning: null,
  enabledScopeAdjusted: false,
  canRetryDiscovery: false,
  hasAvailableModels: true,
}

test('add flow: choose -> auth -> connecting -> done and back steps through states preserving memory', () => {
  let state = createAddFlowState('auto')
  assert.equal(state.step, 'choose')
  assert.equal(state.segment, 'recommended')

  state = reduceAddFlow(state, { type: 'query', query: 'cerebras' })
  state = reduceAddFlow(state, { type: 'region', preference: 'intl' })
  state = reduceAddFlow(state, { type: 'scroll', scrollTop: 180 })
  state = reduceAddFlow(state, { type: 'segment', segment: 'custom' })
  assert.equal(state.segment, 'custom')
  assert.equal(state.query, 'cerebras')
  assert.equal(state.regionPreference, 'intl')
  assert.equal(state.scrollTop, 180)

  state = reduceAddFlow(state, { type: 'select-auth', providerId: 'openai', providerName: 'OpenAI', authType: 'oauth' })
  assert.equal(state.step, 'auth')
  state = reduceAddFlow(state, { type: 'begin-connect' })
  assert.equal(state.step, 'connecting')
  assert.equal(state.selection.providerId, 'openai')

  let back = backAddFlow(state)
  assert.equal(back.exitTo, null)
  assert.equal(back.state.step, 'auth')
  assert.equal(back.state.query, 'cerebras')
  assert.equal(back.state.regionPreference, 'intl')
  assert.equal(back.state.scrollTop, 180)
  assert.equal(back.state.segment, 'custom')

  back = backAddFlow(back.state)
  assert.equal(back.state.step, 'choose')
  assert.equal(back.state.selection, null)
  assert.equal(back.state.query, 'cerebras')
  assert.equal(back.state.regionPreference, 'intl')
  assert.equal(back.state.scrollTop, 180)

  const left = leaveAddFlow(back.state)
  assert.equal(left.step, 'choose')
  assert.equal(left.segment, 'recommended')
  assert.equal(left.query, 'cerebras')
  assert.equal(left.regionPreference, 'intl')
  assert.equal(left.scrollTop, 180)
  const reopened = openAddFlow(left, 'local')
  assert.equal(reopened.step, 'choose')
  assert.equal(reopened.segment, 'local')
  assert.equal(reopened.query, 'cerebras')
  assert.equal(reopened.regionPreference, 'intl')
  assert.equal(reopened.scrollTop, 180)
})

test('done and error states, retry and back-to-overview semantics', () => {
  let state = reduceAddFlow(createAddFlowState('cn'), {
    type: 'select-auth',
    providerId: 'deepseek',
    providerName: 'DeepSeek',
    authType: 'apikey',
  })
  state = reduceAddFlow(state, { type: 'begin-connect' })
  state = reduceAddFlow(state, { type: 'failed', message: 'HTTP 502' })
  assert.equal(state.step, 'error')
  assert.equal(state.error, 'HTTP 502')
  const retried = reduceAddFlow(state, { type: 'retry-connect' })
  assert.equal(retried.step, 'connecting')
  assert.equal(retried.error, null)

  const errorBack = backAddFlow(state)
  assert.equal(errorBack.exitTo, null)
  assert.equal(errorBack.state.step, 'auth')

  const connected = reduceAddFlow(retried, { type: 'connected', summary })
  assert.equal(connected.step, 'done')
  assert.equal(connected.summary.providerId, 'deepseek')

  const doneBack = backAddFlow(connected)
  assert.equal(doneBack.exitTo, 'overview')
  assert.equal(doneBack.state.step, 'choose')
  assert.equal(doneBack.state.selection, null)
  assert.equal(doneBack.state.regionPreference, 'cn')

  const local = reduceAddFlow(createAddFlowState('cn'), {
    type: 'begin-connect',
    providerId: 'ollama',
    providerName: 'Ollama',
    authType: 'local',
  })
  assert.equal(local.step, 'connecting')
  const localError = reduceAddFlow(local, { type: 'failed', message: 'cannot connect' })
  const localBack = backAddFlow(localError)
  assert.equal(localBack.state.step, 'choose')
  assert.equal(localBack.state.segment, 'recommended')
})

test('showAll reveals the preview and back steps to preview before leaving', () => {
  let state = createAddFlowState('auto')
  state = reduceAddFlow(state, { type: 'open-all' })
  assert.equal(state.showAll, true)
  state = reduceAddFlow(state, { type: 'scroll', scrollTop: 42 })

  const back = backAddFlow(state)
  assert.equal(back.exitTo, null)
  assert.equal(back.state.showAll, false)
  assert.equal(back.state.scrollTop, 42)

  const exited = backAddFlow(back.state)
  assert.equal(exited.exitTo, 'return')
  assert.equal(exited.state.showAll, false)
})

test('showAll, query and scroll memory survive leaving and reopening', () => {
  let state = createAddFlowState('auto')
  state = reduceAddFlow(state, { type: 'query', query: 'glm' })
  state = reduceAddFlow(state, { type: 'open-all' })
  state = reduceAddFlow(state, { type: 'scroll', scrollTop: 77 })
  const left = reduceAddFlow(state, { type: 'leave' })
  assert.equal(left.showAll, true)
  assert.equal(left.query, 'glm')
  assert.equal(left.scrollTop, 77)
  const reopened = openAddFlow(left)
  assert.equal(reopened.showAll, true)
  assert.equal(reopened.query, 'glm')
  assert.equal(reopened.scrollTop, 77)
})

test('all-services more preview closes before exiting, escape clears query first', () => {
  let state = reduceAddFlow(createAddFlowState('auto'), { type: 'query', query: 'ollama' })
  state = reduceAddFlow(state, { type: 'open-more' })
  state = reduceAddFlow(state, { type: 'scroll', scrollTop: 42 })
  const closed = backAddFlow(state)
  assert.equal(closed.exitTo, null)
  assert.equal(closed.state.revealedMore, false)
  assert.equal(closed.state.query, 'ollama')
  const exited = backAddFlow(closed.state)
  assert.equal(exited.exitTo, 'return')
  assert.equal(exited.state.query, 'ollama')
  assert.equal(exited.state.scrollTop, 42)

  let escaped = reduceAddFlow(createAddFlowState('auto'), { type: 'query', query: 'kimi' })
  escaped = reduceAddFlow(escaped, { type: 'scroll', scrollTop: 12 })
  const first = escapeAddFlow(escaped)
  assert.equal(first.exitTo, null)
  assert.equal(first.state.query, '')
  assert.equal(first.state.scrollTop, 12)
  const second = escapeAddFlow(first.state)
  assert.equal(second.exitTo, 'return')

  const eventEscape = reduceAddFlow(escaped, { type: 'escape' })
  assert.equal(eventEscape.query, '')
  const eventBack = reduceAddFlow(escaped, { type: 'back' })
  assert.equal(eventBack.step, 'choose')
})

test('default segment rules pick recommended when available otherwise local', () => {
  assert.equal(defaultAddSegmentForView(true), 'recommended')
  assert.equal(defaultAddSegmentForView(false), 'local')
})
