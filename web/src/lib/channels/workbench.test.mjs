import assert from 'node:assert/strict'
import test from 'node:test'
import {
  addableParticipants,
  applyWorkStateEvent,
  canEditWorkSettings,
  canManageWork,
  createWorkbenchActions,
  executionRecordsView,
  executionSessionMeta,
  findCurrentExecutionThread,
  isExecutionThread,
  isWorkChannel,
  normalizeParticipantList,
  normalizeWorkSnapshot,
  participantControls,
  participantInitial,
  sessionEntriesForRun,
  sessionEntryItems,
  validateThinkingInterval,
  workControlButtons,
  workExecutionOf,
} from './workbench.js'

test('channel and execution thread predicates', () => {
  assert.equal(isWorkChannel({ kind: 'work' }), true)
  assert.equal(isWorkChannel({ kind: 'chat' }), false)
  assert.equal(isWorkChannel(null), false)

  const thread = {
    id: 'th1',
    settings: {
      work_execution: {
        run_id: 'run_1',
        session_id: 'sess_1',
        role: 'execution',
        status: 'running',
      },
    },
  }
  assert.equal(isExecutionThread(thread), true)
  assert.equal(workExecutionOf(thread).run_id, 'run_1')
  assert.equal(isExecutionThread({ id: 't', settings: {} }), false)
  assert.equal(workExecutionOf({ settings: { work_execution: { role: 'execution' } } }), null)
  assert.equal(workExecutionOf({ settings: { work_execution: { run_id: 'x', role: 'other' } } }), null)
})

test('work management is limited to owner and admin', () => {
  const channel = { id: 'ch1', owner_identity_id: 'owner' }
  assert.equal(canManageWork({ channel, user: { role: 'member' }, identityId: 'owner' }), true)
  assert.equal(canManageWork({ channel, user: { role: 'admin' }, identityId: 'someone' }), true)
  assert.equal(canManageWork({ channel, user: { role: 'member' }, identityId: 'member' }), false)
  assert.equal(canManageWork({ channel: null, user: { role: 'admin' }, identityId: 'x' }), false)
})

test('participant controls hide add/remove for ordinary members and protect owner/agent', () => {
  const owner = { identity_id: 'owner', role: 'owner', kind: 'user' }
  const agent = { identity_id: 'agent:ch1', role: 'agent', kind: 'agent' }
  const member = { identity_id: 'bob', role: 'member', kind: 'user' }

  assert.deepEqual(participantControls({ canManage: true, participant: owner }), {
    canManage: true,
    canAdd: true,
    canRemove: false,
    canRemoveSelf: false,
  })
  assert.equal(participantControls({ canManage: true, participant: agent }).canRemove, false)
  assert.equal(participantControls({ canManage: true, participant: member }).canRemove, true)
  const readonly = participantControls({ canManage: false, participant: member, currentIdentityId: 'bob' })
  assert.equal(readonly.canManage, false)
  assert.equal(readonly.canAdd, false)
  assert.equal(readonly.canRemove, false)
})

test('participants normalize, sort owner/agent/member, and produce add candidates', () => {
  const list = normalizeParticipantList([
    { identity_id: 'zed', role: 'member', kind: 'user', display_name: 'Zed' },
    { identity_id: 'agent:ch1', role: 'agent', kind: 'agent', display_name: 'Agent' },
    { identity_id: 'owner', role: 'owner', kind: 'user' },
    { identity_id: 'amy', role: 'member', kind: 'user', display_name: 'Amy' },
    null,
    { role: 'member' },
  ])
  assert.deepEqual(
    list.map((entry) => entry.identity_id),
    ['owner', 'agent:ch1', 'amy', 'zed'],
  )
  assert.equal(list[0].display_name, 'owner')
  assert.equal(participantInitial(list[2]), 'A')

  const identities = [
    { id: 'owner', display_name: 'Owner' },
    { id: 'amy', display_name: 'Amy' },
    { id: 'cat', display_name: 'Cat' },
    { id: 'agent:ch1', display_name: 'Agent' },
  ]
  const candidates = addableParticipants(identities, list)
  assert.deepEqual(candidates.map((entry) => entry.id), ['cat'])
  assert.equal(candidates[0].display_name, 'Cat')
})

test('work snapshot normalizes defaults and control buttons respect permission/status', () => {
  const snapshot = normalizeWorkSnapshot({
    status: 'active',
    goal: 'ship it',
    rules: ['be careful', ''],
    plan: ['step 1', 'step 2'],
    thinking_interval_secs: 60,
    next_think_at: '2026-01-01T00:00:00Z',
    revision: 4,
    updated_at: '2026-01-01T00:00:00Z',
  })
  assert.equal(snapshot.status, 'active')
  assert.deepEqual(snapshot.rules, ['be careful'])
  assert.equal(snapshot.current_execution, null)
  assert.deepEqual(
    workControlButtons({ snapshot, canManage: true }).map((button) => button.action),
    ['pause', 'stop'],
  )
  assert.deepEqual(
    workControlButtons({
      snapshot: normalizeWorkSnapshot({ status: 'paused' }),
      canManage: true,
    }).map((button) => button.action),
    ['resume', 'stop'],
  )
  assert.deepEqual(
    workControlButtons({
      snapshot: normalizeWorkSnapshot({ status: 'stopped' }),
      canManage: true,
    }).map((button) => button.action),
    ['start'],
  )
  assert.deepEqual(workControlButtons({ snapshot, canManage: false }), [])
  assert.equal(canEditWorkSettings(snapshot, true), true)
  assert.equal(canEditWorkSettings(snapshot, false), false)
  assert.equal(canEditWorkSettings(null, true), false)

  const empty = normalizeWorkSnapshot(null)
  assert.equal(empty.status, 'stopped')
  assert.equal(empty.goal, '')
  assert.deepEqual(empty.rules, [])
  assert.equal(empty.thinking_interval_secs, 300)
})

test('applyWorkStateEvent records seq/revision/status and ignores stale updates', () => {
  const initial = new Map()
  const first = applyWorkStateEvent(initial, {
    type: 'work.state.update',
    channel_id: 'ch1',
    seq: 5,
    data: { revision: 3, status: 'active' },
  })
  assert.notEqual(first, initial)
  assert.deepEqual(first.get('ch1'), { seq: 5, revision: 3, status: 'active' })

  const staleSeq = applyWorkStateEvent(first, {
    type: 'work.state.update',
    channel_id: 'ch1',
    seq: 5,
    data: { revision: 4, status: 'paused' },
  })
  assert.equal(staleSeq, first)

  const staleRevision = applyWorkStateEvent(first, {
    type: 'work.state.update',
    channel_id: 'ch1',
    seq: 6,
    data: { revision: 3, status: 'stopped' },
  })
  assert.equal(staleRevision, first)

  const next = applyWorkStateEvent(first, {
    type: 'work.state.update',
    channel_id: 'ch1',
    seq: 7,
    data: { revision: 4, status: 'paused' },
  })
  assert.deepEqual(next.get('ch1'), { seq: 7, revision: 4, status: 'paused' })
  assert.deepEqual(first.get('ch1'), { seq: 5, revision: 3, status: 'active' })

  assert.equal(
    applyWorkStateEvent(next, { type: 'message.create', channel_id: 'ch1' }),
    next,
  )
})

test('execution records filter, sort, pin current execution and support archived toggle', () => {
  const mk = (id, status, updatedAt, extra = {}) => ({
    id,
    name: `Execution ${id}`,
    updated_at: updatedAt,
    archived: Boolean(extra.archived),
    settings: {
      work_execution: {
        run_id: extra.run_id || `run_${id}`,
        session_id: `sess_${id}`,
        role: 'execution',
        status,
        directive: `directive ${id}`,
        summary: `summary ${id}`,
        started_at: updatedAt,
        finished_at: null,
        ...extra.meta,
      },
    },
  })
  const threads = [
    mk('a', 'succeeded', '2026-01-01T00:00:00Z'),
    mk('b', 'succeeded', '2026-01-03T00:00:00Z'),
    mk('c', 'succeeded', '2026-01-04T00:00:00Z', {
      archived: true,
      run_id: 'run_old',
    }),
    mk('d', 'failed', '2026-01-02T00:00:00Z'),
    mk('r', 'running', '2026-01-01T00:00:00Z'),
    { id: 'normal', updated_at: '2026-01-05T00:00:00Z', settings: {} },
  ]
  const currentExecution = {
    run_id: 'run_r',
    thread_id: 'r',
    status: 'running',
    started_at: '2026-01-01T00:00:00Z',
    session_id: 'sess_r',
  }
  const records = executionRecordsView({ threads, currentExecution, includeArchived: false })
  assert.deepEqual(
    records.map((entry) => entry.thread_id),
    ['r', 'b', 'd', 'a'],
  )
  assert.equal(records[0].pinned, true)
  assert.equal(records[0].status, 'running')
  assert.equal(records[0].started, '2026-01-01T00:00:00Z')
  assert.equal(records[0].finished, null)
  assert.equal(records.find((entry) => entry.thread_id === 'c'), undefined)
  assert.equal(findCurrentExecutionThread(threads, currentExecution).id, 'r')

  const withArchived = executionRecordsView({ threads, currentExecution, includeArchived: true })
  assert.ok(withArchived.some((entry) => entry.thread_id === 'c' && entry.archived))
  assert.deepEqual(executionRecordsView({ threads: [], currentExecution: null }), [])
})

test('execution session metadata and run entries parse and filter empty values', () => {
  const thread = {
    id: 't1',
    settings: {
      work_execution: {
        run_id: 'run_1',
        session_id: 'sess_1',
        role: 'execution',
        status: 'running',
        directive: 'do it',
        summary: '',
        error: null,
        started_at: 'start',
        finished_at: null,
        entry_start: 2,
        entry_end: null,
      },
    },
  }
  const meta = executionSessionMeta(thread)
  assert.equal(meta.running, true)
  assert.equal(meta.entry_start, 2)
  assert.equal(meta.entry_end, null)
  assert.equal(meta.error, null)

  const parsed = sessionEntriesForRun({
    session_id: 'sess_1',
    run_id: 'run_1',
    status: 'running',
    running: true,
    entry_start: 2,
    entry_end: null,
    entries: [null, '', {}, { type: 'message' }],
  })
  assert.equal(parsed.entries.length, 1)
  assert.equal(parsed.running, true)
  assert.equal(parsed.entry_start, 2)
  assert.equal(parsed.entry_end, null)

  const empty = sessionEntriesForRun(null)
  assert.deepEqual(empty.entries, [])
  assert.equal(empty.running, false)
})

test('session entry items summarize messages, thinking and tools without system/custom noise', () => {
  const entries = [
    { type: 'custom', customType: 'autonomy_role', data: { role: 'execution' } },
    { type: 'custom_message', customType: 'hidden', display: false, content: 'secret' },
    {
      id: 'u1',
      type: 'message',
      timestamp: 't1',
      message: { role: 'user', content: [{ type: 'text', text: 'run this' }] },
    },
    {
      id: 'a1',
      type: 'message',
      timestamp: 't2',
      message: {
        role: 'assistant',
        content: [
          { type: 'thinking', thinking: 'considering' },
          { type: 'toolCall', id: 'call1', toolName: 'bash', input: { command: 'ls' } },
          { type: 'text', text: 'Done' },
        ],
      },
    },
    {
      id: 'r1',
      type: 'message',
      message: { role: 'toolResult', toolName: 'bash', content: 'file.txt' },
    },
    { id: 's1', type: 'message', message: { role: 'system', content: 'hidden' } },
  ]
  const items = sessionEntryItems(entries)
  assert.deepEqual(
    items.map((item) => item.kind),
    ['user', 'thinking', 'tool', 'assistant', 'tool_result'],
  )
  assert.equal(items[2].tool_name, 'bash')
  assert.match(items[2].text, /"command": "ls"/)
  assert.equal(items[4].text, 'file.txt')
})

test('validateThinkingInterval accepts integers in range only', () => {
  assert.equal(validateThinkingInterval(5), 5)
  assert.equal(validateThinkingInterval('300'), 300)
  assert.equal(validateThinkingInterval(86400), 86400)
  assert.equal(validateThinkingInterval(4), null)
  assert.equal(validateThinkingInterval(86401), null)
  assert.equal(validateThinkingInterval(60.5), null)
  assert.equal(validateThinkingInterval('abc'), null)
})

function makeApi() {
  let snapshot = {
    autonomy_agent_id: 'aa_1',
    status: 'stopped',
    goal: '',
    rules: [],
    plan: [],
    thinking_interval_secs: 300,
    next_think_at: null,
    current_execution: null,
    revision: 1,
    updated_at: '2026-01-01T00:00:00Z',
  }
  let participants = [
    { identity_id: 'owner', role: 'owner', kind: 'user', display_name: 'Owner' },
    { identity_id: 'agent:ch1', role: 'agent', kind: 'agent', display_name: 'Agent' },
  ]
  const calls = []
  const api = {
    calls,
    async getWork(channelId) {
      calls.push(['getWork', channelId])
      return { ...snapshot }
    },
    async patchWork(channelId, payload) {
      calls.push(['patchWork', channelId, payload])
      if (payload.revision === 1) {
        const error = new Error('conflict')
        error.status = 409
        error.code = 'revision_conflict'
        throw error
      }
      snapshot = {
        ...snapshot,
        goal: payload.goal ?? snapshot.goal,
        rules: payload.rules ?? snapshot.rules,
        revision: snapshot.revision + 1,
      }
      return { ...snapshot }
    },
    async startWork(channelId) {
      calls.push(['startWork', channelId])
      snapshot = { ...snapshot, status: 'active', revision: snapshot.revision + 1 }
      return { ...snapshot }
    },
    async pauseWork(channelId) {
      calls.push(['pauseWork', channelId])
      snapshot = { ...snapshot, status: 'paused', revision: snapshot.revision + 1 }
      return { ...snapshot }
    },
    async resumeWork(channelId) {
      calls.push(['resumeWork', channelId])
      snapshot = { ...snapshot, status: 'active', revision: snapshot.revision + 1 }
      return { ...snapshot }
    },
    async stopWork(channelId) {
      calls.push(['stopWork', channelId])
      snapshot = { ...snapshot, status: 'stopped', revision: snapshot.revision + 1 }
      return { ...snapshot }
    },
    async patchChannelSettings(channelId, patch) {
      calls.push(['patchChannelSettings', channelId, patch])
      if (patch.thinking_interval_secs === 400) {
        const error = new Error('invalid_settings')
        error.status = 400
        error.code = 'invalid_settings'
        throw error
      }
      snapshot = { ...snapshot, thinking_interval_secs: patch.thinking_interval_secs }
      return { id: channelId, settings: patch }
    },
    async listParticipants(channelId) {
      calls.push(['listParticipants', channelId])
      return participants.map((entry) => ({ ...entry }))
    },
    async addParticipant(channelId, identityId) {
      calls.push(['addParticipant', channelId, identityId])
      participants = [
        ...participants,
        { identity_id: identityId, role: 'member', kind: 'user', display_name: identityId },
      ]
      return participants[participants.length - 1]
    },
    async removeParticipant(channelId, identityId) {
      calls.push(['removeParticipant', channelId, identityId])
      participants = participants.filter((entry) => entry.identity_id !== identityId)
      return { id: identityId }
    },
  }
  return api
}

test('workbench actions send chat, control lifecycle, and update snapshot', async () => {
  const api = makeApi()
  const sent = []
  const store = {
    async sendMessage(payload) {
      sent.push(payload)
      return { id: 'm1', content: payload.content }
    },
  }
  const snapshots = []
  const errors = []
  const actions = createWorkbenchActions({
    api,
    store,
    channelId: 'ch1',
    onSnapshot: (value) => snapshots.push(value),
    onError: (error) => errors.push(error),
  })

  const loaded = await actions.loadSnapshot()
  assert.equal(loaded.status, 'stopped')
  assert.equal(snapshots.length, 1)

  const message = await actions.sendChat('hello agent')
  assert.equal(message.id, 'm1')
  assert.deepEqual(sent, [{ channelId: 'ch1', content: 'hello agent' }])

  const started = await actions.start()
  assert.equal(started.status, 'active')
  const paused = await actions.pause()
  assert.equal(paused.status, 'paused')
  const resumed = await actions.resume()
  assert.equal(resumed.status, 'active')
  const stopped = await actions.stop()
  assert.equal(stopped.status, 'stopped')
  assert.deepEqual(
    api.calls
      .filter(([name]) => ['startWork', 'pauseWork', 'resumeWork', 'stopWork'].includes(name))
      .map(([name]) => name),
    ['startWork', 'pauseWork', 'resumeWork', 'stopWork'],
  )
  assert.equal(errors.length, 0)
})

test('workbench actions save requirements, handle conflict reload, and validate interval', async () => {
  const api = makeApi()
  const snapshots = []
  const errors = []
  const actions = createWorkbenchActions({
    api,
    store: { sendMessage: async () => ({}) },
    channelId: 'ch1',
    onSnapshot: (value) => snapshots.push(value),
    onError: (error) => errors.push(error),
  })

  await assert.rejects(
    () => actions.saveRequirements({ goal: 'new goal', rules: ['a', ''], revision: 1 }),
    (error) => error.status === 409,
  )
  assert.equal(errors.length, 1)
  // Conflict triggers a fresh GET /work.
  assert.ok(snapshots.length >= 1)
  assert.ok(api.calls.some(([name]) => name === 'getWork'))

  const saved = await actions.saveRequirements({
    goal: '',
    rules: ['rule one'],
    revision: 2,
  })
  assert.equal(saved.goal, '')
  assert.deepEqual(saved.rules, ['rule one'])
  const patchCall = api.calls.find(
    ([name, , payload]) => name === 'patchWork' && payload.revision === 2,
  )
  assert.deepEqual(patchCall[2], { goal: '', rules: ['rule one'], revision: 2 })

  await assert.rejects(() => actions.saveInterval(4), (error) => error.code === 'invalid_settings')
  const patchCountBefore = api.calls.filter(([name]) => name === 'patchChannelSettings').length
  assert.equal(patchCountBefore, 0)

  await assert.rejects(
    () => actions.saveInterval(400),
    (error) => error.status === 400 && error.code === 'invalid_settings',
  )
  assert.equal(api.calls.filter(([name]) => name === 'patchChannelSettings').length, 1)

  await actions.saveInterval(120)
  const intervalCalls = api.calls.filter(([name]) => name === 'patchChannelSettings')
  assert.deepEqual(intervalCalls[intervalCalls.length - 1], [
    'patchChannelSettings',
    'ch1',
    { thinking_interval_secs: 120 },
  ])
})

test('workbench actions manage participants and refresh after mutation', async () => {
  const api = makeApi()
  const changes = []
  const actions = createWorkbenchActions({
    api,
    store: { sendMessage: async () => ({}) },
    channelId: 'ch1',
    onParticipants: (list) => changes.push(list),
  })

  const initial = await actions.loadParticipants()
  assert.deepEqual(initial.map((entry) => entry.identity_id), ['owner', 'agent:ch1'])

  const afterAdd = await actions.addParticipant('bob')
  assert.deepEqual(afterAdd.map((entry) => entry.identity_id), ['owner', 'agent:ch1', 'bob'])

  const afterRemove = await actions.removeParticipant('bob')
  assert.deepEqual(afterRemove.map((entry) => entry.identity_id), ['owner', 'agent:ch1'])
  assert.deepEqual(
    api.calls
      .filter(([name]) => ['addParticipant', 'removeParticipant'].includes(name))
      .map(([name, , id]) => [name, id]),
    [
      ['addParticipant', 'bob'],
      ['removeParticipant', 'bob'],
    ],
  )

  const removeOwnerCalls = api.calls.length
  await assert.rejects(
    () => actions.removeParticipant('owner'),
    (error) => error.code === 'cannot_remove_owner',
  )
  await assert.rejects(
    () => actions.removeParticipant('agent:ch1'),
    (error) => error.code === 'cannot_remove_agent',
  )
  assert.equal(api.calls.length, removeOwnerCalls)
})

test('ordinary members can chat but management actions are rejected client-side', async () => {
  const api = makeApi()
  const sent = []
  const store = {
    async sendMessage(payload) {
      sent.push(payload)
      return { id: 'm1' }
    },
  }
  const errors = []
  const actions = createWorkbenchActions({
    api,
    store,
    channelId: 'ch1',
    canManage: false,
    onError: (error) => errors.push(error),
  })

  await actions.sendChat('still allowed')
  assert.equal(sent.length, 1)

  const callCount = api.calls.length
  for (const action of [
    () => actions.start(),
    () => actions.pause(),
    () => actions.resume(),
    () => actions.stop(),
    () => actions.saveRequirements({ goal: 'x', rules: [], revision: 1 }),
    () => actions.saveInterval(60),
    () => actions.addParticipant('bob'),
    () => actions.removeParticipant('bob'),
  ]) {
    await assert.rejects(action, (error) => error.code === 'forbidden')
  }
  assert.equal(api.calls.length, callCount)
  assert.equal(errors.every((error) => error.code === 'forbidden'), true)
})

test('workbench actions reload snapshot on matching work.state.update event', async () => {
  const api = makeApi()
  const snapshots = []
  const actions = createWorkbenchActions({
    api,
    store: { sendMessage: async () => ({}) },
    channelId: 'ch1',
    onSnapshot: (value) => snapshots.push(value),
  })

  assert.equal(
    await actions.handleWorkStateEvent({
      type: 'work.state.update',
      channel_id: 'other',
      data: { revision: 2, status: 'active' },
    }),
    null,
  )
  assert.equal(snapshots.length, 0)

  const next = await actions.handleWorkStateEvent({
    type: 'work.state.update',
    channel_id: 'ch1',
    seq: 9,
    data: { revision: 2, status: 'active' },
  })
  assert.equal(next.revision, 1)
  assert.equal(snapshots.length, 1)
})
