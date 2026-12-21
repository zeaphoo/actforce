import assert from 'node:assert/strict'
import test from 'node:test'
import {
  buildCreateSessionPayload,
  buildOptimisticUserMessage,
  buildPromptCommand,
  collectTurnFiles,
  createResultToThread,
  filterIncomingFiles,
  isNewerSnapshotRevision,
  modelSupportsImageInput,
  mergeQueueState,
  mergeRecallText,
  normalizeClearQueueResponse,
  normalizeQueueState,
  normalizeQueueTexts,
  removeOptimisticQueueMessages,
  resolveStreamingBehavior,
  runtimeStateToThreadPatch,
  sessionInfoToThread,
  sessionsResponseToThreads,
  snapshotToThreadPatch,
  uploadedToMessageAttachments,
  uploadedToPromptAttachments,
} from './session-client.js'

test('maps single-user session rows and running ids into sidebar threads', () => {
  const thread = sessionInfoToThread({
    id: 's1',
    name: 'Demo',
    cwd: '/work/app',
    created: '2026-01-01T00:00:00Z',
    modified: '2026-01-02T00:00:00Z',
    projectId: 'p1',
    projectName: 'App',
    backend: 'agentcore',
    messageCount: 3,
    firstMessage: 'hello',
  }, ['s1'])
  assert.equal(thread.id, 's1')
  assert.equal(thread.title, 'Demo')
  assert.equal(thread.running, true)
  assert.equal(thread.projectId, 'p1')
  assert.equal(thread.backend, 'agentcore')

  const fallback = sessionInfoToThread({ id: 's2', firstMessage: 'Hello   world' })
  assert.equal(fallback.title, 'Hello world')
  assert.equal(fallback.running, false)

  const list = sessionsResponseToThreads({
    sessions: [{ id: 'a' }, { id: 'b' }],
    runningSessionIds: ['b'],
  })
  assert.deepEqual(list.map((item) => [item.id, item.running]), [['a', false], ['b', true]])
})

test('snapshot revision comparison rejects equal and older revisions', () => {
  assert.equal(isNewerSnapshotRevision(null, '100:2:e2'), true)
  assert.equal(isNewerSnapshotRevision('100:2:e2', '100:2:e2'), false)
  assert.equal(isNewerSnapshotRevision('100:2:e2', '100:2:e3'), true)
  assert.equal(isNewerSnapshotRevision('100:2:e2', '100:3:e3'), true)
  assert.equal(isNewerSnapshotRevision('100:2:e2', '99:9:e9'), false)
  assert.equal(isNewerSnapshotRevision('custom-a', 'custom-b'), true)
  assert.equal(isNewerSnapshotRevision('custom-a', 'custom-a'), false)
})

test('builds optimistic user messages, prompt commands and upload attachments', () => {
  const optimistic = buildOptimisticUserMessage({
    text: 'look at this',
    timestamp: 42,
    attachments: [{
      name: 'chart.png',
      type: 'image/png',
      size: 12,
      previewUrl: 'blob:chart',
      file: { name: 'chart.png' },
    }],
  })
  assert.deepEqual(optimistic, {
    role: 'user',
    content: 'look at this',
    timestamp: 42,
    attachments: [{
      kind: 'image',
      name: 'chart.png',
      mime: 'image/png',
      type: 'image/png',
      url: 'blob:chart',
      size: 12,
    }],
  })

  const uploaded = [
    {
      file_id: 'a_1.txt',
      file_name: 'a.txt',
      file_size: 3,
      content_type: 'text/plain',
      session_id: 's1',
      path: 's1/a_1.txt',
      url: '/api/sessions/s1/files/a_1.txt',
    },
  ]
  assert.deepEqual(uploadedToPromptAttachments(uploaded), [{
    path: 's1/a_1.txt',
    name: 'a.txt',
    type: 'text/plain',
    size: 3,
  }])
  const promptAttachments = uploadedToMessageAttachments('s1', uploaded)
  assert.equal(promptAttachments[0].url, '/api/sessions/s1/files/a_1.txt')
  assert.equal(promptAttachments[0].kind, 'document')

  const command = buildPromptCommand({
    text: 'hi',
    images: [{ data: 'abc', mimeType: 'image/png' }],
    attachments: uploadedToPromptAttachments(uploaded),
    streamingBehavior: 'followUp',
  })
  assert.equal(command.type, 'prompt')
  assert.equal(command.message, 'hi')
  assert.equal(command.streamingBehavior, 'followUp')
  assert.equal(command.images.length, 1)
  assert.equal(command.attachments.length, 1)
  const steerCommand = buildPromptCommand({ text: 'now', streamingBehavior: 'steer' })
  assert.equal(steerCommand.streamingBehavior, 'steer')

  const create = buildCreateSessionPayload({
    cwd: '/work/app',
    modelId: 'm1',
    thinkingLevel: 'high',
    type: 'ensure_session',
  })
  assert.deepEqual(create, {
    cwd: '/work/app',
    llm_model_id: 'm1',
    thinking_level: 'high',
    type: 'ensure_session',
  })
  const created = createResultToThread(
    { sessionId: 's9', cwd: '/work/app', backend: 'quickpi', thinkingLevel: 'high' },
    { text: 'first question' },
  )
  assert.equal(created.id, 's9')
  assert.equal(created.title, 'first question')
})

test('collectTurnFiles merges checkpoint files with local tool writes', () => {
  const cwd = '/work/app'
  const messages = [
    {
      role: 'assistant',
      timestamp: 100,
      entryId: 'e2',
      content: [
        { type: 'toolCall', toolCallId: 'c1', toolName: 'write', input: { path: 'src/a.ts' } },
        { type: 'toolCall', toolCallId: 'c2', toolName: 'edit', input: { path: 'src/b.ts' } },
      ],
    },
    { role: 'toolResult', toolCallId: 'c1', timestamp: 110, content: [{ type: 'text', text: 'ok' }] },
    { role: 'toolResult', toolCallId: 'c2', timestamp: 120, content: [{ type: 'text', text: 'ok' }], isError: true },
  ]
  const checkpoint = {
    afterEntryId: 'e2',
    turn: 1,
    createdAt: '2026-01-01T00:00:02.000Z',
    files: [
      { filePath: '/work/app/src/a.ts', status: 'modified' },
      { filePath: '/work/app/src/c.ts', status: 'added' },
    ],
  }
  const files = collectTurnFiles(messages, checkpoint, cwd)
  const byPath = new Map(files.map((file) => [file.filePath, file]))
  assert.equal(byPath.get('/work/app/src/a.ts').status, 'modified')
  assert.deepEqual(byPath.get('/work/app/src/a.ts').sources, ['checkpoint', 'tool'])
  assert.equal(byPath.get('/work/app/src/c.ts').status, 'added')
  assert.equal(byPath.has('/work/app/src/b.ts'), false)
})


test('snapshot metadata retains tree, leaf, stats, model/thinking/tool selection and context', () => {
  const snapshot = {
    sessionId: 's1',
    snapshotRevision: '100:4:e4',
    leafId: 'e4',
    tree: [{ id: 'e1', children: [{ id: 'e4' }] }],
    stats: { userMessages: 1, assistantMessages: 1, totalMessages: 2 },
    info: {
      name: 'Demo',
      cwd: '/work/app',
      model: { provider: 'p1', id: 'm1', name: 'Model One' },
      thinkingLevel: 'high',
      toolSelection: { preset: 'default', tools: ['read', 'write'] },
      running: true,
    },
    context: {
      messages: [],
      entryIds: [],
      hasMore: false,
      model: { provider: 'p1', modelId: 'm1' },
      thinkingLevel: 'high',
    },
    turnCheckpoints: [{ oid: 'c1' }],
  }
  const patch = snapshotToThreadPatch(snapshot, {
    queued: { steering: ['keep'], followUp: [], parked: [] },
  })
  assert.equal(patch.title, 'Demo')
  assert.equal(patch.leafId, 'e4')
  assert.deepEqual(patch.tree, snapshot.tree)
  assert.deepEqual(patch.stats, snapshot.stats)
  assert.equal(patch.sessionModel.modelId, 'm1')
  assert.equal(patch.contextModel.modelId, 'm1')
  assert.equal(patch.thinkingLevel, 'high')
  assert.equal(patch.contextThinkingLevel, 'high')
  assert.deepEqual(patch.toolSelection, { preset: 'default', tools: ['read', 'write'] })
  assert.equal(patch.isRunning, true)
  assert.equal(patch.snapshotRevision, '100:4:e4')

  // Legacy snapshots without new fields keep previous values and stay safe.
  const legacy = snapshotToThreadPatch({
    info: { name: 'Old' },
    context: { messages: [], entryIds: [] },
  }, {
    tree: [{ id: 'old' }],
    stats: { totalMessages: 9 },
    leafId: 'old-leaf',
    thinkingLevel: 'low',
    queued: { steering: ['old-queue'], followUp: ['f1'], parked: [] },
  })
  assert.equal(legacy.title, 'Old')
  assert.equal(legacy.leafId, 'old-leaf')
  assert.deepEqual(legacy.tree, [{ id: 'old' }])
  assert.deepEqual(legacy.stats, { totalMessages: 9 })
  assert.equal(legacy.thinkingLevel, 'low')
  assert.equal(legacy.queued, undefined)
})

test('runtime state and queue events merge steering, followUp and parked separately', () => {
  const previous = { queued: { steering: ['old'], followUp: [], parked: [] } }
  const patch = runtimeStateToThreadPatch({
    running: true,
    isCompacting: true,
    autoCompaction: false,
    backend: 'agentcore',
    model: { provider: 'p1', id: 'm2', name: 'Model Two' },
    thinkingLevel: 'medium',
    queuedMessages: { steering: ['steer one'], followUp: ['follow one'] },
    parkedMessages: ['parked one'],
    activeTools: ['read'],
  }, { ...previous, effectiveModelId: 'old', effectiveModelName: 'Old' })
  assert.equal(patch.isRunning, true)
  assert.equal(patch.backend, 'agentcore')
  assert.equal(patch.isCompacting, true)
  assert.equal(patch.autoCompaction, false)
  assert.equal(patch.sessionModel.modelId, 'm2')
  assert.equal(patch.effectiveModelId, 'm2')
  assert.equal(patch.effectiveModelName, 'Model Two')
  assert.equal(patch.thinkingLevel, 'medium')
  assert.deepEqual(patch.activeTools, ['read'])
  assert.deepEqual(patch.queued, {
    steering: ['steer one'],
    followUp: ['follow one'],
    parked: ['parked one'],
  })

  const queueEvent = mergeQueueState(patch.queued, {
    queuedMessages: { steering: [], followUp: ['next'] },
    parkedMessages: ['parked two'],
  })
  assert.deepEqual(queueEvent, {
    steering: [],
    followUp: ['next'],
    parked: ['parked two'],
  })
  // Older queue_update without parkedMessages keeps the parked queue.
  const legacyEvent = mergeQueueState(queueEvent, {
    queuedMessages: { steering: ['s2'], followUp: [] },
  })
  assert.deepEqual(legacyEvent, {
    steering: ['s2'],
    followUp: [],
    parked: ['parked two'],
  })
  // State without queue fields does not clobber an existing queue.
  const noQueue = runtimeStateToThreadPatch({ running: false }, previous)
  assert.equal(noQueue.isRunning, false)
  assert.equal(noQueue.queued, undefined)
})


test('normalizes legacy queue payloads and clearQueue recall data', () => {
  assert.deepEqual(normalizeQueueState({ count: 2 }), {
    steering: [],
    followUp: [],
    parked: [],
  })
  assert.deepEqual(normalizeQueueState(['legacy one', 'legacy two']), {
    steering: [],
    followUp: ['legacy one', 'legacy two'],
    parked: [],
  })
  assert.deepEqual(normalizeQueueState({
    steering: ['s1'],
    followUp: [{ text: 'f1' }, { content: [{ type: 'text', text: 'f2' }] }],
    parked: ['p1'],
  }), {
    steering: ['s1'],
    followUp: ['f1', 'f2'],
    parked: ['p1'],
  })
  assert.deepEqual(normalizeQueueTexts([{ text: 'next' }, '', null, 'plain']), ['next', 'plain'])

  const fromCount = mergeQueueState({ count: 2 }, {
    queuedMessages: { steering: ['s'], followUp: ['f'] },
    parkedMessages: ['p'],
  })
  assert.deepEqual(fromCount, {
    steering: ['s'],
    followUp: ['f'],
    parked: ['p'],
  })
  assert.deepEqual(mergeQueueState(fromCount, { queued: ['legacy'] }), {
    steering: [],
    followUp: ['legacy'],
    parked: ['p'],
  })
  assert.deepEqual(mergeQueueState(fromCount, { queued: { count: 0 } }), {
    steering: [],
    followUp: [],
    parked: ['p'],
  })

  const recall = normalizeClearQueueResponse({
    success: true,
    data: {
      cleared: 3,
      steering: ['steer one'],
      followUp: ['follow one'],
      parked: ['parked one'],
      queuedMessages: { steering: ['steer one'], followUp: ['follow one'] },
      parkedMessages: ['parked one'],
    },
  })
  assert.deepEqual(recall, {
    steering: ['steer one'],
    followUp: ['follow one'],
    parked: ['parked one'],
    cleared: 3,
    texts: ['steer one', 'follow one', 'parked one'],
    text: 'steer one\n\nfollow one\n\nparked one',
  })
  assert.equal(mergeRecallText('', recall.text), recall.text)
  assert.equal(mergeRecallText('draft\n', recall.text), `draft\n\n${recall.text}`)
  assert.equal(mergeRecallText('draft', ''), 'draft')

  assert.equal(resolveStreamingBehavior({ requested: 'steer', isRunning: true }), 'steer')
  assert.equal(resolveStreamingBehavior({ requested: 'followUp', isRunning: false }), 'followUp')
  assert.equal(resolveStreamingBehavior({ isRunning: true }), 'followUp')
  assert.equal(resolveStreamingBehavior({ isRunning: false }), undefined)
  assert.equal(resolveStreamingBehavior({ requested: 'invalid', isRunning: true }), 'followUp')

  const messages = [
    { role: 'user', content: 'running prompt' },
    { role: 'assistant', content: [{ type: 'text', text: 'working' }] },
    { role: 'user', content: 'queued steer' },
    { role: 'user', content: 'queued follow', attachments: [{ name: 'a.txt' }] },
  ]
  const kept = removeOptimisticQueueMessages(messages, [
    'queued steer',
    'queued follow\n\n## Attachments\n- a.txt: uploads/a.txt',
  ])
  assert.deepEqual(kept.map((message) => message.content), [
    'running prompt',
    [{ type: 'text', text: 'working' }],
  ])
  assert.equal(removeOptimisticQueueMessages(messages, ['missing']), messages)
})


test('validates image attachment limits and model image capability', () => {
  const existing = [{ name: 'a.png', type: 'image/png', size: 10 }]
  const files = [
    { name: 'b.jpg', type: 'image/jpeg', size: 5 },
    { name: 'huge.png', type: 'image/png', size: 11 },
    { name: 'doc.pdf', type: 'application/pdf', size: 999999999 },
  ]
  const { accepted, rejected } = filterIncomingFiles(existing, files, {
    maxImages: 3,
    maxImageBytes: 10,
  })
  assert.deepEqual(accepted.map((file) => file.name), ['b.jpg', 'doc.pdf'])
  assert.deepEqual(rejected.map((item) => [item.file.name, item.reason]), [
    ['huge.png', 'image_too_large'],
  ])
  const overCount = filterIncomingFiles(
    [
      { name: '1.png', type: 'image/png' },
      { name: '2.png', type: 'image/png' },
    ],
    [{ name: '3.png', type: 'image/png' }],
    { maxImages: 2 },
  )
  assert.equal(overCount.accepted.length, 0)
  assert.equal(overCount.rejected[0].reason, 'image_count')

  assert.equal(modelSupportsImageInput({ input: ['text', 'image'] }), true)
  assert.equal(modelSupportsImageInput({ input: ['text'] }), false)
  assert.equal(modelSupportsImageInput({ input: [] }), null)
  assert.equal(modelSupportsImageInput(null), null)
})
