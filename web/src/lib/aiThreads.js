import { useCallback, useEffect, useRef, useState } from 'react'

import {
  deleteSession,
  deleteSessions,
  getSessions,
  getSessionUiState,
  renameSession,
  updateSessionUiState,
} from './api'
import { subscribeSessionStatus } from './agent/connection'
import { sessionsResponseToThreads } from './agent/session-client'
import {
  EMPTY_SESSION_UI_STATE,
  applySessionUiStateUpdates,
  normalizeSessionUiState,
  removeSessionIdsFromUiState,
} from './session-management'
import { useThreadStore } from './threadStore'
import { normalizeSessionIds, sameSessionIdLists } from './notifications'

/**
 * Single-user AI session list. Sessions come from `/api/sessions?details=1`
 * and are kept in sync through the `sessions:status` stream channel. Sidebar
 * UI state (pinned/archived/unread) comes from `/api/sessions/ui-state`.
 */
function syncStoreRunning(runningIds) {
  const running = new Set(runningIds.map(String))
  const store = useThreadStore.getState()
  for (const [id, thread] of Object.entries(store.threads)) {
    if (id === '__draft__') continue
    const shouldRun = running.has(String(id))
    if (Boolean(thread.isRunning) !== shouldRun) {
      useThreadStore.getState().setThreadPatch(id, { isRunning: shouldRun, ...(shouldRun ? {} : { startedAt: null }) })
    }
  }
}

function hasUiStateResponse(response) {
  if (!response || typeof response !== 'object') return false
  return (
    'revision' in response
    || 'sessionUiStateRevision' in response
    || 'pinnedSessionIds' in response
    || 'pinned' in response
    || 'uiState' in response
  )
}

function revisionFromResponse(response) {
  if (!response || typeof response !== 'object') return null
  const raw = response.sessionUiStateRevision ?? response.uiStateRevision ?? response.revision
  const value = Number(raw)
  return Number.isFinite(value) && value >= 0 ? Math.floor(value) : null
}

export function useThreads() {
  const [threads, setThreads] = useState([])
  const [loading, setLoading] = useState(true)
  const [sessionListVersion, setSessionListVersion] = useState(null)
  const [uiState, setUiState] = useState(EMPTY_SESSION_UI_STATE)
  const [uiStateLoaded, setUiStateLoaded] = useState(false)
  const [runningSessionIds, setRunningSessionIds] = useState([])
  const [awaitingInputSessionIds, setAwaitingInputSessionIds] = useState([])
  const [subagentsActiveSessionIds, setSubagentsActiveSessionIds] = useState([])
  const runningIdsRef = useRef([])
  const awaitingIdsRef = useRef([])
  const subagentsActiveIdsRef = useRef([])
  const sessionListVersionRef = useRef(null)
  const firstLoadRef = useRef(true)
  const timerRef = useRef(null)
  const loadSeqRef = useRef(0)
  const uiStateRef = useRef(EMPTY_SESSION_UI_STATE)
  const uiLoadSeqRef = useRef(0)
  const uiQueueRef = useRef(Promise.resolve())
  const pendingUiMutationsRef = useRef(0)

  const commitUiState = useCallback((raw) => {
    const normalized = normalizeSessionUiState(raw)
    uiStateRef.current = normalized
    setUiState(normalized)
    return normalized
  }, [])

  const loadUiState = useCallback(async (options = {}) => {
    const seq = ++uiLoadSeqRef.current
    try {
      const response = await getSessionUiState()
      if (seq !== uiLoadSeqRef.current) return uiStateRef.current
      if (pendingUiMutationsRef.current > 0) return uiStateRef.current
      const normalized = normalizeSessionUiState(response)
      // Never regress past a newer revision we already applied.
      if (normalized.revision < uiStateRef.current.revision) {
        return uiStateRef.current
      }
      return commitUiState(normalized)
    } catch (error) {
      if (!options.silent) console.error('Failed to load session ui state:', error)
      return uiStateRef.current
    } finally {
      if (seq === uiLoadSeqRef.current) setUiStateLoaded(true)
    }
  }, [commitUiState])

  const commitStatusField = useCallback((ref, setter, raw) => {
    const next = normalizeSessionIds(raw)
    if (sameSessionIdLists(ref.current, next)) return false
    ref.current = next
    setter(next)
    return true
  }, [])

  const applyStatusFields = useCallback((data) => {
    if (!Array.isArray(data?.runningSessionIds)) return false
    const nextRunning = normalizeSessionIds(data.runningSessionIds)
    const previous = runningIdsRef.current
    const runningChanged = !sameSessionIdLists(previous, nextRunning)
    commitStatusField(awaitingIdsRef, setAwaitingInputSessionIds, data.awaitingInputSessionIds || [])
    commitStatusField(subagentsActiveIdsRef, setSubagentsActiveSessionIds, data.subagentsActiveSessionIds || [])
    if (!runningChanged) return false
    runningIdsRef.current = nextRunning
    setRunningSessionIds(nextRunning)
    setThreads((prev) =>
      prev.map((thread) => ({ ...thread, running: nextRunning.includes(String(thread.id)) })),
    )
    syncStoreRunning(nextRunning)
    return true
  }, [commitStatusField])

  const loadThreads = useCallback(async (options = {}) => {
    const seq = ++loadSeqRef.current
    const firstLoad = firstLoadRef.current && !options.background
    if (firstLoad) setLoading(true)
    try {
      const [response, initialUi] = await Promise.all([
        getSessions({ details: true }),
        firstLoad ? getSessionUiState().catch(() => null) : Promise.resolve(null),
      ])
      if (seq !== loadSeqRef.current) return
      const mapped = sessionsResponseToThreads(response)
      const runningIds = normalizeSessionIds(response?.runningSessionIds)
      const runChanged = !sameSessionIdLists(runningIdsRef.current, runningIds)
      runningIdsRef.current = runningIds
      if (runChanged) setRunningSessionIds(runningIds)
      commitStatusField(awaitingIdsRef, setAwaitingInputSessionIds, response?.awaitingInputSessionIds || [])
      commitStatusField(
        subagentsActiveIdsRef,
        setSubagentsActiveSessionIds,
        response?.subagentsActiveSessionIds || [],
      )
      setThreads(mapped)
      sessionListVersionRef.current = response?.sessionListVersion ?? null
      setSessionListVersion(response?.sessionListVersion ?? null)
      firstLoadRef.current = false
      // Keep live store threads' running state aligned with the runtime.
      syncStoreRunning(runningIds)

      if (initialUi !== null && initialUi !== undefined) {
        if (pendingUiMutationsRef.current === 0) {
          const normalized = normalizeSessionUiState(initialUi)
          if (normalized.revision >= uiStateRef.current.revision) {
            commitUiState(normalized)
          }
        }
        setUiStateLoaded(true)
      }

      const serverRevision = revisionFromResponse(response)
      if (
        serverRevision !== null
        && serverRevision !== Number(uiStateRef.current.revision)
        && pendingUiMutationsRef.current === 0
      ) {
        void loadUiState({ silent: true })
      }
    } catch (error) {
      if (!options.silent) console.error('Failed to load sessions:', error)
    } finally {
      if (seq === loadSeqRef.current) setLoading(false)
    }
  }, [commitStatusField, commitUiState, loadUiState])

  const scheduleReload = useCallback(() => {
    if (timerRef.current) return
    timerRef.current = setTimeout(() => {
      timerRef.current = null
      void loadThreads({ background: true, silent: true })
    }, 250)
  }, [loadThreads])

  useEffect(() => {
    void loadThreads()
    const unsubscribe = subscribeSessionStatus({
      onEvent: (data) => {
        if (!data || typeof data !== 'object') return
        const version = data.sessionListVersion ?? null
        setSessionListVersion((previous) => (previous === version ? previous : version))
        const eventUiRevision = revisionFromResponse(data)
        if (
          eventUiRevision !== null
          && eventUiRevision !== Number(uiStateRef.current.revision)
          && pendingUiMutationsRef.current === 0
        ) {
          void loadUiState({ silent: true })
        }
        applyStatusFields(data)
        // The status channel also pushes running/subagent flags. Only a
        // changed session-list version requires refetching /api/sessions;
        // otherwise every status event would trigger a full list scan.
        if (version !== null && version !== sessionListVersionRef.current) {
          sessionListVersionRef.current = version
          scheduleReload()
        }
      },
      onResync: () => {
        scheduleReload()
      },
    })
    return () => {
      unsubscribe()
      if (timerRef.current) {
        clearTimeout(timerRef.current)
        timerRef.current = null
      }
    }
  }, [applyStatusFields, loadThreads, loadUiState, scheduleReload])

  const addThread = useCallback((thread) => {
    if (!thread?.id) return
    setThreads((prev) => [thread, ...prev.filter((item) => String(item.id) !== String(thread.id))])
  }, [])

  const updateThread = useCallback((threadId, patch) => {
    setThreads((prev) =>
      prev.map((thread) =>
        String(thread.id) === String(threadId) ? { ...thread, ...patch } : thread,
      ),
    )
  }, [])

  const renameThread = useCallback(async (threadId, name) => {
    const result = await renameSession(threadId, name)
    const nextName = result?.name || name
    setThreads((prev) =>
      prev.map((thread) =>
        String(thread.id) === String(threadId) ? { ...thread, title: nextName } : thread,
      ),
    )
    useThreadStore.getState().setThreadPatch(threadId, { title: nextName })
    return result
  }, [])

  const applyDeletedIds = useCallback((ids, serverRevision = null) => {
    const list = [...new Set((Array.isArray(ids) ? ids : [ids]).filter(Boolean).map(String))]
    if (!list.length) return
    const removed = new Set(list)
    setThreads((prev) => prev.filter((thread) => !removed.has(String(thread.id))))
    for (const id of list) {
      useThreadStore.getState().clearThread(id)
    }
    const nextUi = removeSessionIdsFromUiState(uiStateRef.current, list)
    commitUiState(
      serverRevision !== null
        ? { ...nextUi, revision: Math.max(nextUi.revision, serverRevision) }
        : nextUi,
    )
  }, [commitUiState])

  const deleteThread = useCallback(async (threadId) => {
    const result = await deleteSession(threadId)
    const deleted = Array.isArray(result?.deletedSessionIds) && result.deletedSessionIds.length
      ? result.deletedSessionIds
      : [threadId]
    applyDeletedIds(deleted, revisionFromResponse(result))
    return result
  }, [applyDeletedIds])

  const deleteThreads = useCallback(async (threadIds) => {
    const ids = (Array.isArray(threadIds) ? threadIds : [threadIds])
      .filter(Boolean)
      .map(String)
    if (!ids.length) return { ok: true, deleted: false, deletedSessionIds: [] }
    const result = await deleteSessions(ids)
    const deleted = Array.isArray(result?.deletedSessionIds) ? result.deletedSessionIds : []
    applyDeletedIds(deleted, revisionFromResponse(result))
    return result
  }, [applyDeletedIds])

  /**
   * Optimistically apply `[{id, pinned?, archived?, unread?}]` UI-state
   * patches, serialize server writes, and roll back on failure.
   */
  const updateUiState = useCallback((updates) => {
    const list = (Array.isArray(updates) ? updates : (updates ? [updates] : []))
      .filter((update) => update && typeof update === 'object')
    if (!list.length) return Promise.resolve(uiStateRef.current)
    const run = async () => {
      const previous = uiStateRef.current
      const optimistic = applySessionUiStateUpdates(previous, list)
      pendingUiMutationsRef.current += 1
      commitUiState(optimistic)
      try {
        const response = await updateSessionUiState({ set: list })
        const next = hasUiStateResponse(response)
          ? normalizeSessionUiState(response)
          : optimistic
        return commitUiState(next)
      } catch (error) {
        commitUiState(previous)
        throw error
      } finally {
        pendingUiMutationsRef.current = Math.max(0, pendingUiMutationsRef.current - 1)
      }
    }
    const promise = uiQueueRef.current.then(run, run)
    uiQueueRef.current = promise.catch(() => {})
    return promise
  }, [commitUiState])

  return {
    threads,
    loading,
    sessionListVersion,
    runningSessionIds,
    awaitingInputSessionIds,
    subagentsActiveSessionIds,
    uiState,
    uiStateRevision: uiState.revision,
    uiStateLoaded,
    reload: loadThreads,
    reloadUiState: loadUiState,
    addThread,
    updateThread,
    renameThread,
    deleteThread,
    deleteThreads,
    updateUiState,
  }
}
