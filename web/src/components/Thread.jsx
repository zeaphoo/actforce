import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import {
  ArrowUp,
  ArrowUpLeft,
  ArrowDown,
  Check,
  ChevronDown,
  Copy,
  FileText,
  Folder,
  Loader2,
  Paperclip,
  Plus,
  Scissors,
  Sparkles,
  Square,
  X,
  Code,
  FileQuestion,
  Lightbulb,
} from 'lucide-react'
import { useThreadStore, createDefaultThread } from '../lib/threadStore'
import { useInferenceHealthContext } from '../lib/inferenceHealth'
import { useI18n } from '../lib/i18n'
import useUiStore from '../lib/uiStore'
import { getModelCatalog } from '../lib/llm'
import { useAppConfig } from '../lib/AppConfigContext'
import { cn } from '../lib/utils'
import { toast } from './Toast'
import { DirectoryPicker } from './DirectoryPicker'
import { projectBaseName } from '../lib/projects'
import { DRAFT_THREAD_KEY, collectTurnFiles } from '../lib/agent/session-client.js'
import { THINKING_LEVELS } from '../lib/agent/types.js'
import {
  collectToolResultMap,
  extractMessageAttachments,
  getAssistantErrorMessage,
  getThinkingPreview,
  isAssistantTruncated,
  isHiddenCustomMessage,
  pairToolCalls,
  splitFinalAssistantBlocks,
} from '../lib/agent/message-display.js'
import { messageRenderKeys } from '../lib/agent/message-keys.js'
import { MessageAttachments } from './chat/MessageAttachments'
import { ProcessFold } from './chat/ProcessFold'
import { TurnFiles } from './chat/TurnFiles'
import { FilePreviewPane } from './preview/FilePreviewPane'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from './ui/dropdown-menu'

function BrandMark({ className, iconClassName }) {
  const { ui } = useAppConfig()
  const [failed, setFailed] = useState(false)
  const logoUrl = ui?.logo_url || '/actforce-logo-a0.svg'
  return (
    <div
      className={cn(
        'grid shrink-0 place-items-center overflow-hidden rounded-lg border border-border bg-card',
        className,
      )}
    >
      {failed ? (
        <Lightbulb className={cn('text-muted-foreground', iconClassName)} />
      ) : (
        <img
          src={logoUrl}
          alt=""
          className={cn('object-contain', iconClassName)}
          onError={() => setFailed(true)}
        />
      )}
    </div>
  )
}

function userTextOf(message) {
  if (!message) return ''
  if (typeof message.content === 'string') return message.content
  if (!Array.isArray(message.content)) return ''
  return message.content
    .map((block) => (block?.type === 'text' && typeof block.text === 'string' ? block.text : ''))
    .filter(Boolean)
    .join('\n')
}

function UserMessage({ message, onFillToInput }) {
  const { t } = useI18n()
  const [copied, setCopied] = useState(false)
  const text = userTextOf(message)
  const attachments = extractMessageAttachments(message)
  const copy = async () => {
    if (!text) return
    try {
      await navigator.clipboard.writeText(text)
      setCopied(true)
      setTimeout(() => setCopied(false), 1500)
    } catch {
      // clipboard may be unavailable
    }
  }
  return (
    <div className="group mx-auto flex w-full max-w-[780px] items-start justify-end gap-3 px-1 py-5">
      <div className="max-w-[600px] space-y-1.5">
        <div className="rounded-xl border border-border bg-surface-1 px-4 py-2.5 text-[14px] leading-6 text-foreground">
          {text ? <div className="whitespace-pre-wrap break-words">{text}</div> : null}
        </div>
        {attachments.length > 0 ? (
          <div className="flex justify-end">
            <MessageAttachments attachments={attachments} />
          </div>
        ) : null}
        <div className="flex items-center justify-end gap-1 opacity-0 transition-opacity duration-150 group-hover:opacity-100 focus-within:opacity-100">
          <button
            type="button"
            onClick={() => void copy()}
            className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
            title={t('chat.actions.copy')}
          >
            {copied ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
          </button>
          {onFillToInput && text ? (
            <button
              type="button"
              onClick={() => onFillToInput(text)}
              className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
              title={t('chat.actions.fill')}
            >
              <ArrowUpLeft className="h-3.5 w-3.5" />
            </button>
          ) : null}
        </div>
      </div>
      <div className="grid h-7 w-7 shrink-0 place-items-center rounded-full border border-border bg-surface-1 text-muted-foreground">
        <FileQuestion className="h-3.5 w-3.5" />
      </div>
    </div>
  )
}

function BlockImage({ block }) {
  const openArtifact = useUiStore((s) => s.openArtifact)
  const source = block?.source && typeof block.source === 'object' ? block.source : null
  const url = source?.url || block?.url
    || (source?.data ? `data:${source.media_type || source.mediaType || block.mediaType || block.mimeType || 'image/png'};base64,${source.data}` : null)
  if (!url) return null
  const mime = source?.media_type || source?.mediaType || block.mediaType || block.mimeType || 'image/png'
  return (
    <button
      type="button"
      onClick={() => openArtifact({ name: block.name || 'image', url, mime, kind: 'image' })}
      className="my-1 block max-w-full overflow-hidden rounded-lg border border-border bg-surface-1"
    >
      <img src={url} alt={block.name || 'image'} className="max-h-[420px] max-w-full object-contain" />
    </button>
  )
}

function AssistantAnswer({ message, isStreaming, turnFiles, cwd, onOpenArtifact }) {
  const { t } = useI18n()
  const [copied, setCopied] = useState(false)
  const split = splitFinalAssistantBlocks(message, { isStreaming })
  const answerBlocks = split.answerBlocks
  const errorMessage = getAssistantErrorMessage(message, { isStreaming })
  const truncated = isAssistantTruncated(message, { isStreaming })
  const attachments = extractMessageAttachments(message)
  const textContent = answerBlocks
    .filter((block) => block?.type === 'text')
    .map((block) => block.text)
    .join('\n')
  const copy = async () => {
    if (!textContent) return
    try {
      await navigator.clipboard.writeText(textContent)
      setCopied(true)
      setTimeout(() => setCopied(false), 1500)
    } catch {
      // ignore
    }
  }
  if (answerBlocks.length === 0 && !errorMessage && attachments.length === 0) return null

  return (
    <div className="group mx-auto flex w-full max-w-[780px] items-start gap-3 px-1 py-4">
      <BrandMark className="h-7 w-7" iconClassName="h-5 w-5" />
      <div className="min-w-0 flex-1 space-y-2 pt-0.5">
        {answerBlocks.map((block, index) => {
          if (block?.type === 'text') {
            return (
              <div key={`text-${index}`} className="prose prose-sm max-w-none text-[14px] leading-[1.7]">
                <ReactMarkdown remarkPlugins={[remarkGfm]}>{block.text || ''}</ReactMarkdown>
              </div>
            )
          }
          if (block?.type === 'image') return <BlockImage key={`image-${index}`} block={block} />
          return null
        })}
        {attachments.length > 0 ? <MessageAttachments attachments={attachments} /> : null}
        {errorMessage ? (
          <div className="flex items-start gap-1.5 rounded-md border border-destructive/20 bg-destructive/5 px-2.5 py-1.5 text-[12px] text-destructive">
            <span className="mt-0.5 h-1.5 w-1.5 shrink-0 rounded-full bg-destructive" />
            <span className="break-words">{errorMessage}</span>
          </div>
        ) : null}
        {truncated ? (
          <div className="text-[11px] text-warning">{t('chat.hints.truncated')}</div>
        ) : null}
        {turnFiles.length > 0 ? (
          <TurnFiles files={turnFiles} cwd={cwd} onOpen={onOpenArtifact} />
        ) : null}
        {!isStreaming && textContent ? (
          <div className="flex items-center gap-1 opacity-0 transition-opacity group-hover:opacity-100">
            <button
              type="button"
              onClick={() => void copy()}
              className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-1 hover:text-foreground"
              title={t('chat.actions.copy')}
            >
              {copied ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
            </button>
          </div>
        ) : null}
      </div>
    </div>
  )
}

function buildProcessItems(groupMessages, toolResultsMap, runningIds, activePhase) {
  const items = []
  const hints = []
  let assistantIndex = 0
  for (const message of groupMessages) {
    if (!message || typeof message !== 'object') continue
    if (message.role === 'assistant') {
      assistantIndex += 1
      const isStreaming = message._streaming === true
      const split = splitFinalAssistantBlocks(message, { isStreaming })
      const steps = pairToolCalls([message], toolResultsMap)
      let stepCursor = 0
      const stepsById = new Map()
      for (const step of steps) {
        if (step.toolCallId) stepsById.set(step.toolCallId, step)
      }
      split.processBlocks.forEach((block, blockIndex) => {
        if (!block || typeof block !== 'object') return
        if (block.type === 'thinking') {
          const text = block.thinking || ''
          if (!text.trim() && !block.deferred && !isStreaming) return
          items.push({
            kind: 'thinking',
            id: `think-${assistantIndex}-${blockIndex}`,
            text,
            preview: getThinkingPreview(text),
          })
        } else if (block.type === 'toolCall') {
          const id = block.toolCallId || block.id || ''
          let step = id ? stepsById.get(id) : null
          if (!step) {
            step = steps[stepCursor]
            stepCursor += 1
          }
          if (!step) return
          let status = step.status
          if (step.toolCallId && runningIds.has(step.toolCallId) && !toolResultsMap.has(step.toolCallId)) {
            status = 'running'
          }
          if (activePhase?.kind === 'running_tools') {
            const isRunning = activePhase.tools?.some((tool) => tool.id === step.toolCallId)
            if (isRunning && status !== 'success' && status !== 'error' && status !== 'interrupted') {
              status = 'running'
            }
          }
          items.push({
            kind: 'tool',
            id: `tool-${step.toolCallId || step.anonymousKey || step.index}`,
            step: { ...step, status },
          })
        } else if (block.type === 'text') {
          const text = typeof block.text === 'string' ? block.text.trim() : ''
          if (text) items.push({ kind: 'text', id: `text-${assistantIndex}-${blockIndex}`, text })
        }
      })
      continue
    }
    if (message.role === 'custom') {
      if (message.customType === 'actforce:process') {
        const details = message.details && typeof message.details === 'object' ? message.details : {}
        items.push({
          kind: 'process',
          id: details.id || `process-${items.length}`,
          process: {
            ...details,
            content: message.content || details.content || '',
          },
        })
      } else if (message.customType === 'compaction') {
        hints.push({ kind: 'compaction', content: message.content || '' })
      } else if (message.display !== false) {
        const text = typeof message.content === 'string' ? message.content : ''
        if (text.trim()) items.push({ kind: 'text', id: `custom-${items.length}`, text })
      }
      continue
    }
    if (message.role === 'bashExecution') {
      items.push({ kind: 'bash', id: `bash-${items.length}`, bash: message })
    }
  }
  return { items, hints }
}

function buildGroups({ messages, streamingMessage, keys, cwd, turnCheckpoints, activeToolResults, activePhase }) {
  const groups = []
  let current = null
  const ensureGroup = () => {
    if (!current) {
      current = { key: `group-${groups.length}`, messages: [], keys: [] }
      groups.push(current)
    }
    return current
  }
  messages.forEach((message, index) => {
    if (!message || typeof message !== 'object') return
    if (message.role === 'system' || isHiddenCustomMessage(message)) return
    if (message.role === 'user') {
      current = {
        key: `group-${groups.length}-${message.entryId || message.timestamp || index}`,
        messages: [message],
        keys: [keys[index] ?? `msg-${index}`],
      }
      groups.push(current)
      return
    }
    const group = ensureGroup()
    group.messages.push(message)
    group.keys.push(keys[index] ?? `msg-${index}`)
  })
  if (streamingMessage) {
    const group = ensureGroup()
    group.messages.push({ ...streamingMessage, _streaming: true })
    group.keys.push('live:stream')
  }

  const canonicalResults = collectToolResultMap(messages)
  const toolResultsMap = new Map([...(activeToolResults || new Map()), ...canonicalResults])
  const checkpointsByAfter = new Map()
  for (const checkpoint of turnCheckpoints || []) {
    if (checkpoint?.afterEntryId) checkpointsByAfter.set(checkpoint.afterEntryId, checkpoint)
  }
  const runningIds = activePhase?.kind === 'running_tools'
    ? new Set((activePhase.tools || []).map((tool) => tool.id))
    : new Set()

  return groups.map((group) => {
    const userEntries = []
    const assistantEntries = []
    const assistantMessages = []
    group.messages.forEach((message, index) => {
      const key = group.keys[index]
      if (message.role === 'user') {
        userEntries.push({ message, key })
      } else if (message.role === 'assistant') {
        const split = splitFinalAssistantBlocks(message, { isStreaming: message._streaming === true })
        assistantEntries.push({ message, key, answerBlocks: split.answerBlocks })
        assistantMessages.push(message)
      }
    })
    const { items, hints } = buildProcessItems(group.messages, toolResultsMap, runningIds, activePhase)
    let checkpoint = null
    for (let i = group.messages.length - 1; i >= 0; i -= 1) {
      const message = group.messages[i]
      if (message?.role === 'assistant' && message.entryId && checkpointsByAfter.has(message.entryId)) {
        checkpoint = checkpointsByAfter.get(message.entryId)
        break
      }
    }
    const turnFiles = assistantMessages.length > 0
      ? collectTurnFiles(group.messages, checkpoint, cwd)
      : []
    const finalAnswerIndex = (() => {
      for (let i = assistantEntries.length - 1; i >= 0; i -= 1) {
        if (assistantEntries[i].answerBlocks.length > 0) return i
      }
      return -1
    })()
    return {
      key: group.key,
      userEntries,
      assistantEntries,
      items,
      hints,
      turnFiles,
      finalAnswerKey: finalAnswerIndex >= 0 ? assistantEntries[finalAnswerIndex].key : null,
    }
  })
}

const SuggestionCard = ({ icon, title, description, onClick }) => (
  <button
    onClick={onClick}
    className="group flex items-start gap-3 rounded-xl border border-border bg-card p-4 text-left transition-[border-color,background-color] duration-150 hover:border-border-strong hover:bg-surface-1"
  >
    <div className="grid h-9 w-9 shrink-0 place-items-center rounded-lg bg-surface-2 text-foreground">
      {icon}
    </div>
    <div className="min-w-0 flex-1">
      <h3 className="text-[13px] font-medium text-foreground">{title}</h3>
      <p className="mt-1 line-clamp-2 text-[12px] leading-5 text-muted-foreground">{description}</p>
    </div>
  </button>
)

function ScrollToBottom({ onClick }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="absolute -top-12 left-1/2 grid h-9 w-9 -translate-x-1/2 place-items-center rounded-full border border-border bg-card text-muted-foreground shadow-popover transition-colors hover:bg-surface-2 hover:text-foreground"
    >
      <ArrowDown className="h-4 w-4" />
    </button>
  )
}

const AttachmentPreview = ({ attachment, onRemove, onPreview }) => {
  const isImage = attachment.file?.type?.startsWith('image/')
  return (
    <div className="group relative">
      {isImage && attachment.previewUrl ? (
        <div
          className="relative h-16 w-16 cursor-pointer overflow-hidden rounded-lg border border-border transition-colors hover:border-border-strong"
          onClick={() => onPreview?.(attachment)}
        >
          <img src={attachment.previewUrl} alt={attachment.file.name} className="h-full w-full object-cover" />
        </div>
      ) : (
        <div
          className="flex cursor-pointer items-center gap-2 rounded-lg border border-border bg-surface-1 px-2.5 py-2 transition-colors hover:border-border-strong"
          onClick={() => onPreview?.(attachment)}
        >
          <FileText className="h-4 w-4 text-muted-foreground" />
          <span className="max-w-40 truncate text-[13px] text-foreground" title={attachment.file.name}>
            {attachment.file.name}
          </span>
        </div>
      )}
      <button
        type="button"
        onClick={(event) => {
          event.stopPropagation()
          onRemove()
        }}
        className="absolute -right-1.5 -top-1.5 grid h-4 w-4 place-items-center rounded-full bg-destructive text-destructive-foreground opacity-0 transition-opacity group-hover:opacity-100"
      >
        <X className="h-3 w-3" />
      </button>
    </div>
  )
}

const Composer = ({
  onSend,
  onAttachmentsChange,
  clearAttachmentsRef,
  fillToInputRef,
  disabled,
  running,
  isSending,
  onAbort,
  onCompact,
  canCompact,
  modelPicker,
  thinkingPicker,
  projectPicker,
}) => {
  const { t } = useI18n()
  const [text, setText] = useState('')
  const [attachments, setAttachments] = useState([])
  const [preview, setPreview] = useState(null)
  const fileInputRef = useRef(null)
  const textareaRef = useRef(null)

  useEffect(() => {
    if (fillToInputRef) {
      fillToInputRef.current = (value) => {
        setText(String(value ?? ''))
        requestAnimationFrame(() => textareaRef.current?.focus())
      }
    }
  }, [fillToInputRef])

  useEffect(() => {
    if (!clearAttachmentsRef) return
    clearAttachmentsRef.current = () => {
      setAttachments((previous) => {
        previous.forEach((attachment) => {
          if (attachment.previewUrl) URL.revokeObjectURL(attachment.previewUrl)
        })
        return []
      })
      onAttachmentsChange?.([])
    }
  }, [clearAttachmentsRef, onAttachmentsChange])

  const attachmentsRef = useRef([])
  attachmentsRef.current = attachments
  useEffect(() => () => {
    attachmentsRef.current.forEach((attachment) => {
      if (attachment.previewUrl) URL.revokeObjectURL(attachment.previewUrl)
    })
  }, [])

  const notifyAttachments = (next) => {
    onAttachmentsChange?.(next.map((item) => ({
      name: item.file.name,
      type: item.file.type,
      size: item.file.size,
      file: item.file,
      previewUrl: item.previewUrl,
    })))
  }

  const handleFileSelect = useCallback((event) => {
    const files = Array.from(event.target.files || [])
    if (files.length === 0) return
    const nextItems = files.map((file) => ({
      id: `${Date.now()}-${Math.random().toString(36).slice(2, 9)}`,
      file,
      previewUrl: file.type?.startsWith('image/') ? URL.createObjectURL(file) : null,
    }))
    setAttachments((previous) => {
      const updated = [...previous, ...nextItems]
      notifyAttachments(updated)
      return updated
    })
    if (fileInputRef.current) fileInputRef.current.value = ''
  }, [onAttachmentsChange])

  const removeAttachment = (id) => {
    setAttachments((previous) => {
      const target = previous.find((item) => item.id === id)
      if (target?.previewUrl) URL.revokeObjectURL(target.previewUrl)
      const updated = previous.filter((item) => item.id !== id)
      notifyAttachments(updated)
      return updated
    })
  }

  const submit = () => {
    if (disabled || isSending) return
    const value = text.trim()
    if (!value && attachments.length === 0) return
    onSend?.(value)
    setText('')
  }

  const handleKeyDown = (event) => {
    if (event.key !== 'Enter' || event.shiftKey || event.nativeEvent?.isComposing) return
    event.preventDefault()
    submit()
  }

  const openPreview = (attachment) => {
    const url = attachment.previewUrl || URL.createObjectURL(attachment.file)
    setPreview({ name: attachment.file.name, url, mime: attachment.file.type })
  }

  return (
    <>
      <div className="mx-auto w-full max-w-[780px] rounded-xl border border-border bg-card shadow-composer transition-[border-color,box-shadow] focus-within:border-primary/60">
        {attachments.length > 0 ? (
          <div className="px-4 pb-0 pt-3">
            <div className="flex flex-wrap gap-2">
              {attachments.map((attachment) => (
                <AttachmentPreview
                  key={attachment.id}
                  attachment={attachment}
                  onRemove={() => removeAttachment(attachment.id)}
                  onPreview={openPreview}
                />
              ))}
            </div>
          </div>
        ) : null}
        <div className="flex items-end gap-1.5 px-2.5 pb-2 pt-2.5">
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
            disabled={disabled}
            className="grid h-8 w-8 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-50"
            title={t('chat.composer.attach')}
          >
            <Paperclip className="h-4 w-4" />
          </button>
          <textarea
            ref={textareaRef}
            rows={1}
            value={text}
            disabled={disabled}
            onChange={(event) => setText(event.target.value)}
            onKeyDown={handleKeyDown}
            className="max-h-40 min-h-7 flex-1 resize-none border-0 bg-transparent px-1.5 py-1 text-[14px] leading-6 text-foreground outline-none placeholder:text-muted-foreground/70 focus:outline-none disabled:cursor-not-allowed disabled:opacity-50"
            placeholder={t('chat.composer.placeholder')}
          />
          {running ? (
            <button
              type="button"
              onClick={() => onAbort?.()}
              className="grid h-8 w-8 shrink-0 place-items-center rounded-lg border border-border text-muted-foreground transition-colors hover:bg-surface-2 hover:text-destructive"
              title={t('chat.composer.stop')}
              aria-label={t('chat.composer.stop')}
            >
              <Square className="h-3.5 w-3.5" />
            </button>
          ) : null}
          <button
            type="button"
            onClick={submit}
            disabled={disabled || isSending || (!text.trim() && attachments.length === 0)}
            className="grid h-8 w-8 shrink-0 place-items-center rounded-lg bg-primary text-primary-foreground transition-colors duration-150 hover:bg-primary/90 disabled:cursor-not-allowed disabled:bg-surface-2 disabled:text-muted-foreground/60"
            title={t('chat.composer.send')}
          >
            {isSending ? <Loader2 className="h-4 w-4 animate-spin" /> : <ArrowUp className="h-4 w-4" />}
          </button>
        </div>
        <input
          ref={fileInputRef}
          type="file"
          multiple
          accept="image/*,.pdf,.doc,.docx,.txt,.md,.json,.csv,.xlsx,.xls"
          onChange={handleFileSelect}
          className="hidden"
        />
      </div>

      {projectPicker || modelPicker || thinkingPicker || canCompact ? (
        <div className="mx-auto mt-1.5 flex w-full max-w-[780px] flex-wrap items-center gap-1 px-1.5">
          {projectPicker}
          {modelPicker}
          {thinkingPicker}
          {canCompact ? (
            <button
              type="button"
              onClick={() => onCompact?.()}
              disabled={running || isSending}
              className="ml-auto flex h-7 items-center gap-1 rounded-md px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50"
              title={t('chat.compact')}
            >
              <Scissors className="h-3 w-3" />
              <span>{t('chat.compact')}</span>
            </button>
          ) : null}
        </div>
      ) : null}

      {preview ? (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
          onClick={() => setPreview(null)}
        >
          <div
            className="flex h-[90vh] w-full max-w-5xl flex-col overflow-hidden rounded-xl border border-border bg-background shadow-dialog"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="flex h-12 shrink-0 items-center justify-between border-b border-border px-3">
              <h3 className="truncate text-[13px] font-semibold">{preview.name}</h3>
              <button
                type="button"
                onClick={() => setPreview(null)}
                className="grid h-7 w-7 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="min-h-0 flex-1">
              <FilePreviewPane name={preview.name} url={preview.url} mime={preview.mime} />
            </div>
          </div>
        </div>
      ) : null}
    </>
  )
}

function ModelPicker({ providers, value, sessionModel, effectiveName, fallback, disabled, onChange }) {
  const { t } = useI18n()
  const allModels = (providers || []).flatMap((provider) =>
    (provider.models || []).map((model) => ({
      ...model,
      providerName: provider.name,
      providerId: provider.id,
    })),
  )
  const current = allModels.find((model) => model.id === value)
    || (sessionModel
      ? allModels.find((model) => (
        model.model_id === sessionModel.modelId
        && (!sessionModel.provider || model.providerId === sessionModel.provider)
      ))
      : null)
  const label = current?.name || current?.model_id || sessionModel?.name || effectiveName || t('chat.model.none')
  const hasModels = allModels.length > 0
  const selectedId = current?.id || value

  return (
    <div className="relative shrink-0">
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            disabled={disabled || !hasModels}
            title={fallback ? t('chat.model.fallback') : t('chat.model.select')}
            className="flex h-7 max-w-[220px] items-center gap-1.5 rounded-md border border-transparent bg-transparent px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:border-border hover:bg-surface-2 hover:text-foreground focus-visible:border-border focus-visible:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50"
          >
            <span className="truncate">{label}</span>
            <ChevronDown className="h-2.5 w-2.5 shrink-0" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="max-h-[320px] w-[260px] overflow-y-auto">
          {!hasModels ? (
            <div className="px-2.5 py-2 text-[12px] text-muted-foreground">{t('chat.model.none')}</div>
          ) : null}
          {(providers || []).map((provider) => (
            <div key={provider.id}>
              <DropdownMenuLabel className="text-[11px] uppercase tracking-[0.06em] text-muted-foreground">
                {provider.name}
              </DropdownMenuLabel>
              {(provider.models || []).map((model) => (
                <DropdownMenuItem
                  key={model.id}
                  onSelect={() => onChange(model.id)}
                  className="text-[13px]"
                >
                  <span className="min-w-0 flex-1 truncate">{model.name || model.model_id}</span>
                  {model.id === selectedId ? <Check className="h-3.5 w-3.5" /> : null}
                </DropdownMenuItem>
              ))}
            </div>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
      {fallback ? (
        <span className="absolute right-0 top-0 h-1.5 w-1.5 rounded-full bg-warning" title={t('chat.model.fallback')} />
      ) : null}
    </div>
  )
}

function ThinkingPicker({ value, disabled, onChange }) {
  const { t } = useI18n()
  const levels = THINKING_LEVELS
  const current = levels.includes(value) ? value : 'off'
  return (
    <div className="relative shrink-0">
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            disabled={disabled}
            title={t('chat.thinking.select')}
            className="flex h-7 max-w-[160px] items-center gap-1.5 rounded-md border border-transparent bg-transparent px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:border-border hover:bg-surface-2 hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50"
          >
            <span className="truncate">{t(`chat.thinking.${current}`)}</span>
            <ChevronDown className="h-2.5 w-2.5 shrink-0" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="w-[170px]">
          <DropdownMenuLabel className="text-[11px] uppercase tracking-[0.06em] text-muted-foreground">
            {t('chat.thinking.label')}
          </DropdownMenuLabel>
          {levels.map((level) => (
            <DropdownMenuItem key={level} onSelect={() => onChange(level)} className="text-[13px]">
              <span className="min-w-0 flex-1 truncate">{t(`chat.thinking.${level}`)}</span>
              {level === current ? <Check className="h-3.5 w-3.5" /> : null}
            </DropdownMenuItem>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  )
}

function ProjectPicker({ projects, cwd, disabled, onChange, onCreateRequest }) {
  const { t } = useI18n()
  const list = projects || []
  const current = list.find((project) => project.root_dir === cwd)
  const label = current?.name || (cwd ? projectBaseName(cwd) : t('chat.project.none'))
  return (
    <div className="relative min-w-0 shrink-0">
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button
            type="button"
            disabled={disabled}
            title={current?.root_dir || t('chat.project.select')}
            className="flex h-7 max-w-[220px] items-center gap-1.5 rounded-md border border-transparent bg-transparent px-2 text-[12px] leading-none text-muted-foreground transition-colors hover:border-border hover:bg-surface-2 hover:text-foreground focus-visible:border-border focus-visible:bg-surface-2 disabled:cursor-not-allowed disabled:opacity-50"
          >
            <Folder className="h-3 w-3 shrink-0" />
            <span className="truncate">{label}</span>
            <ChevronDown className="h-2.5 w-2.5 shrink-0" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="max-h-[360px] w-[300px] overflow-y-auto">
          <DropdownMenuLabel className="text-[11px] uppercase tracking-[0.06em] text-muted-foreground">
            {t('chat.project.directories')}
          </DropdownMenuLabel>
          {list.map((project) => (
            <DropdownMenuItem
              key={project.id}
              onSelect={() => onChange(project.root_dir)}
              className="items-start py-1.5 text-[13px]"
            >
              <Folder className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1">
                <span className="flex min-w-0 items-center gap-1">
                  <span className="truncate">{project.name}</span>
                  {project.is_default ? (
                    <span className="shrink-0 rounded-sm bg-surface-2 px-1 py-0.5 text-[10px] text-muted-foreground">
                      {t('projects.defaultBadge')}
                    </span>
                  ) : null}
                </span>
                <span className="mt-0.5 block truncate font-mono text-[10px] text-muted-foreground/75">
                  {project.root_dir}
                </span>
              </span>
              {project.root_dir === cwd ? <Check className="mt-0.5 h-3.5 w-3.5 shrink-0" /> : null}
            </DropdownMenuItem>
          ))}
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => onCreateRequest?.()} className="text-[13px]">
            <Plus className="h-3.5 w-3.5 text-muted-foreground" />
            {t('chat.project.newProject')}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  )
}

export function ChatThread({
  threadId,
  onThreadCreated,
  llmModelId,
  effectiveModelId,
  effectiveModelName,
  modelFallback,
  onModelChanged,
  onModelSelected,
  cwd,
  projects = [],
  onCwdChanged,
  onCwdSelected,
  onProjectsChanged,
}) {
  const { t } = useI18n()
  const { productName } = useAppConfig()
  const openArtifact = useUiStore((s) => s.openArtifact)
  const key = threadId || DRAFT_THREAD_KEY
  const fallbackThread = useMemo(() => createDefaultThread(key), [key])
  const thread = useThreadStore((state) => state.threads[key]) || fallbackThread
  const isRunning = thread.isRunning
  const [quickPrompts, setQuickPrompts] = useState([])
  const [modelProviders, setModelProviders] = useState([])
  const [selectedModelId, setSelectedModelId] = useState(llmModelId || effectiveModelId || null)
  const [selectedThinking, setSelectedThinking] = useState(thread.thinkingLevel || 'off')
  const [projectPickerOpen, setProjectPickerOpen] = useState(false)
  const [changingCwd, setChangingCwd] = useState(false)
  const [projectPickerError, setProjectPickerError] = useState(null)
  const pendingAttachmentsRef = useRef([])
  const clearAttachmentsRef = useRef(null)
  const fillToInputRef = useRef(null)
  const viewportRef = useRef(null)
  const stickToBottomRef = useRef(true)
  const loadingEarlierRef = useRef(false)
  const { isReady: inferenceReady, processState } = useInferenceHealthContext()

  const startingStates = ['starting', 'warming_up', 'restarting']
  const isInferenceStarting = startingStates.includes(String(processState || '').toLowerCase())
  const inferenceNotReady = isInferenceStarting && !selectedModelId

  useEffect(() => {
    if (!threadId) return undefined
    useThreadStore.getState().initThread(threadId)
    return () => {
      useThreadStore.getState().abortThread(threadId)
    }
  }, [threadId])

  useEffect(() => {
    setSelectedModelId(thread.llmModelId || llmModelId || effectiveModelId || null)
  }, [threadId, thread.llmModelId, llmModelId, effectiveModelId])

  useEffect(() => {
    if (thread.thinkingLevel) setSelectedThinking(thread.thinkingLevel)
  }, [threadId, thread.thinkingLevel])

  useEffect(() => {
    let cancelled = false
    getModelCatalog()
      .then((data) => {
        if (cancelled) return
        const providers = data?.providers || []
        setModelProviders(providers)
        if (!threadId && !selectedModelId && !thread.sessionModel) {
          const models = providers.flatMap((provider) => provider.models || [])
          const fallback = models.find((model) => model.is_default) || models[0]
          if (fallback) {
            setSelectedModelId(fallback.id)
            onModelSelected?.(fallback.id)
          }
        }
      })
      .catch(() => {
        if (!cancelled) setModelProviders([])
      })
    return () => {
      cancelled = true
    }
  }, [])

  useEffect(() => {
    fetch('/api/quick-prompts/public')
      .then((res) => res.json())
      .then((data) => setQuickPrompts(data.prompts || []))
      .catch(() => {})
  }, [])

  const messages = thread.sessionState.messages
  const streamingMessage = thread.streamingState.streamingMessage
  const entryIds = thread.sessionState.entryIds
  const aliases = thread.aliases

  const renderKeys = useMemo(
    () => messageRenderKeys(entryIds, messages.length, aliases),
    [entryIds, messages.length, aliases],
  )
  const groups = useMemo(
    () => buildGroups({
      messages,
      streamingMessage,
      keys: renderKeys,
      cwd: thread.cwd || cwd || null,
      turnCheckpoints: thread.turnCheckpoints,
      activeToolResults: thread.sessionState.activeToolResults,
      activePhase: thread.sessionState.agentPhase,
    }),
    [
      messages,
      streamingMessage,
      renderKeys,
      thread.cwd,
      cwd,
      thread.turnCheckpoints,
      thread.sessionState.activeToolResults,
      thread.sessionState.agentPhase,
    ],
  )

  useEffect(() => {
    const el = viewportRef.current
    if (!el || loadingEarlierRef.current) return
    if (stickToBottomRef.current) el.scrollTop = el.scrollHeight
  }, [messages.length, streamingMessage])

  const handleScroll = () => {
    const el = viewportRef.current
    if (!el) return
    stickToBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 120
  }

  const scrollToBottom = () => {
    const el = viewportRef.current
    if (!el) return
    stickToBottomRef.current = true
    el.scrollTop = el.scrollHeight
  }

  const handleLoadEarlier = async () => {
    if (!threadId || thread.loadingMore) return
    const el = viewportRef.current
    const previousHeight = el?.scrollHeight || 0
    const previousTop = el?.scrollTop || 0
    loadingEarlierRef.current = true
    try {
      await useThreadStore.getState().loadEarlier(threadId)
    } catch {
      // error stored in thread
    }
    requestAnimationFrame(() => {
      if (el) {
        const delta = el.scrollHeight - previousHeight
        el.scrollTop = previousTop + delta
      }
      loadingEarlierRef.current = false
    })
  }

  const setThreadError = (error, fallback) => {
    if (!threadId) return
    useThreadStore.getState().setThreadPatch(threadId, {
      error: { code: error?.code || 'error', message: error?.message || fallback || t('chat.errorStream') },
    })
  }

  const handleModelChange = useCallback(async (modelId) => {
    if (!modelId) return
    if (!threadId) {
      setSelectedModelId(modelId)
      onModelSelected?.(modelId)
      return
    }
    try {
      await useThreadStore.getState().setModel(threadId, modelId)
      setSelectedModelId(modelId)
      const provider = modelProviders.find((item) => (item.models || []).some((model) => model.id === modelId))
      const model = provider?.models?.find((item) => item.id === modelId)
      onModelChanged?.(threadId, {
        llmModelId: modelId,
        effectiveModelName: model?.name || model?.model_id || null,
      })
    } catch (error) {
      toast.error(error.message || t('chat.model.updateFailed'))
      setThreadError(error, t('chat.model.updateFailed'))
    }
  }, [modelProviders, onModelChanged, onModelSelected, t, threadId])

  const handleThinkingChange = useCallback(async (level) => {
    if (!level) return
    setSelectedThinking(level)
    if (!threadId) return
    try {
      await useThreadStore.getState().setThinkingLevel(threadId, level)
    } catch (error) {
      toast.error(error.message || t('chat.thinking.updateFailed'))
      setThreadError(error, t('chat.thinking.updateFailed'))
    }
  }, [t, threadId])

  const handleAbort = useCallback(async () => {
    if (!threadId) return
    try {
      await useThreadStore.getState().abort(threadId)
    } catch (error) {
      toast.error(error.message || t('chat.errorSend'))
      setThreadError(error, t('chat.errorSend'))
    }
  }, [t, threadId])

  const handleCompact = useCallback(async () => {
    if (!threadId) return
    try {
      await useThreadStore.getState().compact(threadId)
    } catch (error) {
      toast.error(error.message || t('chat.compactFailed'))
      setThreadError(error, t('chat.compactFailed'))
    }
  }, [t, threadId])

  const changeCwd = useCallback(async (nextCwd) => {
    if (!nextCwd || nextCwd === cwd) return null
    if (!threadId) {
      onCwdSelected?.(nextCwd)
      return null
    }
    throw new Error(t('chat.project.locked'))
  }, [cwd, onCwdSelected, t, threadId])

  const handleProjectChange = useCallback(async (nextCwd) => {
    try {
      await changeCwd(nextCwd)
    } catch (error) {
      toast.error(error.message || t('chat.project.updateFailed'))
    }
  }, [changeCwd, t])

  const handleNewProjectDirectory = useCallback(async (path) => {
    if (changingCwd) return
    setChangingCwd(true)
    setProjectPickerError(null)
    try {
      await changeCwd(path)
      setProjectPickerOpen(false)
      setProjectPickerError(null)
      await onProjectsChanged?.()
    } catch (error) {
      const message = error.message || t('chat.project.createFailed')
      setProjectPickerError(message)
      toast.error(message)
    } finally {
      setChangingCwd(false)
    }
  }, [changeCwd, changingCwd, onProjectsChanged, t])

  const handleSend = useCallback((text) => {
    void useThreadStore.getState().sendMessage(key, {
      text,
      attachments: pendingAttachmentsRef.current,
      modelId: selectedModelId,
      cwd: thread.cwd || cwd,
      thinkingLevel: selectedThinking,
      inferenceReady,
      onThreadCreated,
      onClearAttach: () => clearAttachmentsRef.current?.(),
      onFillToInput: (value) => fillToInputRef.current?.(value),
    })
  }, [cwd, inferenceReady, key, onThreadCreated, selectedModelId, selectedThinking, thread.cwd])

  const handleAttachmentsChange = useCallback((attachments) => {
    pendingAttachmentsRef.current = attachments || []
  }, [])

  const fillToInput = useCallback((text) => {
    fillToInputRef.current?.(text)
  }, [])

  const renderIcon = (iconName) => {
    const iconMap = {
      Sparkles: <Sparkles className="h-4 w-4" />,
      Code: <Code className="h-4 w-4" />,
      FileQuestion: <FileQuestion className="h-4 w-4" />,
      Lightbulb: <Lightbulb className="h-4 w-4" />,
    }
    return iconMap[iconName] || <Sparkles className="h-4 w-4" />
  }

  const queuedCount = (thread.queued?.steering?.length || 0) + (thread.queued?.followUp?.length || 0)
  const compactResult = thread.sessionState.compactResult
  const compactError = thread.sessionState.compactError

  return (
    <div className="flex h-full flex-col bg-background" style={{ '--thread-max-width': '780px' }}>
      <div
        ref={viewportRef}
        onScroll={handleScroll}
        className="relative flex flex-1 flex-col overflow-y-auto px-4 pt-4 sm:px-6"
      >
        {thread.isLoading ? (
          <div className="absolute inset-0 z-50 flex flex-col items-center justify-center gap-2 bg-background">
            <Loader2 className="h-5 w-5 animate-spin text-muted-foreground" />
            <p className="text-xs text-muted-foreground">{t('chat.loadingHistory')}</p>
          </div>
        ) : null}

        {!thread.isLoading ? (
          <>
            {thread.hasMore ? (
              <div className="mx-auto mb-2 flex w-full max-w-[780px] justify-center px-1">
                <button
                  type="button"
                  onClick={() => void handleLoadEarlier()}
                  disabled={thread.loadingMore}
                  className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-surface-1 px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground disabled:opacity-60"
                >
                  {thread.loadingMore ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
                  {thread.loadingMore ? t('chat.loadingEarlier') : t('chat.loadEarlier')}
                </button>
              </div>
            ) : null}

            {groups.length === 0 ? (
              <div className="flex h-full flex-col items-center justify-center gap-7 py-12 text-center">
                <BrandMark className="h-14 w-14 rounded-xl" iconClassName="h-8 w-8" />
                <div className="space-y-2">
                  <h2 className="text-2xl font-semibold tracking-[-0.02em]">{productName}</h2>
                  <p className="mx-auto max-w-lg text-[14px] leading-6 text-muted-foreground">
                    {t('chat.empty.subtitle')}
                  </p>
                </div>
                {quickPrompts.length > 0 ? (
                  <div className="mt-1 grid w-full max-w-2xl grid-cols-1 gap-3 sm:grid-cols-2">
                    {quickPrompts.map((prompt) => (
                      <SuggestionCard
                        key={prompt.id}
                        icon={renderIcon(prompt.icon)}
                        title={prompt.title}
                        description={prompt.description}
                        onClick={() => fillToInput(prompt.prompt)}
                      />
                    ))}
                  </div>
                ) : null}
              </div>
            ) : (
              groups.map((group, groupIndex) => {
                const isLastGroup = groupIndex === groups.length - 1
                const hasStreaming = group.assistantEntries.some((entry) => entry.message._streaming)
                const hasAnyAnswer = group.assistantEntries.some((entry) => entry.answerBlocks.length > 0)
                const active = isLastGroup
                  && (hasStreaming || thread.isRunning)
                  && (group.items.length > 0 || !hasAnyAnswer)
                const showProcess = group.items.length > 0 || active
                return (
                  <div key={group.key}>
                    {group.userEntries.map(({ message, key: messageKey }) => (
                      <UserMessage
                        key={messageKey}
                        message={message}
                        onFillToInput={fillToInput}
                      />
                    ))}
                    {showProcess ? (
                      <div className="mx-auto w-full max-w-[780px] px-1 pt-3">
                        <ProcessFold
                          items={group.items}
                          active={active}
                          startedAt={thread.startedAt}
                          phase={thread.sessionState.agentPhase}
                        />
                      </div>
                    ) : null}
                    {group.hints.map((hint, hintIndex) => (
                      <div
                        key={`hint-${hintIndex}`}
                        className="mx-auto flex w-full max-w-[780px] items-center gap-2 px-1 py-1 text-[12px] text-muted-foreground"
                      >
                        <FileText className="h-3.5 w-3.5" />
                        <span className="truncate">
                          {hint.content || t('chat.hints.compacted')}
                        </span>
                      </div>
                    ))}
                    {group.assistantEntries.map(({ message, key: messageKey, answerBlocks }) => (
                      <AssistantAnswer
                        key={messageKey}
                        message={message}
                        isStreaming={message._streaming === true}
                        turnFiles={messageKey === group.finalAnswerKey ? group.turnFiles : []}
                        cwd={thread.cwd || cwd || null}
                        onOpenArtifact={openArtifact}
                      />
                    ))}
                  </div>
                )
              })
            )}
          </>
        ) : null}

        <div className="h-16 shrink-0" />

        <div className="sticky bottom-0 mx-auto mt-auto flex w-full max-w-[780px] flex-col gap-2.5 overflow-visible bg-background pb-4 pt-3">
          {inferenceNotReady ? (
            <div className="mx-auto flex w-full items-center gap-2 rounded-lg border border-warning/25 bg-warning/10 px-3.5 py-2.5 text-[13px] text-warning">
              <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />
              <span>{t('chat.starting')}</span>
            </div>
          ) : null}
          {queuedCount > 0 ? (
            <div className="mx-auto flex w-full items-center gap-2 rounded-lg border border-warning/25 bg-warning/10 px-3.5 py-2 text-[12px] text-warning">
              <span className="af-typing-dot" />
              <span>{t('chat.queuedCount', { count: queuedCount })}</span>
            </div>
          ) : null}
          {thread.retry ? (
            <div className="mx-auto flex w-full items-center gap-2 rounded-lg border border-warning/25 bg-warning/10 px-3.5 py-2 text-[12px] text-warning">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              <span>
                {t('chat.hints.retrying', {
                  attempt: thread.retry.attempt,
                  max: thread.retry.maxRetries ?? thread.retry.attempt,
                })}
              </span>
            </div>
          ) : null}
          {thread.sessionState.isCompacting ? (
            <div className="mx-auto flex w-full items-center gap-2 text-[12px] text-muted-foreground">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              <span>{t('chat.hints.compacting')}</span>
            </div>
          ) : null}
          {compactError ? (
            <div className="mx-auto w-full text-[12px] text-destructive">
              {t('chat.hints.compactionFailed', { message: compactError })}
            </div>
          ) : null}
          {compactResult && !compactError ? (
            <div className="mx-auto w-full text-[12px] text-muted-foreground">
              {t('chat.hints.compactedResult', {
                before: compactResult.tokensBefore ?? '?',
                after: compactResult.estimatedTokensAfter ?? '?',
              })}
            </div>
          ) : null}
          {thread.error ? (
            <div className="mx-auto flex w-full items-start gap-2 rounded-lg border border-destructive/20 bg-destructive/5 px-3.5 py-2 text-[12px] text-destructive">
              <span className="mt-0.5 h-1.5 w-1.5 shrink-0 rounded-full bg-destructive" />
              <span className="break-words">{thread.error.message || t('chat.errorStream')}</span>
            </div>
          ) : null}
          <ScrollToBottom onClick={scrollToBottom} />
          <Composer
            onSend={handleSend}
            onAttachmentsChange={handleAttachmentsChange}
            clearAttachmentsRef={clearAttachmentsRef}
            fillToInputRef={fillToInputRef}
            disabled={inferenceNotReady}
            running={isRunning}
            isSending={thread.isSending}
            onAbort={handleAbort}
            onCompact={handleCompact}
            canCompact={Boolean(threadId)}
            projectPicker={(
              <ProjectPicker
                projects={projects}
                cwd={thread.cwd || cwd}
                disabled={Boolean(threadId) || changingCwd}
                onChange={(nextCwd) => void handleProjectChange(nextCwd)}
                onCreateRequest={() => {
                  setProjectPickerError(null)
                  setProjectPickerOpen(true)
                }}
              />
            )}
            modelPicker={(
              <ModelPicker
                providers={modelProviders}
                value={selectedModelId}
                sessionModel={thread.sessionModel}
                effectiveName={effectiveModelName}
                fallback={modelFallback}
                disabled={isRunning}
                onChange={(modelId) => void handleModelChange(modelId)}
              />
            )}
            thinkingPicker={(
              <ThinkingPicker
                value={selectedThinking}
                disabled={isRunning}
                onChange={(level) => void handleThinkingChange(level)}
              />
            )}
          />
        </div>
      </div>

      {projectPickerOpen ? (
        <DirectoryPicker
          initialPath={thread.cwd || cwd || projects.find((project) => project.is_default)?.root_dir || undefined}
          busy={changingCwd}
          error={projectPickerError}
          onCancel={() => {
            if (changingCwd) return
            setProjectPickerOpen(false)
            setProjectPickerError(null)
          }}
          onSelect={(path) => void handleNewProjectDirectory(path)}
        />
      ) : null}
    </div>
  )
}

export default ChatThread
