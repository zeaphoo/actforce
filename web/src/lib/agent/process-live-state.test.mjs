import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'

import en from '../../locales/en.js'
import zh from '../../locales/zh.js'
import { createInitialSessionState } from './session-state.js'
import { INITIAL_STREAMING_STATE } from './streaming-message.js'
import { reduceThreadEvent } from './thread-events.js'
import { carryMessageKeys, messageRenderKeys } from './message-keys.js'
import {
  migrateProcessFold,
  processFoldKey,
  recallProcessFold,
  rememberProcessFold,
} from './process-fold.js'
import {
  LIVE_ELAPSED_MIN_MS,
  PROCESS_PEEK_MIN_MESSAGES,
  formatLiveElapsed,
  liveProcessState,
  processHeaderParts,
} from './process-live-state.js'

const t = (key, params = {}) => (
  Object.keys(params).length ? `${key}:${JSON.stringify(params)}` : key
)

function lookup(dict, key) {
  return key.split('.').reduce((acc, part) => (acc && typeof acc === 'object' ? acc[part] : undefined), dict)
}

test('live state resolves waiting, responding, tool, compacting and queued phases', () => {
  const waiting = liveProcessState({
    active: true,
    agentRunning: true,
    agentPhase: { kind: 'waiting_model' },
    anchorTimestamp: 1000,
    startedAt: 500,
    now: 9000,
    t,
  })
  assert.equal(waiting.liveStep, 'chat.waitingModel')
  assert.equal(waiting.liveSince, 1000)
  assert.equal(waiting.hasBody, false)
  assert.equal(waiting.showPeek, false)
  assert.deepEqual(waiting.parts, [])

  const responding = liveProcessState({
    active: true,
    isStreaming: true,
    streamingReply: true,
    anchorTimestamp: 1000,
    t,
  })
  assert.equal(responding.liveStep, 'chat.responding')
  assert.equal(responding.hasBody, true)

  const tool = liveProcessState({
    active: true,
    agentRunning: true,
    agentPhase: { kind: 'running_tools', tools: [{ name: 'Read' }] },
    itemCount: 1,
    t,
  })
  assert.equal(tool.liveStep, 'chat.runningNamedTool:{"name":"Read"}')
  assert.equal(tool.hasBody, true)

  const compacting = liveProcessState({
    active: true,
    isCompacting: true,
    agentPhase: { kind: 'running_tools', tools: [{ name: 'Read' }] },
    t,
  })
  assert.equal(compacting.liveStep, 'chat.compacting')

  const compactingQueued = liveProcessState({
    active: true,
    isCompacting: true,
    queuedCount: 2,
    t,
  })
  assert.equal(compactingQueued.liveStep, 'chat.compactingQueued:{"count":2}')
})

test('live state is inactive without live signals and falls back on liveSince sources', () => {
  const inactive = liveProcessState({
    active: false,
    anchorTimestamp: 1000,
    startedAt: 500,
    now: 9000,
    t,
  })
  assert.equal(inactive.liveStep, undefined)
  assert.equal(inactive.liveSince, undefined)
  assert.equal(inactive.hasBody, false)

  const fromThread = liveProcessState({
    isCompacting: true,
    startedAt: 500,
    now: 9000,
    t,
  })
  assert.equal(fromThread.liveSince, 500)

  const fromNow = liveProcessState({ isStreaming: true, now: 9000, t })
  assert.equal(fromNow.liveSince, 9000)
})

test('streaming output clears waiting_model so the live label shows responding', () => {
  let thread = {
    sessionState: createInitialSessionState(),
    streamingState: INITIAL_STREAMING_STATE,
    isRunning: false,
    isSending: false,
    startedAt: null,
    retry: null,
    queued: { steering: [], followUp: [], parked: [] },
    isCompacting: false,
  }
  thread = reduceThreadEvent(thread, { type: 'agent_start' }, { now: 500, translate: t }).thread
  assert.deepEqual(thread.sessionState.agentPhase, { kind: 'waiting_model' })
  assert.equal(
    liveProcessState({
      active: true,
      agentRunning: true,
      agentPhase: thread.sessionState.agentPhase,
      t,
    }).liveStep,
    'chat.waitingModel',
  )

  thread = reduceThreadEvent(thread, {
    type: 'message_start',
    message: { role: 'assistant', content: [{ type: 'text', text: '' }] },
  }, { now: 600, translate: t }).thread
  assert.equal(thread.sessionState.agentPhase, null)
  assert.equal(
    liveProcessState({
      active: true,
      agentRunning: true,
      isStreaming: true,
      agentPhase: thread.sessionState.agentPhase,
      streamingReply: true,
      t,
    }).liveStep,
    'chat.responding',
  )
})

test('live elapsed stays hidden under one second and updates after it', () => {
  assert.equal(formatLiveElapsed(1000, 1999), null)
  assert.equal(formatLiveElapsed(1000, 2000), '1s')
  assert.equal(formatLiveElapsed(1000, 66000), '1m 5s')
  assert.equal(formatLiveElapsed(null, 9000), null)
  assert.equal(LIVE_ELAPSED_MIN_MS, 1000)
})

test('peek threshold is messageCount 4, independent of process item count', () => {
  assert.equal(PROCESS_PEEK_MIN_MESSAGES, 4)
  const short = liveProcessState({
    active: true,
    agentRunning: true,
    messageCount: 3,
    itemCount: 10,
    t,
  })
  assert.equal(short.showPeek, false)
  assert.equal(short.hasBody, true)

  const long = liveProcessState({
    active: true,
    agentRunning: true,
    messageCount: 4,
    itemCount: 0,
    t,
  })
  assert.equal(long.showPeek, true)
})

test('header parts omit zero counts and include valid duration', () => {
  assert.deepEqual(processHeaderParts({ messageCount: 0, toolCallCount: 0, t }), [])
  assert.deepEqual(
    processHeaderParts({ messageCount: 1, toolCallCount: 1, durationMs: 2000, t }),
    ['1 chat.message', '1 chat.toolCall', 'chat.turnDuration:{"time":"2s"}'],
  )
  assert.deepEqual(
    processHeaderParts({ messageCount: 3, toolCallCount: 2, t }),
    ['3 chat.messages', '2 chat.toolCalls'],
  )
})

test('live render key stays stable while the fold key migrates to the canonical entry id', () => {
  const previous = {
    messages: [{ role: 'user', content: 'hello' }],
    entryIds: [],
    aliases: new Map(),
  }
  const liveKeys = messageRenderKeys(previous.entryIds, previous.messages.length, previous.aliases)
  assert.deepEqual(liveKeys, ['live::0'])
  const liveFoldKey = processFoldKey('session-live-stable', liveKeys[0])
  rememberProcessFold(liveFoldKey, 'peek')

  const delivered = { role: 'user', content: [{ type: 'text', text: 'hello' }], entryId: 'entry-1' }
  const next = { messages: [delivered], entryIds: ['entry-1'] }
  const aliases = carryMessageKeys(previous, next)
  assert.deepEqual(
    messageRenderKeys(next.entryIds, next.messages.length, aliases),
    ['live::0'],
    'the persisted message keeps the live render key',
  )

  const canonicalFoldKey = processFoldKey('session-live-stable', 'entry-1')
  migrateProcessFold(liveFoldKey, canonicalFoldKey)
  assert.equal(recallProcessFold(liveFoldKey), undefined)
  assert.equal(recallProcessFold(canonicalFoldKey), 'peek')
})

test('chat.responding and existing chat process keys exist in both locales', () => {
  for (const key of [
    'chat.responding',
    'chat.waitingModel',
    'chat.compacting',
    'chat.compactingQueued',
    'chat.processing.running',
    'chat.processDetails',
    'chat.processPeek',
  ]) {
    assert.equal(typeof lookup(en, key), 'string', `en missing ${key}`)
    assert.equal(typeof lookup(zh, key), 'string', `zh missing ${key}`)
    assert.notEqual(lookup(en, key).trim(), '', `en blank ${key}`)
    assert.notEqual(lookup(zh, key).trim(), '', `zh blank ${key}`)
  }
  assert.equal(lookup(en, 'chat.responding'), 'Responding...')
  assert.equal(lookup(zh, 'chat.responding'), '正在响应...')
})

test('ProcessFold source keeps waiting border, no empty body, elapsed and message-count peek', async () => {
  const source = await readFile(
    new URL('../../components/chat/ProcessFold.jsx', import.meta.url),
    'utf8',
  )
  assert.match(source, /const PROCESS_PEEK_MIN_MESSAGES = 4/)
  assert.match(source, /const showPeek = resolvedMessageCount >= PROCESS_PEEK_MIN_MESSAGES/)
  assert.match(source, /const displayFold = fold === 'peek' && !showPeek \? 'expanded' : fold/)
  assert.match(source, /function LiveElapsed\(\{ since, ariaLabelBase = '', ariaLabelTargetRef = null \}\) \{/)
  assert.match(source, /setInterval\(\(\) => setNow\(Date\.now\(\)\), 1000\)/)
  assert.match(source, /return \(\) => clearInterval\(id\)/)
  assert.match(source, /\{resolvedActive && Number\.isFinite\(liveSince\) \? \(/)
  assert.match(source, /ariaLabelTargetRef=\{headerButtonRef\}/)
  assert.match(source, /const resolvedHasBody = hasBody !== false/)
  assert.match(source, /\{visible && resolvedHasBody \? \(/)
  assert.match(source, /if \(resolvedMessageCount > 0\)/)
  assert.match(source, /if \(resolvedToolCallCount > 0\)/)
  assert.match(source, /resolvedActive && isScrollAtTail\(/)
  assert.match(source, /new MutationObserver\(pinToTail\)/)
  assert.doesNotMatch(source, /chat\.processing\.running/)
  assert.doesNotMatch(source, /PROCESS_PEEK_MIN_STEPS/)
})

test('Thread source renders waiting live group, streaming reply inside, and stable key', async () => {
  const source = await readFile(
    new URL('../../components/Thread.jsx', import.meta.url),
    'utf8',
  )
  assert.match(source, /import \{ liveProcessState \} from '\.\.\/lib\/agent\/process-live-state\.js'/)
  assert.match(source, /liveProcessState\(\{/)
  assert.match(source, /isCompacting: isCompactingNow/)
  assert.match(source, /queuedCount,/)
  assert.match(source, /streamingReply: streamingReplyActive/)
  assert.match(source, /liveStep=\{liveStep\}/)
  assert.match(source, /liveSince=\{liveSince\}/)
  assert.match(source, /hasBody=\{active \? hasLiveBody : true\}/)
  assert.match(source, /trailing=\{streamingReply\}/)
  assert.match(source, /if \(streamingReply\) streamingInsideProcessGroup = true/)
  assert.match(source, /finalAnswerNode && !streamingInsideProcessGroup \? finalAnswerNode : null/)
  assert.match(source, /key=\{`process-group-\$\{group\.processGroupKey\}`\}/)
  assert.doesNotMatch(source, /chat\.processing\.running/)
})
