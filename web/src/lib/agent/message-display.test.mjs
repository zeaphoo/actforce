import assert from 'node:assert/strict'
import test from 'node:test'
import {
  THINKING_PIECE_CHARS,
  collapsesProcessDetails,
  collectToolResultMap,
  countToolCallBlocks,
  createThinkingLoader,
  extractMessageAttachments,
  getAssistantErrorMessage,
  getDisplayableAssistantBlocks,
  getThinkingPreview,
  getToolResultImages,
  getToolResultText,
  hasAssistantAnswer,
  isAssistantTruncated,
  isHiddenCustomMessage,
  isInterruptedToolResult,
  isMessageGroupAnchor,
  pairToolCalls,
  resolveThinkingUrl,
  splitFinalAssistantBlocks,
  splitThinkingPieces,
  summarizeToolSteps,
  toolResultStatus,
} from './message-display.js'

function assistant(content) {
  return { role: 'assistant', provider: 'test', model: 'test', content }
}

const joinPieces = (pieces) => pieces.map(({ text, lineBreak }) => (lineBreak ? `${text}\n` : text)).join('')

test('thinking previews use the first nonblank line, strip ANSI and bound Unicode length', () => {
  assert.equal(getThinkingPreview(' \r\n **First line** \r\nSecond'), '**First line**')
  assert.equal(getThinkingPreview('First\rSecond'), 'First')
  assert.equal(getThinkingPreview(' \n\t'), '')
  assert.equal(getThinkingPreview('\u{1F4A1}'.repeat(300)), '\u{1F4A1}'.repeat(240))
  assert.equal(
    getThinkingPreview('\x1b[38;5;5mThinking:\x1b[39m\x1b[2m ...'),
    'Thinking: ...',
  )
})

test('splitThinkingPieces round-trips and keeps pieces stable while streaming', () => {
  const P = THINKING_PIECE_CHARS
  const full = 'Wait, let me reconsider the config path.\n'.repeat(Math.ceil((P * 4) / 40))
  let previous = []
  for (let end = 1, step = 0; end <= full.length; end += 1 + (step++ % 37)) {
    const pieces = splitThinkingPieces(full.slice(0, end))
    assert.equal(joinPieces(pieces), full.slice(0, end))
    assert.deepEqual(pieces.slice(0, previous.length - 1), previous.slice(0, -1))
    previous = pieces
  }
  assert.ok(previous.length >= 2)
  assert.deepEqual(splitThinkingPieces(`${'x'.repeat(P * 3)}`), [
    { text: 'x'.repeat(2 * P), lineBreak: false },
    { text: 'x'.repeat(P), lineBreak: false },
  ])
})

test('splits final answer blocks from process blocks and handles empty thinking', () => {
  const message = assistant([
    { type: 'thinking', thinking: 'work through it' },
    { type: 'toolCall', toolCallId: 'call-1', toolName: 'bash', input: {} },
    { type: 'text', text: 'Final answer' },
    { type: 'image', source: { type: 'url', url: 'https://example.com/final.png' } },
  ])
  const split = splitFinalAssistantBlocks(message)
  assert.deepEqual(split.answerBlocks.map((block) => block.type), ['text', 'image'])
  assert.deepEqual(split.processBlocks.map((block) => block.type), ['thinking', 'toolCall'])
  assert.equal(countToolCallBlocks(split.processBlocks), 1)
  assert.equal(collapsesProcessDetails({ ...message, content: split.answerBlocks }), true)

  const preToolText = assistant([
    { type: 'text', text: 'I will inspect the repo first.' },
    { type: 'toolCall', toolCallId: 'call-1', toolName: 'bash', input: {} },
    { type: 'text', text: 'Final answer' },
  ])
  assert.deepEqual(splitFinalAssistantBlocks(preToolText).processBlocks.map((b) => b.type), ['text', 'toolCall'])
  assert.equal(splitFinalAssistantBlocks(preToolText).answerBlocks[0].text, 'Final answer')

  const onlyTool = assistant([
    { type: 'thinking', thinking: 'work through it' },
    { type: 'text', text: 'I need to call a tool.' },
    { type: 'toolCall', toolCallId: 'call-1', toolName: 'bash', input: {} },
  ])
  assert.deepEqual(splitFinalAssistantBlocks(onlyTool).answerBlocks, [])

  assert.deepEqual(
    getDisplayableAssistantBlocks(assistant([
      { type: 'thinking', thinking: '' },
      { type: 'text', text: 'Answer' },
    ])).map((block) => block.type),
    ['text'],
  )
  assert.deepEqual(
    getDisplayableAssistantBlocks(assistant([
      { type: 'thinking', thinking: '' },
      { type: 'text', text: 'Partial' },
    ]), { isStreaming: true }).map((block) => block.type),
    ['thinking', 'text'],
  )
  assert.deepEqual(
    getDisplayableAssistantBlocks(assistant([
      { type: 'thinking', thinking: '', deferred: true },
      { type: 'text', text: 'Answer' },
    ])).map((block) => block.type),
    ['thinking', 'text'],
  )
})

test('derives provider errors, truncation and answer presence', () => {
  const error = { ...assistant([]), stopReason: 'error', errorMessage: ' forbidden ' }
  assert.equal(getAssistantErrorMessage(error), 'forbidden')
  assert.equal(getAssistantErrorMessage(error, { isStreaming: true }), null)
  assert.equal(
    getAssistantErrorMessage({ ...assistant([]), stopReason: 'error' }),
    'Unknown provider error',
  )
  assert.equal(getAssistantErrorMessage({ ...assistant([]), stopReason: 'stop' }), null)

  const truncated = { ...assistant([{ type: 'thinking', thinking: 'long' }]), stopReason: 'length' }
  assert.equal(isAssistantTruncated(truncated), true)
  assert.equal(isAssistantTruncated(truncated, { isStreaming: true }), false)
  assert.equal(isAssistantTruncated({ ...assistant([]), stopReason: 'stop' }), false)

  assert.equal(hasAssistantAnswer(assistant([{ type: 'thinking', thinking: 'x' }])), false)
  assert.equal(hasAssistantAnswer(assistant([{ type: 'text', text: '  ' }])), false)
  assert.equal(hasAssistantAnswer(assistant([{ type: 'text', text: 'ok' }])), true)
  assert.equal(collapsesProcessDetails(null), false)
  assert.equal(collapsesProcessDetails(assistant([{ type: 'text', text: ' \n' }])), false)
})

test('custom message visibility and turn anchors follow transcript rules', () => {
  assert.equal(isHiddenCustomMessage({ role: 'custom', customType: 'x', display: false }), true)
  assert.equal(isHiddenCustomMessage({ role: 'custom', customType: 'x' }), true)
  assert.equal(isHiddenCustomMessage({ role: 'user', content: 'hi' }), false)
  assert.equal(isMessageGroupAnchor({ role: 'user', content: 'hi' }), true)
  assert.equal(isMessageGroupAnchor({
    role: 'custom', customType: 'compaction', content: 'summary', display: true,
  }), true)
  assert.equal(isMessageGroupAnchor({
    role: 'custom', customType: 'actforce:process', content: 'step', display: true,
  }), false)
  assert.equal(isMessageGroupAnchor({
    role: 'custom', customType: 'compaction', content: 'summary', display: false,
  }), false)
  assert.equal(isMessageGroupAnchor({
    role: 'custom', customType: 'actforce:subagent-notification', content: 'done', display: true,
  }), true)
  assert.equal(isHiddenCustomMessage({
    role: 'custom', customType: 'actforce:subagent-status', display: true,
  }), true)
  assert.equal(isHiddenCustomMessage({
    role: 'custom', customType: 'actforce:subagent-notification', display: true,
  }), false)
})

test('pairs tool calls with results and derives running/success/error/interrupted status', () => {
  assert.equal(toolResultStatus(undefined), 'running')
  assert.equal(toolResultStatus({ role: 'toolResult', isError: false }), 'success')
  assert.equal(toolResultStatus({ role: 'toolResult', isError: true }), 'error')
  assert.equal(toolResultStatus({ role: 'toolResult', isError: true, actforceInterrupted: true }), 'interrupted')
  assert.equal(isInterruptedToolResult({ piStarInterrupted: true }), true)
  assert.equal(isInterruptedToolResult({}), false)

  const messages = [
    {
      role: 'assistant',
      timestamp: 10,
      content: [
        { type: 'toolCall', toolCallId: 'c1', toolName: 'write', input: { path: 'a.txt' } },
        { type: 'toolCall', toolCallId: 'c2', toolName: 'bash', input: { command: 'false' } },
        { type: 'toolCall', toolCallId: 'c3', toolName: 'bash', input: { command: 'sleep' } },
        { type: 'toolCall', toolCallId: 'c4', toolName: 'read', input: { path: 'x' } },
      ],
    },
    {
      role: 'toolResult',
      toolCallId: 'c1',
      toolName: 'write',
      content: [{ type: 'text', text: 'ok' }],
      isError: false,
      timestamp: 20,
      durationMs: 5,
    },
    {
      role: 'toolResult',
      toolCallId: 'c2',
      toolName: 'bash',
      content: [{ type: 'text', text: 'boom' }],
      isError: true,
      timestamp: 21,
    },
    {
      role: 'toolResult',
      toolCallId: 'c4',
      toolName: 'read',
      content: [],
      isError: true,
      actforceInterrupted: true,
      timestamp: 22,
    },
  ]
  const steps = pairToolCalls(messages)
  assert.deepEqual(steps.map((step) => [step.toolCallId, step.status]), [
    ['c1', 'success'],
    ['c2', 'error'],
    ['c3', 'running'],
    ['c4', 'interrupted'],
  ])
  assert.equal(steps[0].resultText, 'ok')
  assert.equal(steps[1].resultText, 'boom')
  assert.equal(steps[0].durationMs, 5)
  assert.equal(steps[2].result, undefined)
  assert.equal(steps[3].durationMs, 12)
  assert.deepEqual(summarizeToolSteps(steps), {
    total: 4,
    running: 1,
    success: 1,
    error: 1,
    interrupted: 1,
    currentToolName: 'bash',
  })
  assert.equal(collectToolResultMap(messages).size, 3)
})

test('extracts attachments from legacy arrays, image blocks and deferred media', () => {
  const attachments = extractMessageAttachments({
    role: 'user',
    timestamp: 100,
    entryId: 'e1',
    attachments: [
      {
        file_id: 'report_1.pdf',
        file_name: 'report.pdf',
        file_size: 123,
        content_type: 'application/pdf',
        path: 's1/report_1.pdf',
        url: '/api/sessions/s1/files/report_1.pdf',
      },
    ],
    content: [
      { type: 'text', text: 'look' },
      {
        type: 'image',
        source: { type: 'url', url: '/api/sessions/s1/files/pic.png', media_type: 'image/png' },
      },
      { type: 'image', deferred: true, mediaType: 'image/jpeg', url: '/api/sessions/s1/files/photo.jpg' },
    ],
  })
  assert.equal(attachments.length, 3)
  assert.deepEqual(
    attachments.map((item) => [item.kind, item.name, item.url]),
    [
      ['document', 'report.pdf', '/api/sessions/s1/files/report_1.pdf'],
      ['image', 'pic.png', '/api/sessions/s1/files/pic.png'],
      ['image', 'photo.jpg', '/api/sessions/s1/files/photo.jpg'],
    ],
  )
  assert.equal(attachments[0].mime, 'application/pdf')
  assert.equal(attachments[0].size, 123)
  assert.equal(attachments[2].deferred, true)
  assert.equal(attachments[2].mime, 'image/jpeg')
})


test('deferred thinking loader builds/prefers URLs, caches Promises and retries failures', async () => {
  assert.equal(
    resolveThinkingUrl({ sessionId: 's 1', entryId: 'e/1', blockIndex: 2 }),
    '/api/sessions/s%201/entries/e%2F1/thinking?blockIndex=2',
  )
  assert.equal(
    resolveThinkingUrl({
      sessionId: 's1',
      entryId: 'e1',
      blockIndex: 0,
      url: '/api/sessions/s1/entries/e1/thinking?blockIndex=0',
    }),
    '/api/sessions/s1/entries/e1/thinking?blockIndex=0',
  )
  assert.equal(resolveThinkingUrl({ sessionId: 's1', entryId: 'e1', blockIndex: 0 }), '/api/sessions/s1/entries/e1/thinking?blockIndex=0')
  assert.equal(resolveThinkingUrl({ sessionId: 's1' }), null)

  const calls = []
  let failNext = false
  const loader = createThinkingLoader(async (url) => {
    calls.push(url)
    if (failNext) {
      failNext = false
      return { ok: false, status: 503, json: async () => ({ message: 'nope' }) }
    }
    return {
      ok: true,
      status: 200,
      json: async () => ({
        type: 'thinking',
        thinking: 'full thinking text',
        entryId: 'e1',
        blockIndex: 0,
        deferred: false,
      }),
    }
  })
  const target = { sessionId: 's1', entryId: 'e1', blockIndex: 0 }
  const first = loader.load(target)
  const second = loader.load(target)
  assert.equal(first, second)
  assert.equal(await first, 'full thinking text')
  assert.equal(calls.length, 1)
  assert.equal(await loader.load(target), 'full thinking text')
  assert.equal(calls.length, 1)

  const failingTarget = { url: '/api/sessions/s1/entries/e2/thinking?blockIndex=1' }
  failNext = true
  await assert.rejects(() => loader.load(failingTarget), /HTTP 503/)
  assert.equal(loader.peek(failingTarget), null)
  assert.equal(await loader.load(failingTarget), 'full thinking text')
  assert.equal(calls.length, 3)

  // Also accepts a nested block object response.
  const nested = createThinkingLoader(async () => ({
    ok: true,
    json: async () => ({ block: { thinking: 'nested text' } }),
  }))
  assert.equal(await nested.load({ url: '/x' }), 'nested text')

  // Missing URL rejects without calling fetch.
  let fetchCalled = false
  const empty = createThinkingLoader(async () => {
    fetchCalled = true
    throw new Error('should not fetch')
  })
  await assert.rejects(() => empty.load({ sessionId: 's1' }), /unavailable/)
  assert.equal(fetchCalled, false)
})


test('tool result helpers keep text and image blocks side by side', () => {
  const result = {
    role: 'toolResult',
    content: [
      { type: 'text', text: 'first line\nsecond' },
      { type: 'image', data: 'aGVsbG8=', mimeType: 'image/png' },
      {
        type: 'image',
        deferred: true,
        mediaType: 'image/jpeg',
        url: '/api/sessions/s/entries/t/media/2',
      },
      {
        type: 'image',
        source: { type: 'url', url: 'https://example.com/pic.webp', media_type: 'image/webp' },
      },
      { type: 'text', text: 'tail' },
    ],
  }
  assert.equal(getToolResultText(result), 'first line\nsecond\ntail')
  const images = getToolResultImages(result)
  assert.equal(images.length, 3)
  assert.equal(images[0].url, 'data:image/png;base64,aGVsbG8=')
  assert.equal(images[0].mime, 'image/png')
  assert.equal(images[1].url, '/api/sessions/s/entries/t/media/2')
  assert.equal(images[1].deferred, true)
  assert.equal(images[2].mime, 'image/webp')
  assert.equal(images[2].name, 'pic.webp')
  assert.deepEqual(getToolResultImages({ content: 'plain' }), [])
  assert.deepEqual(getToolResultImages(null), [])
})
