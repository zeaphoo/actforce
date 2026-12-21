/**
 * Multi-tab shared transport for the `/stream` WebSocket.
 *
 * Transport priority:
 *   1. SharedWorker (one worker-owned socket for the whole browser profile)
 *   2. Web Locks leader tab + BroadcastChannel
 *   3. Direct WebSocket owned by the current page
 *
 * All three use the channel-level relay in shared-stream-relay.js: one server
 * subscription per channel is shared by every tab, and `sub_ok`/`sub_err` ids
 * are mapped back to each tab's local subscription ids.
 */

import { createStreamRelay } from './shared-stream-relay.js'

export const SHARED_STREAM_CHANNEL = 'actforce-agent-stream'
export const SHARED_STREAM_LOCK = 'actforce-agent-stream'

const MARKER = '__actforceAgentStream'
const PROTOCOL = 1

function defaultTabId() {
  return `t${Math.random().toString(36).slice(2, 10)}`
}

function parseFrame(raw) {
  if (raw && typeof raw === 'object') return raw
  if (typeof raw !== 'string') return null
  try {
    const parsed = JSON.parse(raw)
    return parsed && typeof parsed === 'object' ? parsed : null
  } catch {
    return null
  }
}

function stringifyFrame(frame) {
  if (typeof frame === 'string') return frame
  try {
    return JSON.stringify(frame)
  } catch {
    return null
  }
}

export function createSharedStream(options = {}) {
  const channelName = options.channelName || SHARED_STREAM_CHANNEL
  const lockName = options.lockName || SHARED_STREAM_LOCK
  const tabId = options.tabId || defaultTabId()
  const BC = options.BroadcastChannel !== undefined
    ? options.BroadcastChannel
    : globalThis.BroadcastChannel
  const locks = options.locks !== undefined
    ? options.locks
    : globalThis.navigator?.locks
  const WS = options.WebSocket !== undefined
    ? options.WebSocket
    : globalThis.WebSocket
  const SharedWorkerCtor = options.SharedWorker !== undefined
    ? options.SharedWorker
    : globalThis.SharedWorker
  const preferSharedWorker = options.sharedWorker !== false
    && typeof SharedWorkerCtor === 'function'

  let onOpen = options.onOpen || null
  let onMessage = options.onMessage || null
  let onClose = options.onClose || null
  let onError = options.onError || null

  let started = false
  let desired = false
  let state = 'idle' // idle | connecting | open | closed
  let role = 'none' // none | pending | leader | follower | direct | worker
  let leaderId = null
  let bc = null
  let relay = null
  let openSocket = false
  let lockAbort = null
  let releaseLock = null
  let closingLock = false
  let currentUrl = typeof options.url === 'function' ? null : (options.url || '')
  let sharedWorker = null
  let workerPort = null

  let refs = 0
  let everRetained = false
  let pagehideHandler = null

  function url() {
    if (typeof options.url === 'function') {
      try {
        return options.url() || currentUrl
      } catch {
        return currentUrl
      }
    }
    return currentUrl
  }

  function setState(next) {
    state = next
  }

  function notifyOpen() {
    if (closingLock) return
    if (state === 'open') return
    setState('open')
    openSocket = true
    try {
      onOpen?.()
    } catch (error) {
      console.error('shared stream open handler failed', error)
    }
  }

  function notifyClose(reason = 'closed') {
    if (closingLock) return
    if (state === 'closed' || state === 'idle') return
    setState('closed')
    openSocket = false
    try {
      onClose?.({ reason })
    } catch (error) {
      console.error('shared stream close handler failed', error)
    }
  }

  function notifyError(error) {
    try {
      onError?.(error)
    } catch {
      // ignore listener failure
    }
  }

  function deliverLocal(raw) {
    try {
      onMessage?.(raw)
    } catch (error) {
      console.error('shared stream message handler failed', error)
    }
  }

  function post(message) {
    if (!bc) return
    try {
      bc.postMessage({ [MARKER]: PROTOCOL, from: tabId, ...message })
    } catch {
      // A closed channel must not break the local transport.
    }
  }

  function disposeRelay() {
    if (!relay) return
    const previous = relay
    relay = null
    try {
      previous.dispose()
    } catch {
      // ignore
    }
  }

  function makeRelay() {
    const next = createStreamRelay({
      url: () => url(),
      WebSocket: WS,
      toTab(target, raw) {
        if (target === tabId) deliverLocal(raw)
        else post({ kind: 'down', to: target, frame: raw })
      },
      onOpen() {
        if (role === 'leader') post({ kind: 'open' })
        notifyOpen()
      },
      onClose() {
        if (role === 'leader') post({ kind: 'close' })
        notifyClose('closed')
      },
      onError(error) {
        notifyError(error)
      },
    })
    next.registerTab(tabId)
    return next
  }

  function postWorker(message) {
    if (!workerPort) return
    try {
      workerPort.postMessage({ __agentShared: PROTOCOL, tabId, ...message })
    } catch {
      // The worker/port may already be gone.
    }
  }

  function workerSendConnect() {
    if (!workerPort) return
    postWorker({ type: 'connect', url: url() })
  }

  function handleWorkerMessage(event) {
    const message = event?.data
    if (!message || message.__agentShared !== PROTOCOL) return
    if (message.type === 'ready') return
    if (message.type === 'open') {
      notifyOpen()
      return
    }
    if (message.type === 'close') {
      openSocket = false
      if (state === 'open' || state === 'connecting') {
        notifyClose(message.reason || 'closed')
      }
      return
    }
    if (message.type === 'error') {
      notifyError(new Error(message.error || 'SharedWorker stream error'))
      return
    }
    if (message.type === 'message') {
      if (message.frame !== undefined) deliverLocal(message.frame)
    }
  }

  function closeWorker() {
    if (!workerPort && !sharedWorker) return
    postWorker({ type: 'bye' })
    if (workerPort) {
      try {
        workerPort.onmessage = null
        workerPort.close?.()
      } catch {
        // ignore
      }
    }
    if (sharedWorker) {
      try {
        sharedWorker.port = null
      } catch {
        // ignore
      }
    }
    workerPort = null
    sharedWorker = null
  }

  function startSharedWorker() {
    try {
      const workerUrl = options.workerUrl
        || new URL('./shared-stream-worker.js', import.meta.url)
      sharedWorker = new SharedWorkerCtor(workerUrl, {
        type: 'module',
        name: channelName,
      })
      workerPort = sharedWorker.port
      if (!workerPort) throw new Error('SharedWorker port unavailable')
      workerPort.onmessage = handleWorkerMessage
      workerPort.start?.()
      role = 'worker'
      leaderId = tabId
      setState('connecting')
      workerSendConnect()
      return true
    } catch (error) {
      notifyError(error)
      closeWorker()
      role = 'pending'
      return false
    }
  }

  function becomeDirect() {
    if (closingLock || role === 'direct') return
    if (bc) {
      try {
        bc.onmessage = null
        bc.close()
      } catch {
        // ignore
      }
      bc = null
    }
    role = 'direct'
    leaderId = tabId
    disposeRelay()
    relay = makeRelay()
    if (desired) {
      setState('connecting')
      relay.connect()
    }
  }

  function becomeLeader() {
    if (closingLock) return
    const wasFollowerOpen = state === 'open' && role === 'follower'
    role = 'leader'
    leaderId = tabId
    disposeRelay()
    relay = makeRelay()
    if (wasFollowerOpen) notifyClose('leader-changed')
    post({ kind: 'leader' })
    if (desired) {
      if (state !== 'open') setState('connecting')
      relay.connect()
    }
  }

  function requestLock() {
    if (!locks || typeof locks.request !== 'function') {
      becomeDirect()
      return
    }
    closingLock = false
    lockAbort = typeof AbortController === 'function' ? new AbortController() : null
    try {
      const requestOptions = { mode: 'exclusive' }
      if (lockAbort?.signal) requestOptions.signal = lockAbort.signal
      locks.request(lockName, requestOptions, async () => {
        if (closingLock) return
        becomeLeader()
        await new Promise((resolve) => {
          releaseLock = resolve
        })
      }).catch((error) => {
        if (closingLock) return
        if (error?.name === 'AbortError') return
        notifyError(error)
        becomeDirect()
      })
    } catch (error) {
      notifyError(error)
      becomeDirect()
    }
  }

  function handleBroadcast(event) {
    const message = event?.data
    if (!message || message[MARKER] !== PROTOCOL) return
    if (message.from === tabId) return
    if (message.to && message.to !== tabId) return

    const kind = message.kind
    if (kind === 'leader') {
      const previousLeader = leaderId
      leaderId = message.from
      if (role === 'leader') return
      if (role === 'direct') return
      role = 'follower'
      disposeRelay()
      if (previousLeader && previousLeader !== leaderId) {
        if (state === 'open' || state === 'connecting') notifyClose('leader-changed')
      }
      if (previousLeader !== leaderId) post({ kind: 'attach' })
      return
    }

    if (kind === 'bye') {
      if (role === 'leader') {
        relay?.unregisterTab(message.from)
        return
      }
      if (message.from === leaderId && role === 'follower') {
        leaderId = null
        if (state === 'open' || state === 'connecting') notifyClose('leader-left')
      }
      return
    }

    if (kind === 'attach') {
      if (role !== 'leader' || !relay) return
      if (message.from === tabId) return
      relay.registerTab(message.from)
      post({ kind: 'leader', to: message.from })
      const snap = relay.snapshot()
      if (snap.socketOpen) {
        post({ kind: 'open', to: message.from })
        if (snap.ready && snap.readyRaw) {
          post({ kind: 'down', to: message.from, frame: snap.readyRaw })
        }
      } else if (desired) {
        relay.connect()
      }
      return
    }

    if (kind === 'open') {
      if (role === 'leader') return
      if (role === 'follower' || role === 'pending') {
        leaderId = message.from || leaderId
        role = 'follower'
        openSocket = true
        notifyOpen()
      }
      return
    }

    if (kind === 'close') {
      if (role !== 'follower' && role !== 'pending') return
      if (message.from && leaderId && message.from !== leaderId) return
      openSocket = false
      if (state === 'open' || state === 'connecting') notifyClose('closed')
      return
    }

    if (kind === 'up') {
      if (role !== 'leader' || !relay) return
      relay.registerTab(message.from)
      relay.fromTab(message.from, message.frame)
      return
    }

    if (kind === 'down') {
      if (role === 'leader') return
      if (message.to && message.to !== tabId) return
      deliverLocal(message.frame)
    }
  }

  function registerPagehide() {
    if (typeof globalThis.addEventListener !== 'function') return
    pagehideHandler = () => {
      if (role === 'worker') {
        postWorker({ type: 'bye' })
      } else {
        post({ kind: 'bye', leader: role === 'leader' })
      }
    }
    globalThis.addEventListener('pagehide', pagehideHandler)
  }

  function startBroadcastCoordinator() {
    const hasBC = typeof BC === 'function'
    const hasLocks = Boolean(locks && typeof locks.request === 'function')
    if (!hasBC || !hasLocks) {
      role = 'pending'
      becomeDirect()
      return
    }

    try {
      bc = new BC(channelName)
      bc.onmessage = handleBroadcast
    } catch (error) {
      notifyError(error)
      bc = null
      role = 'pending'
      becomeDirect()
      return
    }

    role = 'pending'
    post({ kind: 'attach' })
    requestLock()
  }

  function start() {
    if (started) return
    started = true
    closingLock = false
    if (preferSharedWorker && startSharedWorker()) {
      registerPagehide()
      return
    }
    startBroadcastCoordinator()
    registerPagehide()
  }

  function teardown() {
    if (!started && !bc && !relay && !workerPort) {
      desired = false
      role = 'none'
      setState('idle')
      return
    }
    const wasLeader = role === 'leader'
    if (role === 'worker') closeWorker()
    if (bc && (wasLeader || role === 'follower')) {
      post({ kind: 'bye', leader: wasLeader })
    }
    closingLock = true
    if (lockAbort) {
      try {
        lockAbort.abort()
      } catch {
        // ignore
      }
      lockAbort = null
    }
    if (releaseLock) {
      const release = releaseLock
      releaseLock = null
      release()
    }
    if (pagehideHandler && typeof globalThis.removeEventListener === 'function') {
      globalThis.removeEventListener('pagehide', pagehideHandler)
    }
    pagehideHandler = null

    disposeRelay()
    if (bc) {
      try {
        bc.onmessage = null
        bc.close()
      } catch {
        // ignore
      }
      bc = null
    }

    openSocket = false
    leaderId = null
    role = 'none'
    started = false
    desired = false
    setState('idle')
    closingLock = false
  }

  function connect(nextUrl) {
    if (nextUrl) currentUrl = nextUrl
    desired = true
    const first = !started
    if (first) start()
    if (role === 'worker') {
      if (state === 'idle' || state === 'closed') setState('connecting')
      workerSendConnect()
      return
    }
    if (role === 'leader' || role === 'direct') {
      if (state !== 'open') setState('connecting')
      relay?.connect()
      return
    }
    if (role === 'follower' || role === 'pending') {
      if (state === 'idle' || state === 'closed') setState('connecting')
      post({ kind: 'attach' })
    }
  }

  function send(frame) {
    const raw = stringifyFrame(frame)
    if (raw === null) return false
    if (role === 'worker') {
      postWorker({ type: 'frame', frame: raw })
      return true
    }
    if (role === 'leader' || role === 'direct') {
      if (!relay) return false
      relay.fromTab(tabId, raw)
      return true
    }
    if (role === 'follower' || role === 'pending') {
      const parsed = parseFrame(raw)
      if (parsed?.op === 'hello') return true
      post({ kind: 'up', frame: raw })
      return true
    }
    return false
  }

  function retain() {
    refs += 1
    everRetained = true
    let released = false
    return () => {
      if (released) return
      released = true
      refs = Math.max(0, refs - 1)
      if (refs === 0 && everRetained) teardown()
    }
  }

  function close() {
    teardown()
    refs = 0
    everRetained = false
  }

  function status() {
    return {
      role,
      status: state,
      readyState: state === 'open' || (openSocket && state !== 'closed') ? 1
        : state === 'closed' ? 3 : state === 'connecting' ? 0 : 3,
      open: state === 'open',
      leaderId,
      tabId,
      refs,
    }
  }

  /** Read-only transport snapshot (same fields as status plus lifecycle flags). */
  function snapshot() {
    return {
      ...status(),
      mode: role,
      started,
      desired,
      relay: relay?.snapshot?.() || null,
    }
  }

  function setHandlers(handlers = {}) {
    if ('onOpen' in handlers) onOpen = handlers.onOpen
    if ('onMessage' in handlers) onMessage = handlers.onMessage
    if ('onClose' in handlers) onClose = handlers.onClose
    if ('onError' in handlers) onError = handlers.onError
  }

  return {
    connect,
    send,
    close,
    retain,
    status,
    snapshot,
    setHandlers,
  }
}
