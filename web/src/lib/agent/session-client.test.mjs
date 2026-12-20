import assert from 'node:assert/strict'
import test from 'node:test'
import {
  buildCreateSessionPayload,
  buildOptimisticUserMessage,
  buildPromptCommand,
  collectTurnFiles,
  createResultToThread,
  isNewerSnapshotRevision,
  sessionInfoToThread,
  sessionsResponseToThreads,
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
