import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useLocation, useNavigate, useParams } from 'react-router-dom'
import { PanelLeft, PanelLeftOpen, PanelRight, Sparkles } from 'lucide-react'
import { ChatThread } from '../components/Thread'
import { ChatSidebar } from '../components/chat/ChatSidebar'
import { ChannelView } from '../components/channels/ChannelView'
import { CreateChannelDialog } from '../components/channels/CreateChannelDialog'
import { NewDmDialog } from '../components/channels/NewDmDialog'
import { useThreads } from '../lib/aiThreads'
import { useChannelsStore } from '../lib/channels/useChannels'
import { ArtifactPane } from '../components/chat/ArtifactPane'
import { AutoNameDialog } from '../components/chat/AutoNameDialog'
import { SubagentDialog } from '../components/chat/SubagentDialog'
import { ConfirmDialog } from '../components/ConfirmDialog'
import { SplitHandle, useSplitWidth } from '../components/ui/splitter'
import { useI18n } from '../lib/i18n'
import { useThreadIsRunning, useThreadStore } from '../lib/threadStore'
import { useProjects } from '../lib/projects'
import { buildSearchTarget, resolveLocateTarget, targetBelongsToThread } from '../lib/session-search'
import { forkedSessionTitle } from '../lib/branch-tree.js'
import useUiStore from '../lib/uiStore'
import { toast } from '../components/Toast'
import { cn } from '../lib/utils'
import { useAppConfig } from '../lib/AppConfigContext'
import { useAudio } from '../hooks/useAudio'
import { useViewportHeight } from '../hooks/useViewportHeight'
import { getNotificationsEnabled } from '../lib/notification-preferences'
import {
  buildCompletionNotification,
  computeActiveSessionIds,
  createCompletionDeduper,
  detectSessionCompletions,
  isAbortedThread,
  readAttentionState,
  requestNotificationPermission,
  shouldNotifyCompletion,
  shouldShowBrowserNotification,
  showBrowserNotification,
} from '../lib/notifications'
import {
  countFaviconUnread,
  syncDocumentTitle,
  syncFaviconBadge,
} from '../lib/favicon-badge'
import { createTabSession } from '../lib/tab-session.js'
import { createWorkspaceMemory, normalizeWorkspacePath } from '../lib/workspace-memory.js'

const tabSession = createTabSession()
const workspaceMemory = createWorkspaceMemory()

function projectForWorkspace(projects, workspace) {
  const key = normalizeWorkspacePath(workspace)
  if (!key) return null
  return (Array.isArray(projects) ? projects : []).find(
    (project) => normalizeWorkspacePath(project?.root_dir) === key,
  ) || null
}

function preferredDraftProject(projects) {
  const tab = tabSession.load()
  const recent = tab.workspace ? workspaceMemory.recall(tab.workspace) : null
  const candidates = [
    tab.workspace,
    recent?.workspace,
    workspaceMemory.mostRecent()?.workspace,
  ]
  for (const candidate of candidates) {
    const project = projectForWorkspace(projects, candidate)
    if (project?.root_dir) return project
  }
  return projects.find((project) => project.is_default) || projects[0] || null
}

export default function ChatPage() {
  useViewportHeight()
  const { threadId, channelId, channelThreadId } = useParams()
  const navigate = useNavigate()
  const location = useLocation()
  const { t, locale } = useI18n()
  const { ui, productName } = useAppConfig()
  const { playDoneSound } = useAudio()
  const {
    threads,
    loading,
    runningSessionIds,
    awaitingInputSessionIds,
    subagentsActiveSessionIds,
    uiState,
    uiStateLoaded,
    addThread,
    updateThread,
    renameThread,
    deleteThread,
    deleteThreads,
    updateUiState,
    reload,
  } = useThreads()
  const storeRunning = useThreadIsRunning(threadId)
  const draftRunning = useThreadStore((state) => state.threads.__draft__?.isRunning ?? false)
  const isRunning = threadId ? storeRunning : draftRunning
  const collapsed = useUiStore((s) => s.sidebarCollapsed)
  const toggleSidebar = useUiStore((s) => s.toggleSidebar)
  const artifact = useUiStore((s) => s.artifact)
  const diff = useUiStore((s) => s.diff)
  const closeArtifact = useUiStore((s) => s.closeArtifact)
  const closeDiff = useUiStore((s) => s.closeDiff)
  const [mobileOpen, setMobileOpen] = useState(false)
  const [deleteTargets, setDeleteTargets] = useState([])
  const [autoNameThread, setAutoNameThread] = useState(null)
  const [newDraftKey, setNewDraftKey] = useState(0)
  const [artifactVisible, setArtifactVisible] = useState(Boolean(artifact || diff))
  // Resizable columns: conversation list (left) and artifact pane (right).
  const sidebarSplit = useSplitWidth('chat.sidebar', { initial: 280, min: 120, max: 900 })
  const artifactSplit = useSplitWidth('chat.artifact', { initial: 380, min: 140, max: 1600, invert: true })
  const [pendingModelId, setPendingModelId] = useState(() => {
    const tab = tabSession.load()
    const remembered = tab.workspace ? workspaceMemory.recall(tab.workspace) : null
    const recent = remembered || workspaceMemory.mostRecent()
    return tab.modelId || recent?.modelId || null
  })
  const [pendingCwd, setPendingCwd] = useState(() => {
    const tab = tabSession.load()
    if (tab.workspace) return tab.workspace
    return workspaceMemory.mostRecent()?.workspace || null
  })
  const skipTabRestoreRef = useRef(false)
  const { projects, reload: reloadProjects } = useProjects()
  const [createChannelOpen, setCreateChannelOpen] = useState(false)
  const [createDmOpen, setCreateDmOpen] = useState(false)
  const [channelsState, channelsStore] = useChannelsStore()

  useEffect(() => {
    if (!projects.length) return
    const matched = projectForWorkspace(projects, pendingCwd)
    if (matched?.root_dir) {
      if (matched.root_dir !== pendingCwd) setPendingCwd(matched.root_dir)
      return
    }
    const fallback = projects.find((project) => project.is_default) || projects[0]
    const nextCwd = fallback?.root_dir || null
    setPendingCwd(nextCwd)
    if (nextCwd && !pendingModelId) {
      const remembered = workspaceMemory.recall(nextCwd)
      if (remembered?.modelId) setPendingModelId(remembered.modelId)
    }
  }, [projects, pendingCwd, pendingModelId])

  useEffect(() => {
    if (artifact || diff) setArtifactVisible(true)
  }, [artifact, diff])

  useEffect(() => {
    closeArtifact()
    closeDiff()
    setArtifactVisible(false)
  }, [threadId, channelId, closeArtifact, closeDiff])

  // Mark the currently opened conversation as read once per navigation.
  const lastAutoReadRef = useRef(null)
  const unreadRef = useRef(new Set())
  unreadRef.current = new Set((uiState?.unreadSessionIds || []).map(String))
  useEffect(() => {
    const id = threadId ? String(threadId) : null
    if (!id) {
      lastAutoReadRef.current = null
      return
    }
    if (!uiStateLoaded) return
    if (lastAutoReadRef.current === id) return
    lastAutoReadRef.current = id
    if (!unreadRef.current.has(id)) return
    void updateUiState([{ id, unread: false }]).catch(() => {})
  }, [threadId, uiStateLoaded, updateUiState])

  // ── Completion detection / notifications / favicon / sound ────────────────
  const [hiddenFinishedSessionIds, setHiddenFinishedSessionIds] = useState(() => new Set())
  const threadIdRef = useRef(threadId)
  threadIdRef.current = threadId
  const threadsRef = useRef(threads)
  threadsRef.current = threads
  const updateUiStateRef = useRef(updateUiState)
  updateUiStateRef.current = updateUiState
  const previousActiveSessionIdsRef = useRef(new Set())
  const completionDeduperRef = useRef(null)
  if (!completionDeduperRef.current) completionDeduperRef.current = createCompletionDeduper()

  const openSessionFromNotification = useCallback((sessionId) => {
    if (!sessionId) return
    try {
      window.focus()
    } catch {
      // window.focus is a hint only.
    }
    setMobileOpen(false)
    navigate(`/chat/ai/${sessionId}`)
  }, [navigate])

  const deliverCompletionNotification = useCallback(({ sessionId, title }) => {
    if (!getNotificationsEnabled()) return
    if (typeof window === 'undefined' || !('Notification' in window)) return
    const payload = buildCompletionNotification({
      sessionId,
      title,
      labels: {
        sessionComplete: t('notifications.sessionComplete'),
        taskFinished: t('notifications.taskFinished'),
      },
    })
    const fire = () => {
      void showBrowserNotification({
        ...payload,
        onClick: () => openSessionFromNotification(sessionId),
      })
    }
    try {
      if (Notification.permission === 'granted') {
        fire()
      } else if (Notification.permission === 'default') {
        void requestNotificationPermission().then((permission) => {
          if (permission === 'granted') fire()
        })
      }
    } catch {
      // Unsupported or restricted Notification API: stay silent.
    }
  }, [openSessionFromNotification, t])

  const activeSessionIds = useMemo(
    () => computeActiveSessionIds(runningSessionIds, subagentsActiveSessionIds),
    [runningSessionIds, subagentsActiveSessionIds],
  )

  useEffect(() => {
    const previous = previousActiveSessionIdsRef.current
    const storeThreads = useThreadStore.getState().threads
    const threadList = threadsRef.current
    const selectedId = threadIdRef.current ? String(threadIdRef.current) : null
    const abortedIds = []
    for (const [id, thread] of Object.entries(storeThreads)) {
      if (id !== '__draft__' && isAbortedThread(thread)) abortedIds.push(id)
    }
    const knownSubagentIds = threadList
      .filter((thread) => thread?.id && thread.relation?.kind === 'subagent')
      .map((thread) => String(thread.id))
    const result = detectSessionCompletions(previous, activeSessionIds, {
      selectedSessionId: selectedId,
      abortedSessionIds: abortedIds,
      knownSubagentIds,
    })
    previousActiveSessionIdsRef.current = new Set(activeSessionIds)

    for (const id of result.started) {
      completionDeduperRef.current?.release(id)
      const thread = useThreadStore.getState().threads[id]
      if (thread && isAbortedThread(thread)) {
        useThreadStore.getState().setThreadPatch(id, {
          lastAbortAt: null,
          lastRunAborted: false,
        })
      }
    }
    const runningUnread = result.started.filter((id) => unreadRef.current.has(id))
    if (runningUnread.length) {
      void updateUiStateRef.current(
        runningUnread.map((id) => ({ id, unread: false })),
      ).catch(() => {})
    }

    if (!result.current.length && !result.background.length) return
    const attention = readAttentionState()
    const away = shouldShowBrowserNotification(attention)
    const markHiddenFinished = (id) => {
      setHiddenFinishedSessionIds((prev) => {
        if (prev.has(id)) return prev
        const next = new Set(prev)
        next.add(id)
        return next
      })
    }
    const handleFinished = (id, isCurrent) => {
      if (!completionDeduperRef.current?.claim(id)) return
      const listed = threadList.find((thread) => String(thread.id) === id)
      const thread = listed || storeThreads[id] || {}
      const title = thread.title && thread.title !== '新会话' ? thread.title : ''
      if (!isCurrent) {
        void updateUiStateRef.current([{ id, unread: true }]).catch(() => {})
      }
      if (away) {
        markHiddenFinished(id)
        if (!isCurrent) {
          const notify = shouldNotifyCompletion({
            sessionId: id,
            selectedSessionId: selectedId,
            attentionState: attention,
            notificationsEnabled: getNotificationsEnabled(),
          })
          if (notify) deliverCompletionNotification({ sessionId: id, title })
        }
      }
      if (!isCurrent || away) playDoneSound()
    }
    for (const id of result.background) handleFinished(id, false)
    for (const id of result.current) handleFinished(id, true)
  }, [activeSessionIds, deliverCompletionNotification, playDoneSound])

  useEffect(() => {
    const clearIfSeen = () => {
      if (typeof document === 'undefined') return
      if (document.visibilityState !== 'visible' || !document.hasFocus()) return
      setHiddenFinishedSessionIds((prev) => (prev.size ? new Set() : prev))
    }
    clearIfSeen()
    document.addEventListener('visibilitychange', clearIfSeen)
    window.addEventListener('focus', clearIfSeen)
    window.addEventListener('pageshow', clearIfSeen)
    return () => {
      document.removeEventListener('visibilitychange', clearIfSeen)
      window.removeEventListener('focus', clearIfSeen)
      window.removeEventListener('pageshow', clearIfSeen)
    }
  }, [])

  const unreadSessionIds = useMemo(
    () => new Set((uiState?.unreadSessionIds || []).map(String)),
    [uiState],
  )
  const badgeCounts = useMemo(() => ({
    awaiting: awaitingInputSessionIds.length,
    unread: countFaviconUnread(unreadSessionIds, hiddenFinishedSessionIds),
    running: runningSessionIds.length,
  }), [
    awaitingInputSessionIds.length,
    unreadSessionIds,
    hiddenFinishedSessionIds,
    runningSessionIds.length,
  ])
  const baseTitle = ui?.title || productName || 'ActForce'
  const baseTitleRef = useRef(baseTitle)
  baseTitleRef.current = baseTitle
  useEffect(() => {
    syncFaviconBadge(badgeCounts)
    syncDocumentTitle(baseTitle, badgeCounts)
  }, [badgeCounts, baseTitle])
  useEffect(() => () => {
    const empty = { awaiting: 0, unread: 0, running: 0 }
    syncFaviconBadge(empty)
    syncDocumentTitle(baseTitleRef.current, empty)
  }, [])

  const activeThread = useMemo(
    () => threads.find((thread) => String(thread.id) === String(threadId)),
    [threadId, threads],
  )
  const hasActiveThread = Boolean(activeThread)
  const activeCwd = activeThread?.cwd || ''
  const activeModelId = activeThread?.llmModelId || ''

  // Remember the active conversation for this browser tab and workspace.
  useEffect(() => {
    if (!threadId) return
    if (!hasActiveThread) {
      tabSession.save({ sessionId: threadId })
      return
    }
    tabSession.save({
      sessionId: threadId,
      ...(activeCwd ? { workspace: activeCwd } : {}),
      modelId: activeModelId,
    })
    if (activeCwd) {
      workspaceMemory.remember(activeCwd, {
        sessionId: threadId,
        ...(activeModelId ? { modelId: activeModelId } : {}),
      })
    }
  }, [threadId, hasActiveThread, activeCwd, activeModelId])

  // Remember the workspace/model chosen for a new draft so the next draft in
  // this tab (or workspace) starts from the same context.
  useEffect(() => {
    if (threadId || channelId) return
    const patch = {}
    if (pendingCwd) patch.workspace = pendingCwd
    if (pendingModelId) patch.modelId = pendingModelId
    if (Object.keys(patch).length) tabSession.save(patch)
    if (pendingCwd) {
      workspaceMemory.remember(pendingCwd, pendingModelId ? { modelId: pendingModelId } : {})
    }
  }, [threadId, channelId, pendingCwd, pendingModelId])

  // Restore the last conversation for this tab (or workspace) when landing on
  // the root chat route, unless the user explicitly requested a new draft.
  useEffect(() => {
    if (threadId || channelId) {
      skipTabRestoreRef.current = false
      return
    }
    if (loading) return
    if (skipTabRestoreRef.current || location.state?.newConversation) {
      skipTabRestoreRef.current = false
      return
    }
    if (!threads.length) return
    const tab = tabSession.load()
    const remembered = (tab.workspace && workspaceMemory.recall(tab.workspace))
      || workspaceMemory.mostRecent()
    const targetId = tab.sessionId || remembered?.sessionId || ''
    if (!targetId) return
    if (!threads.some((thread) => String(thread.id) === String(targetId))) {
      tabSession.save({ sessionId: '' })
      workspaceMemory.forgetSession(targetId)
      return
    }
    skipTabRestoreRef.current = true
    navigate(`/chat/ai/${targetId}`, { replace: true })
  }, [threadId, channelId, loading, threads, location.state, navigate])

  const locateTarget = useMemo(() => {
    const target = resolveLocateTarget(location.state?.searchTarget)
    if (!target) return null
    if (!threadId || !targetBelongsToThread(target, threadId)) return null
    return target
  }, [location.state, threadId])

  const handleSelectSearchResult = (result) => {
    const target = buildSearchTarget(result)
    if (!target?.sessionId) return
    const sameThread = threadId && String(threadId) === String(target.sessionId)
    const nextTarget = {
      ...target,
      query: result?.query || '',
      nonce: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
    }
    setMobileOpen(false)
    navigate(`/chat/ai/${target.sessionId}`, {
      state: { searchTarget: nextTarget },
      replace: Boolean(sameThread),
    })
  }

  const title =
    !activeThread?.title || activeThread.title === '新会话'
      ? t('chat.new')
      : activeThread.title

  const handleCreateChannel = async (payload) => {
    const channel = await channelsStore.createChannel(payload)
    setCreateChannelOpen(false)
    navigate(`/chat/ch/${channel.id}`)
    return channel
  }

  const handleCreateDm = async (payload) => {
    const channel = await channelsStore.createChannel(payload)
    setCreateDmOpen(false)
    navigate(`/chat/ch/${channel.id}`)
    return channel
  }

  const handleNewConversation = () => {
    const preferred = preferredDraftProject(projects)
    const nextCwd = preferred?.root_dir || null
    const remembered = nextCwd ? workspaceMemory.recall(nextCwd) : null
    const nextModelId = remembered?.modelId || pendingModelId || null
    skipTabRestoreRef.current = true
    setPendingModelId(nextModelId)
    setPendingCwd(nextCwd)
    tabSession.save({
      sessionId: '',
      workspace: nextCwd || '',
      modelId: nextModelId || '',
    })
    if (nextCwd) {
      workspaceMemory.remember(nextCwd, {
        sessionId: '',
        ...(nextModelId ? { modelId: nextModelId } : {}),
      })
    }
    useThreadStore.getState().clearDraft()
    setNewDraftKey((key) => key + 1)
    setMobileOpen(false)
    if (threadId || channelId) {
      navigate('/chat', { state: { newConversation: true } })
    }
  }

  const handlePendingCwdSelected = (nextCwd) => {
    const value = nextCwd || null
    setPendingCwd(value)
    if (!value) return
    tabSession.save({ workspace: value })
    workspaceMemory.remember(value, pendingModelId ? { modelId: pendingModelId } : {})
  }

  const handlePendingModelSelected = (nextModelId) => {
    const value = nextModelId || null
    setPendingModelId(value)
    if (!value) return
    tabSession.save({ modelId: value })
    if (pendingCwd) workspaceMemory.remember(pendingCwd, { modelId: value })
  }

  const handleThreadCreated = (thread) => {
    if (!thread?.id) return
    addThread(thread)
    const workspace = thread.cwd || pendingCwd || ''
    const modelId = thread.llmModelId || pendingModelId || ''
    tabSession.save({
      sessionId: thread.id,
      ...(workspace ? { workspace } : {}),
      modelId,
    })
    if (workspace) {
      workspaceMemory.remember(workspace, {
        sessionId: thread.id,
        ...(modelId ? { modelId } : {}),
      })
    }
    void reloadProjects()
    void reload?.()
    navigate(`/chat/ai/${thread.id}`, { replace: true })
  }

  const handleForkConversation = async (thread) => {
    if (!thread?.id) return
    try {
      const result = await useThreadStore.getState().forkThread(thread.id, {
        mode: 'branch',
        title: thread.title ? forkedSessionTitle(thread.title, locale) : undefined,
      })
      const now = new Date().toISOString()
      addThread({
        id: result.sessionId,
        title: result.title || result.name || thread.title || '',
        cwd: result.cwd || thread.cwd || null,
        projectId: thread.projectId || null,
        projectName: thread.projectName || null,
        backend: thread.backend || 'quickpi',
        running: false,
        relation: { kind: 'fork', originSessionId: result.parentSessionId || thread.id },
        parentSessionId: result.parentSessionId || thread.id,
        createdAt: now,
        updatedAt: now,
      })
      toast.success(t('chat.branch.forked'))
      await reload?.()
      navigate(`/chat/ai/${result.sessionId}`)
    } catch (error) {
      if (error?.status === 409 || error?.code === 'session_busy') {
        toast.info(t('chat.branch.forkBusy'))
      } else {
        toast.error(error?.message || t('chat.branch.forkFailed'))
      }
    }
  }

  const closeAutoName = useCallback(() => setAutoNameThread(null), [])
  const handleAutoNameTitleChanged = useCallback((id, name) => {
    if (!id || !name) return
    updateThread(id, { title: name })
    useThreadStore.getState().setThreadPatch(id, { title: name })
  }, [updateThread])

  const handleModelChanged = (threadId, patch) => {
    if (!threadId || !patch) return
    updateThread(threadId, {
      llmModelId: patch.llmModelId ?? null,
      effectiveModelName: patch.effectiveModelName ?? null,
    })
    if (!Object.prototype.hasOwnProperty.call(patch, 'llmModelId')) return
    const thread = threads.find((item) => String(item.id) === String(threadId)) || activeThread
    const workspace = thread?.cwd || activeCwd || pendingCwd || ''
    const modelId = patch.llmModelId || ''
    if (workspace) {
      tabSession.save({ sessionId: threadId, workspace, modelId })
      workspaceMemory.remember(workspace, {
        sessionId: threadId,
        ...(modelId ? { modelId } : {}),
      })
    }
  }

  const handleProjectChanged = (threadId, patch) => {
    if (!threadId || !patch) return
    updateThread(threadId, {
      projectId: patch.projectId ?? null,
      projectName: patch.projectName ?? null,
      cwd: patch.cwd ?? null,
    })
    if (!patch.cwd) return
    const thread = threads.find((item) => String(item.id) === String(threadId)) || activeThread
    tabSession.save({ sessionId: threadId, workspace: patch.cwd })
    workspaceMemory.remember(patch.cwd, {
      sessionId: threadId,
      ...(thread?.llmModelId ? { modelId: thread.llmModelId } : {}),
    })
  }

  const requestDeleteConversations = (targets) => {
    const list = (Array.isArray(targets) ? targets : [targets]).filter((target) => target?.id)
    if (list.length) setDeleteTargets(list)
  }

  const confirmDelete = async () => {
    const targets = deleteTargets
    if (!targets.length) return
    const ids = targets.map((target) => String(target.id))
    setDeleteTargets([])
    try {
      if (ids.length === 1) {
        await deleteThread(ids[0])
      } else {
        await deleteThreads(ids)
      }
      for (const id of ids) workspaceMemory.forgetSession(id)
      if (threadId && ids.includes(String(threadId))) {
        skipTabRestoreRef.current = true
        tabSession.save({ sessionId: '' })
        navigate('/chat', { state: { newConversation: true } })
      }
    } catch (error) {
      toast.error(error.message || t('files.operationFailed'))
    }
  }

  return (
    <div
      className="flex h-full min-h-0 min-w-0"
      style={{ maxHeight: 'var(--app-viewport-height, 100%)' }}
    >
      <ChatSidebar
        channels={channelsState.channels}
        unread={channelsState.unread}
        identities={channelsState.identities}
        aiThreads={threads}
        projects={projects}
        loadingAi={loading}
        activeChannelId={channelId}
        activeChannelThreadId={channelThreadId}
        activeAiThreadId={threadId}
        collapsed={collapsed}
        onSelectChannel={(id) => {
          setMobileOpen(false)
          navigate(`/chat/ch/${id}`)
        }}
        onSelectAiThread={(id) => {
          setMobileOpen(false)
          navigate(`/chat/ai/${id}`)
        }}
        onSelectSearchResult={handleSelectSearchResult}
        onCreateConversation={handleNewConversation}
        onCreateChannel={() => setCreateChannelOpen(true)}
        onCreateDm={() => setCreateDmOpen(true)}
        onDeleteConversation={(thread) => requestDeleteConversations([thread])}
        onDeleteConversations={requestDeleteConversations}
        onUpdateUiState={updateUiState}
        uiState={uiState}
        onRenameConversation={renameThread}
        onAutoNameConversation={(thread) => setAutoNameThread(thread)}
        onForkConversation={(thread) => void handleForkConversation(thread)}
        onExpand={toggleSidebar}
        mobileOpen={mobileOpen}
        onCloseMobile={() => setMobileOpen(false)}
        width={sidebarSplit.width}
      />
      {collapsed ? null : (
        <SplitHandle
          className="max-[899px]:hidden"
          dragging={sidebarSplit.dragging}
          onPointerDown={sidebarSplit.onPointerDown}
          onReset={sidebarSplit.reset}
        />
      )}

      {channelId ? (
        <section className="flex min-h-0 min-w-0 flex-1 bg-background">
          <ChannelView
            channelId={channelId}
            threadId={channelThreadId}
            collapsed={collapsed}
            onToggleSidebar={toggleSidebar}
            onOpenThread={(id) => navigate(`/chat/ch/${channelId}/t/${id}`)}
            onCloseThread={() => navigate(`/chat/ch/${channelId}`)}
          />
        </section>
      ) : (
      <section className="flex min-h-0 min-w-0 flex-1 bg-background">
        <div className="flex min-w-0 flex-1 flex-col">
          <header className="flex h-pageheader min-w-0 shrink-0 items-center gap-1 overflow-hidden px-2 sm:gap-2 sm:px-4">
            <button
              type="button"
              onClick={() => {
                if (window.matchMedia('(max-width: 899px)').matches) setMobileOpen(true)
                else toggleSidebar()
              }}
              title={collapsed ? t('chat.expand') : t('chat.collapse')}
              aria-label={collapsed ? t('chat.expand') : t('chat.collapse')}
              className="grid h-11 w-11 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground sm:h-8 sm:w-8"
            >
              {collapsed ? <PanelLeftOpen className="h-4 w-4" /> : <PanelLeft className="h-4 w-4" />}
            </button>

            <div className="flex min-w-0 flex-1 items-center gap-2">
              <span className="truncate text-[14px] font-medium tracking-[-0.01em]">{title}</span>
              <span className="hidden shrink-0 items-center gap-1.5 text-[12px] text-muted-foreground sm:flex">
                <span
                  className={cn(
                    'h-1.5 w-1.5 rounded-full',
                    isRunning ? 'bg-primary' : 'bg-success',
                  )}
                />
                {isRunning ? t('chat.running') : t('chat.ready')}
              </span>
            </div>

            {activeThread ? (
              <button
                type="button"
                onClick={() => setAutoNameThread(activeThread)}
                title={t('chat.autoName.action')}
                aria-label={t('chat.autoName.action')}
                className="grid h-11 w-11 shrink-0 place-items-center gap-1.5 rounded-md text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground sm:flex sm:h-7 sm:w-auto sm:px-2"
              >
                <Sparkles className="h-3.5 w-3.5" />
                <span className="hidden sm:inline">{t('chat.autoName.action')}</span>
              </button>
            ) : null}

            <button
              type="button"
              onClick={() => setArtifactVisible((v) => !v)}
              title={artifactVisible ? t('chat.support.closeSidebar') : t('chat.support.openSidebar')}
              aria-label={artifactVisible ? t('chat.support.closeSidebar') : t('chat.support.openSidebar')}
              aria-expanded={artifactVisible}
              className={cn(
                'grid h-11 w-11 shrink-0 place-items-center rounded-md transition-colors hover:bg-surface-2 hover:text-foreground sm:h-8 sm:w-8',
                artifactVisible ? 'bg-surface-2 text-foreground' : 'text-muted-foreground',
              )}
            >
              <PanelRight className="h-4 w-4" />
            </button>
          </header>

          <div className="flex min-h-0 flex-1 flex-col bg-background">
            <ChatThread
              key={threadId || `new-${newDraftKey}`}
              threadId={threadId}
              onThreadCreated={handleThreadCreated}
              onThreadRenamed={(id, title) => updateThread(id, { title })}
              llmModelId={activeThread?.llmModelId || pendingModelId || null}
              effectiveModelId={activeThread?.effectiveModelId || null}
              effectiveModelName={activeThread?.effectiveModelName || null}
              modelFallback={activeThread?.modelFallback || false}
              onModelChanged={handleModelChanged}
              onModelSelected={handlePendingModelSelected}
              cwd={activeThread ? activeThread.cwd : pendingCwd}
              projects={projects}
              onCwdChanged={handleProjectChanged}
              onCwdSelected={handlePendingCwdSelected}
              onProjectsChanged={reloadProjects}
              locateTarget={locateTarget}
              sessionChoices={threads}
              onOpenSession={(id) => {
                if (!id) return
                setMobileOpen(false)
                navigate(`/chat/ai/${id}`)
              }}
            />
          </div>
        </div>

        {artifactVisible ? (
          <>
            <SplitHandle
              className="hidden xl:block"
              dragging={artifactSplit.dragging}
              onPointerDown={artifactSplit.onPointerDown}
              onReset={artifactSplit.reset}
            />
            <ArtifactPane
              sessionId={threadId}
              onHide={() => setArtifactVisible(false)}
              width={artifactSplit.width}
            />
          </>
        ) : null}
      </section>
      )}

      <CreateChannelDialog
        open={createChannelOpen}
        onClose={() => setCreateChannelOpen(false)}
        kinds={channelsState.kinds}
        onCreate={handleCreateChannel}
      />
      <NewDmDialog
        open={createDmOpen}
        onClose={() => setCreateDmOpen(false)}
        identities={channelsState.identities}
        onCreate={handleCreateDm}
      />

      <SubagentDialog />

      <AutoNameDialog
        thread={autoNameThread}
        onClose={closeAutoName}
        onTitleChanged={handleAutoNameTitleChanged}
      />

      <ConfirmDialog
        isOpen={deleteTargets.length > 0}
        onClose={() => setDeleteTargets([])}
        onConfirm={confirmDelete}
        title={t('chat.deleteTitle')}
        message={(() => {
          if (deleteTargets.length > 1) {
            return t('chat.deleteMessageBatch', { count: deleteTargets.length })
          }
          const target = deleteTargets[0]
          const title = !target?.title || target.title === '新会话' ? t('chat.untitled') : target.title
          const running = Boolean(
            target?.running
            || (target?.id && useThreadStore.getState().threads[target.id]?.isRunning),
          )
          return `${t('chat.deleteMessage', { title })}${running ? ` ${t('chat.deleteRunningHint')}` : ''}`
        })()}
        confirmText={t('common.delete')}
        cancelText={t('common.cancel')}
      />

      {(artifact || diff) && !artifactVisible ? (
        <button
          type="button"
          onClick={() => setArtifactVisible(true)}
          className="fixed bottom-[max(1rem,env(safe-area-inset-bottom))] right-4 z-20 min-h-11 rounded-md border border-border bg-card px-4 py-2 text-xs shadow-popover sm:min-h-0 sm:px-3"
        >
          {diff ? (diff.title || t('chat.diff.title')) : t('chat.artifact.title')}
        </button>
      ) : null}
    </div>
  )
}
