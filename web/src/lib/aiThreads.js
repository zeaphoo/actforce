import { useCallback, useEffect, useRef, useState } from 'react'

import { deleteSession, getSessions, renameSession } from './api'
import { subscribeSessionStatus } from './agent/connection'
import { sessionsResponseToThreads } from './agent/session-client'
import { useThreadStore } from './threadStore'

/**
 * Single-user AI session list. Sessions come from `/api/sessions?details=1`
 * and are kept in sync through the `sessions:status` stream channel.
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

export function useThreads() {
  const [threads, setThreads] = useState([])
  const [loading, setLoading] = useState(true)
  const [sessionListVersion, setSessionListVersion] = useState(null)
  const runningIdsRef = useRef([])
  const firstLoadRef = useRef(true)
  const timerRef = useRef(null)
  const loadSeqRef = useRef(0)

  const loadThreads = useCallback(async (options = {}) => {
    const seq = ++loadSeqRef.current
    if (firstLoadRef.current && !options.background) setLoading(true)
    try {
      const response = await getSessions({ details: true })
      if (seq !== loadSeqRef.current) return
      const mapped = sessionsResponseToThreads(response)
      const runningIds = Array.isArray(response?.runningSessionIds)
        ? response.runningSessionIds.map(String)
        : []
      runningIdsRef.current = runningIds
      setThreads(mapped)
      setSessionListVersion(response?.sessionListVersion ?? null)
      firstLoadRef.current = false
      // Keep live store threads' running state aligned with the runtime.
      syncStoreRunning(runningIds)
    } catch (error) {
      if (!options.silent) console.error('Failed to load sessions:', error)
    } finally {
      if (seq === loadSeqRef.current) setLoading(false)
    }
  }, [])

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
        if (Array.isArray(data.runningSessionIds)) {
          const nextRunning = data.runningSessionIds.map(String)
          const previous = runningIdsRef.current
          const changed = previous.length !== nextRunning.length
            || nextRunning.some((id) => !previous.includes(id))
          if (changed) {
            runningIdsRef.current = nextRunning
            setThreads((prev) =>
              prev.map((thread) => ({ ...thread, running: nextRunning.includes(String(thread.id)) })),
            )
            syncStoreRunning(nextRunning)
          }
        }
        scheduleReload()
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
  }, [loadThreads, scheduleReload])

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

  const deleteThread = useCallback(async (threadId) => {
    const result = await deleteSession(threadId)
    setThreads((prev) => prev.filter((thread) => String(thread.id) !== String(threadId)))
    useThreadStore.getState().clearThread(threadId)
    return result
  }, [])

  return {
    threads,
    loading,
    sessionListVersion,
    reload: loadThreads,
    addThread,
    updateThread,
    renameThread,
    deleteThread,
  }
}
