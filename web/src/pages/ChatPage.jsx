import { useEffect, useMemo, useState } from 'react'
import { useNavigate, useParams } from 'react-router-dom'
import { PanelLeft, PanelLeftOpen, PanelRight } from 'lucide-react'
import { ChatThread } from '../components/Thread'
import { ChatSidebar } from '../components/chat/ChatSidebar'
import { ChannelView } from '../components/channels/ChannelView'
import { CreateChannelDialog } from '../components/channels/CreateChannelDialog'
import { NewDmDialog } from '../components/channels/NewDmDialog'
import { useThreads } from '../lib/aiThreads'
import { useChannelsStore } from '../lib/channels/useChannels'
import { ArtifactPane } from '../components/chat/ArtifactPane'
import { ConfirmDialog } from '../components/ConfirmDialog'
import { SplitHandle, useSplitWidth } from '../components/ui/splitter'
import { useI18n } from '../lib/i18n'
import { useThreadIsRunning, useThreadStore } from '../lib/threadStore'
import { useProjects } from '../lib/projects'
import useUiStore from '../lib/uiStore'
import { toast } from '../components/Toast'
import { cn } from '../lib/utils'

export default function ChatPage() {
  const { threadId, channelId, channelThreadId } = useParams()
  const navigate = useNavigate()
  const { t } = useI18n()
  const { threads, loading, addThread, updateThread, renameThread, deleteThread } = useThreads()
  const storeRunning = useThreadIsRunning(threadId)
  const draftRunning = useThreadStore((state) => state.threads.__draft__?.isRunning ?? false)
  const isRunning = threadId ? storeRunning : draftRunning
  const collapsed = useUiStore((s) => s.sidebarCollapsed)
  const toggleSidebar = useUiStore((s) => s.toggleSidebar)
  const artifact = useUiStore((s) => s.artifact)
  const closeArtifact = useUiStore((s) => s.closeArtifact)
  const [mobileOpen, setMobileOpen] = useState(false)
  const [deleteTarget, setDeleteTarget] = useState(null)
  const [newDraftKey, setNewDraftKey] = useState(0)
  const [artifactVisible, setArtifactVisible] = useState(Boolean(artifact))
  // Resizable columns: conversation list (left) and artifact pane (right).
  const sidebarSplit = useSplitWidth('chat.sidebar', { initial: 280, min: 220, max: 420 })
  const artifactSplit = useSplitWidth('chat.artifact', { initial: 380, min: 300, max: 640, invert: true })
  const [pendingModelId, setPendingModelId] = useState(null)
  const [pendingCwd, setPendingCwd] = useState(null)
  const { projects, reload: reloadProjects } = useProjects()
  const [createChannelOpen, setCreateChannelOpen] = useState(false)
  const [createDmOpen, setCreateDmOpen] = useState(false)
  const [channelsState, channelsStore] = useChannelsStore()

  useEffect(() => {
    if (!projects.length || pendingCwd) return
    const fallback = projects.find((project) => project.is_default) || projects[0]
    setPendingCwd(fallback?.root_dir || null)
  }, [projects, pendingCwd])

  useEffect(() => {
    if (artifact) setArtifactVisible(true)
  }, [artifact])

  useEffect(() => {
    closeArtifact()
    setArtifactVisible(false)
  }, [threadId, channelId, closeArtifact])

  const activeThread = useMemo(
    () => threads.find((thread) => String(thread.id) === String(threadId)),
    [threadId, threads],
  )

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
    const fallback = projects.find((project) => project.is_default) || projects[0]
    setPendingModelId(null)
    setPendingCwd(fallback?.root_dir || null)
    useThreadStore.getState().clearDraft()
    setNewDraftKey((key) => key + 1)
    setMobileOpen(false)
    if (threadId || channelId) navigate('/chat')
  }

  const handleThreadCreated = (thread) => {
    if (!thread?.id) return
    addThread(thread)
    void reloadProjects()
    navigate(`/chat/ai/${thread.id}`, { replace: true })
  }

  const handleModelChanged = (threadId, patch) => {
    if (!threadId || !patch) return
    updateThread(threadId, {
      llmModelId: patch.llmModelId ?? null,
      effectiveModelName: patch.effectiveModelName ?? null,
    })
  }

  const handleProjectChanged = (threadId, patch) => {
    if (!threadId || !patch) return
    updateThread(threadId, {
      projectId: patch.projectId ?? null,
      projectName: patch.projectName ?? null,
      cwd: patch.cwd ?? null,
    })
  }

  const confirmDelete = async () => {
    if (!deleteTarget) return
    const target = deleteTarget
    setDeleteTarget(null)
    try {
      await deleteThread(target.id)
      if (String(target.id) === String(threadId)) navigate('/chat')
    } catch (error) {
      toast.error(error.message || t('files.operationFailed'))
    }
  }

  return (
    <div className="flex h-full min-h-0">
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
        onSelectChannel={(id) => navigate(`/chat/ch/${id}`)}
        onSelectAiThread={(id) => navigate(`/chat/ai/${id}`)}
        onCreateConversation={handleNewConversation}
        onCreateChannel={() => setCreateChannelOpen(true)}
        onCreateDm={() => setCreateDmOpen(true)}
        onDeleteConversation={setDeleteTarget}
        onRenameConversation={renameThread}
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
          <header className="flex h-pageheader shrink-0 items-center gap-2 px-4">
            <button
              type="button"
              onClick={() => {
                if (window.matchMedia('(max-width: 899px)').matches) setMobileOpen(true)
                else toggleSidebar()
              }}
              title={collapsed ? t('chat.expand') : t('chat.collapse')}
              aria-label={collapsed ? t('chat.expand') : t('chat.collapse')}
              className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
            >
              {collapsed ? <PanelLeftOpen className="h-4 w-4" /> : <PanelLeft className="h-4 w-4" />}
            </button>

            <div className="flex min-w-0 items-baseline gap-2">
              <span className="truncate text-[14px] font-medium tracking-[-0.01em]">{title}</span>
              <span className="hidden items-center gap-1.5 text-[12px] text-muted-foreground sm:flex">
                <span
                  className={cn(
                    'h-1.5 w-1.5 rounded-full',
                    isRunning ? 'bg-primary' : 'bg-success',
                  )}
                />
                {isRunning ? t('chat.running') : t('chat.ready')}
              </span>
            </div>

            <div className="flex-1" />

            <button
              type="button"
              onClick={() => setArtifactVisible((v) => !v)}
              title={t('chat.artifact.title')}
              aria-label={t('chat.artifact.title')}
              className={cn(
                'grid h-8 w-8 place-items-center rounded-md transition-colors hover:bg-surface-2 hover:text-foreground',
                artifactVisible ? 'text-primary-text' : 'text-muted-foreground',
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
              llmModelId={activeThread?.llmModelId || null}
              effectiveModelId={activeThread?.effectiveModelId || null}
              effectiveModelName={activeThread?.effectiveModelName || null}
              modelFallback={activeThread?.modelFallback || false}
              onModelChanged={handleModelChanged}
              onModelSelected={setPendingModelId}
              cwd={activeThread ? activeThread.cwd : pendingCwd}
              projects={projects}
              onCwdChanged={handleProjectChanged}
              onCwdSelected={setPendingCwd}
              onProjectsChanged={reloadProjects}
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

      <ConfirmDialog
        isOpen={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        onConfirm={confirmDelete}
        title={t('chat.deleteTitle')}
        message={`${t('chat.deleteMessage', {
          title: !deleteTarget?.title || deleteTarget.title === '新会话' ? t('chat.untitled') : deleteTarget.title,
        })}${(deleteTarget?.running || (deleteTarget?.id && useThreadStore.getState().threads[deleteTarget.id]?.isRunning)) ? ` ${t('chat.deleteRunningHint')}` : ''}`}
        confirmText={t('common.delete')}
        cancelText={t('common.cancel')}
      />

      {artifact && !artifactVisible ? (
        <button
          type="button"
          onClick={() => setArtifactVisible(true)}
          className="fixed bottom-4 right-4 z-20 rounded-md border border-border bg-card px-3 py-2 text-xs shadow-popover"
        >
          {t('chat.artifact.title')}
        </button>
      ) : null}
    </div>
  )
}
