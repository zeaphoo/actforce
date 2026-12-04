import { useEffect, useMemo, useState } from 'react'
import { useNavigate, useParams } from 'react-router-dom'
import { PanelLeft, PanelLeftOpen, PanelRight } from 'lucide-react'
import { ChatThread } from '../components/Thread'
import { ThreadSidebar, useThreads } from '../components/ThreadSidebar'
import { ArtifactPane } from '../components/chat/ArtifactPane'
import { ConfirmDialog } from '../components/ConfirmDialog'
import { SplitHandle, useSplitWidth } from '../components/ui/splitter'
import { useAuth } from '../lib/AuthContext'
import { useI18n } from '../lib/i18n'
import { useThreadIsRunning } from '../lib/threadStore'
import useUiStore from '../lib/uiStore'
import { toast } from '../components/Toast'
import { cn } from '../lib/utils'

export default function ChatPage() {
  const { threadId } = useParams()
  const navigate = useNavigate()
  const { t } = useI18n()
  const { identityId } = useAuth()
  const { threads, loading, createThread, addThread, updateThread, deleteThread } = useThreads(identityId)
  const isRunning = useThreadIsRunning(threadId)
  const collapsed = useUiStore((s) => s.sidebarCollapsed)
  const toggleSidebar = useUiStore((s) => s.toggleSidebar)
  const artifact = useUiStore((s) => s.artifact)
  const closeArtifact = useUiStore((s) => s.closeArtifact)
  const [mobileOpen, setMobileOpen] = useState(false)
  const [deleteTarget, setDeleteTarget] = useState(null)
  const [creating, setCreating] = useState(false)
  const [artifactVisible, setArtifactVisible] = useState(Boolean(artifact))
  // Resizable columns: conversation list (left) and artifact pane (right).
  const sidebarSplit = useSplitWidth('chat.sidebar', { initial: 280, min: 220, max: 420 })
  const artifactSplit = useSplitWidth('chat.artifact', { initial: 380, min: 300, max: 640, invert: true })
  const [pendingModelId, setPendingModelId] = useState(null)

  useEffect(() => {
    if (artifact) setArtifactVisible(true)
  }, [artifact])

  useEffect(() => {
    closeArtifact()
    setArtifactVisible(false)
  }, [threadId, closeArtifact])

  const activeThread = useMemo(
    () => threads.find((thread) => String(thread.id) === String(threadId)),
    [threadId, threads],
  )

  const title =
    !activeThread?.title || activeThread.title === '新对话'
      ? t('chat.new')
      : activeThread.title

  const handleCreate = async () => {
    if (creating) return
    setCreating(true)
    try {
      const thread = await createThread(pendingModelId)
      setPendingModelId(null)
      navigate(`/chat/ai/${thread.id}`)
    } catch (error) {
      toast.error(error.message || t('chat.errorSend'))
    } finally {
      setCreating(false)
    }
  }

  const handleThreadCreated = (thread) => {
    if (!thread?.id) return
    addThread(thread)
    navigate(`/chat/ai/${thread.id}`, { replace: true })
  }

  const handleModelChanged = (threadId, conversation) => {
    if (!threadId || !conversation) return
    updateThread(threadId, {
      llmModelId: conversation.llm_model_id || null,
      effectiveModelId: conversation.effective_model_id || null,
      effectiveModelName: conversation.effective_model_name || null,
      modelFallback: Boolean(conversation.model_fallback),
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
      <ThreadSidebar
        threads={threads}
        activeThreadId={threadId}
        loading={loading}
        collapsed={collapsed}
        onSelect={(id) => navigate(`/chat/ai/${id}`)}
        onCreate={handleCreate}
        onDelete={setDeleteTarget}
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

      <section className="flex min-h-0 min-w-0 flex-1 bg-background">
        <div className="flex min-w-0 flex-1 flex-col">
          <header className="flex h-pageheader shrink-0 items-center gap-2 px-3">
            <button
              type="button"
              onClick={() => {
                if (window.matchMedia('(max-width: 899px)').matches) setMobileOpen(true)
                else toggleSidebar()
              }}
              title={collapsed ? t('chat.expand') : t('chat.collapse')}
              aria-label={collapsed ? t('chat.expand') : t('chat.collapse')}
              className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground"
            >
              {collapsed ? <PanelLeftOpen className="h-4 w-4" /> : <PanelLeft className="h-4 w-4" />}
            </button>

            <div className="flex min-w-0 items-baseline gap-2">
              <span className="truncate text-[14px] font-semibold">{title}</span>
              <span className="hidden items-center gap-1.5 text-[11px] text-muted-foreground sm:flex">
                <span
                  className={cn(
                    'h-1.5 w-1.5 rounded-full',
                    isRunning ? 'bg-action' : 'bg-success',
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
                'grid h-7 w-7 place-items-center rounded-md transition-colors hover:bg-surface-2 hover:text-foreground',
                artifactVisible ? 'text-primary-text' : 'text-muted-foreground',
              )}
            >
              <PanelRight className="h-4 w-4" />
            </button>
          </header>

          <div className="flex min-h-0 flex-1 flex-col bg-background">
            <ChatThread
              key={threadId || 'new'}
              threadId={threadId}
              onThreadCreated={handleThreadCreated}
              llmModelId={activeThread?.llmModelId || null}
              effectiveModelId={activeThread?.effectiveModelId || null}
              effectiveModelName={activeThread?.effectiveModelName || null}
              modelFallback={activeThread?.modelFallback || false}
              onModelChanged={handleModelChanged}
              onModelSelected={setPendingModelId}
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
              onHide={() => setArtifactVisible(false)}
              width={artifactSplit.width}
            />
          </>
        ) : null}
      </section>

      <ConfirmDialog
        isOpen={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        onConfirm={confirmDelete}
        title={t('chat.deleteTitle')}
        message={t('chat.deleteMessage', {
          title: !deleteTarget?.title || deleteTarget.title === '新对话' ? t('chat.untitled') : deleteTarget.title,
        })}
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
