import { useCallback, useEffect, useState } from 'react'

import { createConversation, deleteThreadMessages, getConversations } from './api'
import { getStoredIdentity } from './auth'
import { awaitSharedWSOpen, openSharedWS, sendSharedWS, useThreadStore } from './threadStore'

function toThread(conversation) {
  return {
    id: String(conversation.id),
    title: conversation.title || '',
    createdAt: conversation.created_at,
    updatedAt: conversation.updated_at,
    projectId: conversation.project_id || null,
    projectName: conversation.project_name || null,
    cwd: conversation.cwd || null,
    llmModelId: conversation.llm_model_id || null,
    effectiveModelId: conversation.effective_model_id || null,
    effectiveModelName: conversation.effective_model_name || null,
    modelFallback: Boolean(conversation.model_fallback),
  }
}

/**
 * AI conversations ("threads" in the existing API). Kept separate from the
 * channel store: they use a different socket and a different identity scope.
 */
export function useThreads(identityId) {
  const [threads, setThreads] = useState([])
  const [loading, setLoading] = useState(true)

  const loadThreads = useCallback(async () => {
    setLoading(true)
    try {
      const conversations = await getConversations()
      const mapped = (conversations || []).map(toThread)
      setThreads(mapped)

      const running = (conversations || []).filter((conversation) => conversation.running)
      if (running.length > 0) {
        const identity = getStoredIdentity() || ''
        openSharedWS(identity)
        try {
          await awaitSharedWSOpen()
          for (const conversation of running) {
            const threadId = String(conversation.id)
            useThreadStore.getState().setThreadRunning(threadId, true, null)
            sendSharedWS({ type: 'sync', conversation_id: threadId })
          }
        } catch {
          // Reconnect retries on the next visibility change.
        }
      }
    } catch (error) {
      console.error('Failed to load conversations:', error)
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    loadThreads()
    const onTitle = (event) => {
      const { threadId, title } = event.detail || {}
      if (!threadId) return
      setThreads((prev) =>
        prev.map((thread) => (thread.id === threadId ? { ...thread, title } : thread)),
      )
    }
    window.addEventListener('thread-title-updated', onTitle)
    return () => window.removeEventListener('thread-title-updated', onTitle)
  }, [identityId, loadThreads])

  const createThread = useCallback(async (llmModelId = null, cwd = null) => {
    const conversation = await createConversation(null, llmModelId, cwd)
    const thread = toThread(conversation)
    setThreads((prev) => [thread, ...prev.filter((item) => item.id !== thread.id)])
    return thread
  }, [])

  const addThread = useCallback((thread) => {
    if (!thread?.id) return
    setThreads((prev) => [thread, ...prev.filter((item) => item.id !== String(thread.id))])
  }, [])

  const updateThread = useCallback((threadId, patch) => {
    setThreads((prev) =>
      prev.map((thread) =>
        String(thread.id) === String(threadId) ? { ...thread, ...patch } : thread,
      ),
    )
  }, [])

  const deleteThread = useCallback(async (threadId) => {
    await deleteThreadMessages(threadId)
    setThreads((prev) => prev.filter((thread) => thread.id !== threadId))
  }, [])

  return { threads, loading, reload: loadThreads, createThread, addThread, updateThread, deleteThread }
}
