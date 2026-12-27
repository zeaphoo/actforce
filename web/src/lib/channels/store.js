/**
 * Channel/thread state for the UI.
 *
 * Two sources of truth, in this order:
 *   1. `sync?since=` — the durable cursor. Always wins on a gap (`resync`).
 *   2. the WebSocket — a hint. Events are applied as they arrive and deduped by
 *      `seq`, so a live event and a replayed one never double-apply.
 *
 * The store is framework agnostic; `useChannels.js` adapts it to React.
 */

import { getStoredIdentity } from '../auth'
import { busStatus, connectChannels, onBusMessage } from '../stream/bus'
import * as api from './api'
import * as supportApi from '../support'
import { applyWorkStateEvent } from './workbench.js'

const SEQ_KEY = 'actforce:channels:seq'

export function scopeKey({ channelId, threadId }) {
  return threadId ? `th:${threadId}` : `ch:${channelId}`
}

function compareIds(a, b) {
  if (a === b) return 0
  try {
    const left = BigInt(a)
    const right = BigInt(b)
    return left < right ? -1 : 1
  } catch {
    return String(a) < String(b) ? -1 : 1
  }
}

function upsertSorted(list, item, key = 'id') {
  const index = list.findIndex((entry) => entry[key] === item[key])
  if (index === -1) {
    list.push(item)
    list.sort((a, b) => compareIds(a[key], b[key]))
    return true
  }
  list[index] = item
  return false
}

class ChannelsStore {
  constructor() {
    this.state = {
      channels: [],
      kinds: [],
      identities: [],
      /** channelId -> Map(threadId -> thread) */
      threads: new Map(),
      /** channelId -> { seq, revision, status } from work.state.update */
      workStateUpdates: new Map(),
      /** scopeKey -> messages (only scopes that have been opened) */
      messages: new Map(),
      seq: 0,
      /** { channels: Map<channelId, count>, threads: Map<threadId, {channelId, count}> } */
      unread: { channels: new Map(), threads: new Map() },
      status: 'idle',
      loading: true,
      error: null,
    }
    this.listeners = new Set()
    this.pendingScopes = new Set()
    this.started = false
    this.identityId = ''
    /** The scope the user is looking at; new messages there are auto-read. */
    this.activeScope = null
    this.readTimer = null
    /** Live events must not overtake a REST snapshot or a sync replay. */
    this.buffering = false
    this.buffered = []
    this.unsubscribeBus = null
  }

  subscribe(listener) {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  emit() {
    for (const listener of this.listeners) listener(this.state)
  }

  set(patch) {
    this.state = { ...this.state, ...patch }
    this.emit()
  }

  persistSeq() {
    try {
      if (this.state.seq > 0) sessionStorage.setItem(SEQ_KEY, String(this.state.seq))
    } catch {
      // Storage can be blocked; the cursor simply restarts from live.
    }
  }

  // ── lifecycle ────────────────────────────────────────────────────────────

  start() {
    if (this.started) return
    this.started = true

    const identityId = getStoredIdentity()
    if (!identityId) {
      this.set({ loading: false, error: 'identity_required' })
      return
    }
    this.identityId = identityId

    let stored = 0
    try {
      stored = Number(sessionStorage.getItem(SEQ_KEY) || 0) || 0
    } catch {
      stored = 0
    }

    // Subscribe before connecting: a fast `ready` must not be missed.
    this.unsubscribeBus = onBusMessage((message) => this.onBusMessage(message))
    connectChannels({ identityId, since: stored || null })

    // The store lives in memory, so a page reload starts empty even when a
    // cursor was persisted in sessionStorage. Always bootstrap the REST
    // snapshot (channels, kinds, identities, threads); then catch up events
    // from the persisted cursor when there is one.
    this.bootstrap()
      .then(() => {
        if (stored) return this.syncSince(stored)
        return null
      })
      .catch((error) => this.set({ loading: false, error: error?.message || String(error) }))
  }

  stop() {
    this.unsubscribeBus?.()
    this.unsubscribeBus = null
    this.started = false
  }

  onBusMessage(message) {
    if (!message || typeof message !== 'object') return

    if (message.type === 'ready') {
      const next = Number(message.seq || 0)
      if (next > this.state.seq) this.state.seq = next
      this.set({ status: 'open' })
      this.persistSeq()
      return
    }

    if (message.type === 'status') {
      this.set({ status: message.state || busStatus().status })
      return
    }

    if (message.type === 'resync') {
      this.syncSince(this.state.seq).catch((error) => this.recover(error))
      return
    }

    if (message.type === 'event') {
      if (this.buffering) {
        this.buffered.push(message.event)
        return
      }
      this.applyEvent(message.event)
    }
  }

  /** Sort buffered live events by seq and replay those newer than the cursor. */
  flushBuffered() {
    const buffered = this.buffered
      .filter((event) => Number(event?.seq || 0) > this.state.seq)
      .sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0))
    this.buffered = []
    for (const event of buffered) this.applyEvent(event)
  }

  recover(error) {
    if (error?.code === 'sync_expired' || error?.status === 410) {
      this.state.seq = 0
      this.bootstrap().catch((next) => this.set({ loading: false, error: next.message }))
      return
    }
    this.set({ error: error?.message || String(error) })
  }

  async bootstrap() {
    this.buffering = true
    try {
      await this.loadSnapshot()
    } finally {
      this.buffering = false
      this.flushBuffered()
    }
  }

  async loadSnapshot() {
    const [channels, kindsResponse, identities] = await Promise.all([
      api.listChannels(),
      api.listKinds(),
      api.listIdentities().catch(() => []),
    ])
    // `/api/channel-kinds` answers `{ kinds: [...] }`.
    const kinds = Array.isArray(kindsResponse) ? kindsResponse : kindsResponse?.kinds || []
    const threadLists = await Promise.all(
      channels.map((channel) => api.listThreads(channel.id).catch(() => [])),
    )

    const threads = new Map(this.state.threads)
    channels.forEach((channel, index) => {
      const existing = threads.get(channel.id) || new Map()
      for (const thread of threadLists[index]) {
        // Keep whichever copy is newer: a live `thread.update` may have landed
        // while this snapshot was in flight.
        const current = existing.get(thread.id)
        if (!current || String(thread.updated_at) >= String(current.updated_at)) {
          existing.set(thread.id, thread)
        }
      }
      threads.set(channel.id, existing)
    })

    // Events that arrived while the REST calls were in flight must survive the
    // snapshot: merge by id and keep the newer `updated_at`.
    const byId = new Map(channels.map((channel) => [channel.id, channel]))
    for (const current of this.state.channels) {
      const incoming = byId.get(current.id)
      if (!incoming) byId.set(current.id, current)
      else if (String(current.updated_at) > String(incoming.updated_at)) {
        byId.set(current.id, current)
      }
    }

    this.set({
      channels: [...byId.values()].sort(
        (a, b) => (a.position ?? 0) - (b.position ?? 0) || String(a.id).localeCompare(String(b.id)),
      ),
      kinds,
      identities: Array.isArray(identities) ? identities : [],
      threads,
      loading: false,
      error: null,
    })
    void this.loadUnread()
  }

  /** Derived counts from the server: the authority after bootstrap/reconnect. */
  async loadUnread() {
    try {
      const data = await api.listUnread()
      const channels = new Map()
      for (const entry of data?.channels || []) channels.set(entry.channel_id, entry.count)
      const threads = new Map()
      for (const entry of data?.threads || []) {
        threads.set(entry.thread_id, { channelId: entry.channel_id, count: entry.count })
      }
      this.set({ unread: { channels, threads } })
    } catch {
      // Unread is a hint; failing to load it must not break the channel view.
    }
  }

  async syncSince(cursor) {
    this.buffering = true
    try {
      let since = Math.max(0, Number(cursor) || 0)
      for (let guard = 0; guard < 100; guard += 1) {
        const page = await api.syncEvents(since)
        for (const event of page.events || []) this.applyEvent(event)
        since = Number(page.next ?? since)
        if (!page.has_more) break
      }
      if (since > this.state.seq) this.state.seq = since
      this.set({ loading: false })
      this.persistSeq()
      void this.loadUnread()
    } finally {
      this.buffering = false
      this.flushBuffered()
    }
  }

  // ── unread ───────────────────────────────────────────────────────────────

  trackUnread(message) {
    if (!message?.id || message.sender_id === this.identityId) return
    const key = scopeKey({ channelId: message.channel_id, threadId: message.thread_id })
    if (key === this.activeScope) {
      this.scheduleRead(key)
      return
    }
    const unread = this.state.unread
    if (message.thread_id) {
      const threads = new Map(unread.threads)
      const previous = threads.get(message.thread_id)
      threads.set(message.thread_id, {
        channelId: message.channel_id,
        count: (previous?.count || 0) + 1,
      })
      this.set({ unread: { ...unread, threads } })
      return
    }
    const channels = new Map(unread.channels)
    channels.set(message.channel_id, (channels.get(message.channel_id) || 0) + 1)
    this.set({ unread: { ...unread, channels } })
  }

  /** Mark the scope the user is viewing. `null` clears it (navigation away). */
  setActiveScope(key) {
    if (this.activeScope === key) return
    this.activeScope = key
    if (key) void this.markScopeRead(key)
  }

  scheduleRead(key) {
    if (this.readTimer) clearTimeout(this.readTimer)
    this.readTimer = setTimeout(() => {
      this.readTimer = null
      if (this.activeScope === key) void this.markScopeRead(key)
    }, 400)
  }

  async markScopeRead(key) {
    const threadId = key.startsWith('th:') ? key.slice(3) : null
    const channelId = key.startsWith('ch:') ? key.slice(3) : null
    const list = this.state.messages.get(key)
    const lastMessageId = list?.length ? list[list.length - 1].id : undefined

    try {
      if (threadId) await api.markThreadRead(threadId, lastMessageId)
      else await api.markChannelRead(channelId, lastMessageId)
    } catch {
      // A failed read receipt is harmless; the next open retries.
      return
    }

    const unread = this.state.unread
    if (threadId) {
      const threads = new Map(unread.threads)
      threads.delete(threadId)
      this.set({ unread: { ...unread, threads } })
      return
    }
    const channels = new Map(unread.channels)
    channels.delete(channelId)
    this.set({ unread: { ...unread, channels } })
  }

  unreadForChannel(channelId) {
    const unread = this.state.unread
    let total = unread.channels.get(channelId) || 0
    for (const entry of unread.threads.values()) {
      if (entry.channelId === channelId) total += entry.count
    }
    return total
  }

  unreadForThread(threadId) {
    return this.state.unread.threads.get(threadId)?.count || 0
  }

  // ── event application ────────────────────────────────────────────────────

  applyEvent(event) {
    if (!event || typeof event.type !== 'string') return
    const seq = Number(event.seq || 0)
    if (seq) {
      if (seq <= this.state.seq) return
      this.state.seq = seq
      this.persistSeq()
    }

    switch (event.type) {
      case 'channel.create':
      case 'channel.update':
        this.upsertChannel(event.data)
        break
      case 'channel.delete':
        this.removeChannel(event.data?.id)
        break
      case 'thread.create':
      case 'thread.update':
        this.upsertThread(event.data)
        break
      case 'thread.delete':
        this.removeThread(event.data)
        break
      case 'message.create':
        this.trackUnread(event.data)
        this.applyMessage(event.data, true)
        break
      case 'message.update':
        this.applyMessage(event.data, true)
        break
      case 'message.delete':
        this.removeMessage(event.data)
        break
      case 'work.state.update': {
        const next = applyWorkStateEvent(this.state.workStateUpdates, event)
        if (next !== this.state.workStateUpdates) {
          this.set({ workStateUpdates: next })
        }
        break
      }
      default:
        break
    }
  }

  upsertChannel(channel) {
    if (!channel?.id) return
    const channels = [...this.state.channels]
    const index = channels.findIndex((entry) => entry.id === channel.id)
    if (index === -1) channels.push(channel)
    else channels[index] = channel
    channels.sort(
      (a, b) => (a.position ?? 0) - (b.position ?? 0) || String(a.id).localeCompare(String(b.id)),
    )
    this.set({ channels })
  }

  removeChannel(channelId) {
    if (!channelId) return
    const threads = new Map(this.state.threads)
    threads.delete(channelId)
    const messages = new Map(this.state.messages)
    for (const key of messages.keys()) if (key === `ch:${channelId}`) messages.delete(key)
    this.set({
      channels: this.state.channels.filter((channel) => channel.id !== channelId),
      threads,
      messages,
    })
  }

  upsertThread(thread) {
    if (!thread?.id || !thread.channel_id) return
    const threads = new Map(this.state.threads)
    const forChannel = new Map(threads.get(thread.channel_id) || [])
    forChannel.set(thread.id, thread)
    threads.set(thread.channel_id, forChannel)
    this.set({ threads })
  }

  removeThread(data) {
    const threadId = data?.id
    if (!threadId) return
    const threads = new Map(this.state.threads)
    for (const [channelId, forChannel] of threads) {
      if (!forChannel.has(threadId)) continue
      const next = new Map(forChannel)
      next.delete(threadId)
      threads.set(channelId, next)
    }
    const messages = new Map(this.state.messages)
    messages.delete(`th:${threadId}`)
    this.set({ threads, messages })
  }

  /**
   * Apply a message. `render` is false for events about scopes that were never
   * opened — the counters still update, the body is fetched on demand.
   */
  applyMessage(message, render) {
    if (!message?.id) return
    const threadId = message.thread_id
    const channelId = message.channel_id

    if (threadId) {
      const threads = new Map(this.state.threads)
      const forChannel = new Map(threads.get(channelId) || [])
      const thread = forChannel.get(threadId)
      if (thread) {
        const isNew = String(thread.last_message_id || '') !== message.id
        forChannel.set(threadId, {
          ...thread,
          last_message_id: message.id,
          message_count: isNew ? (thread.message_count || 0) + 1 : thread.message_count,
          updated_at: message.created_at || thread.updated_at,
        })
        threads.set(channelId, forChannel)
        this.set({ threads })
      }
    }

    const key = scopeKey({ channelId, threadId })
    if (!render || !this.state.messages.has(key)) return
    const messages = new Map(this.state.messages)
    const list = [...(messages.get(key) || [])]
    upsertSorted(list, message)
    messages.set(key, list)
    this.set({ messages })
  }

  removeMessage(data) {
    const messageId = data?.id
    if (!messageId) return
    const keys = [data.thread_id ? `th:${data.thread_id}` : `ch:${data.channel_id}`]
    const messages = new Map(this.state.messages)
    for (const key of keys) {
      const list = messages.get(key)
      if (!list) continue
      messages.set(
        key,
        list.filter((entry) => entry.id !== messageId),
      )
    }
    this.set({ messages })
  }

  // ── reads ────────────────────────────────────────────────────────────────

  findChannel(channelId) {
    return this.state.channels.find((channel) => channel.id === channelId) || null
  }

  channelThreads(channelId, { includeArchived = false } = {}) {
    const threads = this.state.threads.get(channelId)
    if (!threads) return []
    const list = [...threads.values()]
    return list
      .filter((thread) => includeArchived || !thread.archived)
      .sort((a, b) => String(b.updated_at).localeCompare(String(a.updated_at)))
  }

  findThread(threadId) {
    for (const forChannel of this.state.threads.values()) {
      const thread = forChannel.get(threadId)
      if (thread) return thread
    }
    return null
  }

  messagesFor(scope) {
    return this.state.messages.get(scope) || null
  }

  async ensureScope({ channelId, threadId, support = false }) {
    const key = scopeKey({ channelId, threadId })
    if (this.state.messages.has(key) || this.pendingScopes.has(key)) return
    this.pendingScopes.add(key)
    try {
      const messages = threadId
        ? support
          ? await supportApi.listCaseMessages(threadId)
          : await api.listThreadMessages(threadId)
        : await api.listChannelMessages(channelId)
      const next = new Map(this.state.messages)
      next.set(key, messages)
      this.set({ messages: next })
    } catch (error) {
      this.set({ error: error.message })
    } finally {
      this.pendingScopes.delete(key)
    }
  }

  // ── writes ───────────────────────────────────────────────────────────────

  async sendMessage({ channelId, threadId, content, attachments, support = false, note = false }) {
    let message
    if (support) {
      // Tickets use the support endpoints: a note is internal and never delivered.
      message = note
        ? await supportApi.createCaseNote(threadId, { content })
        : await supportApi.sendCaseMessage(threadId, { content })
    } else {
      const payload = {
        content,
        ...(Array.isArray(attachments) && attachments.length ? { attachments } : {}),
      }
      message = threadId
        ? await api.sendThreadMessage(threadId, payload)
        : await api.sendChannelMessage(channelId, payload)
    }
    // The broadcast will also arrive; `upsertSorted` keeps one copy.
    this.applyMessage(message, true)
    return message
  }

  /** Reload one channel's threads (e.g. after creating a support ticket). */
  async loadThreads(channelId, { includeArchived = false } = {}) {
    const threads = await api.listThreads(channelId, { includeArchived })
    const next = new Map(this.state.threads)
    const existing = new Map(next.get(channelId) || [])
    for (const thread of threads) existing.set(thread.id, thread)
    next.set(channelId, existing)
    this.set({ threads: next })
    return threads
  }

  /** Full snapshot reload (after creating an inbox or changing channels). */
  async reloadChannels() {
    await this.bootstrap()
  }

  async createChannel(payload) {
    const channel = await api.createChannel(payload)
    this.upsertChannel(channel)
    return channel
  }

  async createThread(channelId, payload) {
    const thread = await api.createThread(channelId, payload)
    this.upsertThread(thread)
    return thread
  }

  async createThreadFromMessage(channelId, messageId, payload = {}) {
    const thread = await api.createThreadFromMessage(channelId, messageId, payload)
    this.upsertThread(thread)
    return thread
  }

  async updateThread(threadId, payload) {
    const thread = await api.updateThread(threadId, payload)
    this.upsertThread(thread)
    return thread
  }

  async deleteThread(threadId) {
    await api.deleteThread(threadId)
    this.removeThread({ id: threadId })
  }
}

let store = null

export function getChannelsStore() {
  if (!store) store = new ChannelsStore()
  return store
}
