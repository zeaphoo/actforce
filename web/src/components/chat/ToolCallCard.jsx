import { useEffect, useMemo, useState } from 'react'
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Clock,
  Copy,
  Download,
  ExternalLink,
  Loader2,
  Wrench,
} from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { getAuthHeaders } from '../../lib/auth'
import {
  getFullOutputPath,
  isBashToolName,
  isCodemodeToolName,
  parseStreamingJson,
  prettyToolInput,
  toolFieldsOfInput,
  toolHasTruncatedOutput,
  toolInputIsStreaming,
  toolInputSummary,
  buildBashOutputUrl,
  normalizeBashExecution,
} from '../../lib/agent/tool-display.js'
import {
  getToolResultImages,
  getToolResultText,
  stripAnsi,
} from '../../lib/agent/message-display.js'
import {
  codemodeView,
  stripCodemodeHeader,
} from '../../lib/codemode-view.js'
import { extractSubagentFromToolStep, formatDurationMs } from '../../lib/subagent.js'
import useUiStore from '../../lib/uiStore'
import { SubagentStatusPill } from './SubagentReport'
import { CodemodeView } from './CodemodeView'
import { cn } from '../../lib/utils'

const MAX_INLINE_FULL_OUTPUT = 5 * 1024 * 1024

function statusIcon(status, type) {
  if (status === 'running' || type === 'progress') {
    return <Loader2 className="h-3.5 w-3.5 animate-spin text-primary" />
  }
  if (status === 'error' || status === 'failed' || type === 'error') {
    return <AlertTriangle className="h-3.5 w-3.5 text-destructive" />
  }
  if (status === 'interrupted' || status === 'aborted') {
    return <AlertTriangle className="h-3.5 w-3.5 text-warning" />
  }
  if (status === 'success' || status === 'completed') {
    return <Check className="h-3.5 w-3.5 text-success" />
  }
  return <Wrench className="h-3.5 w-3.5 text-muted-foreground" />
}

function statusLabel(status, t) {
  if (status === 'running') return t('chat.processing.statusRunning')
  if (status === 'error' || status === 'failed') return t('chat.processing.statusError')
  if (status === 'interrupted') return t('chat.processing.statusInterrupted')
  if (status === 'aborted') return t('chat.processing.statusAborted')
  if (status === 'success' || status === 'completed') return t('chat.processing.statusSuccess')
  return ''
}

function stripCodemodeResultText(result) {
  if (!result) return ''
  const stripped = stripCodemodeHeader(result.content)
  if (typeof stripped === 'string') return stripAnsi(stripped)
  if (Array.isArray(stripped)) {
    return stripAnsi(
      stripped
        .map((block) => (block?.type === 'text' && typeof block.text === 'string' ? block.text : ''))
        .filter(Boolean)
        .join('\n'),
    )
  }
  return stripAnsi(getToolResultText(result))
}

function saveTextFile(filename, text) {
  if (typeof document === 'undefined') return
  const blob = new Blob([String(text ?? '')], { type: 'text/plain;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = filename
  link.click()
  URL.revokeObjectURL(url)
}

async function fetchTextFile(url, fallbackName) {
  const response = await fetch(url, { headers: getAuthHeaders() })
  if (!response.ok) throw new Error(`HTTP ${response.status}`)
  const blob = await response.blob()
  const objectUrl = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = objectUrl
  link.download = fallbackName
  link.click()
  URL.revokeObjectURL(objectUrl)
}

export function ToolCallCard({
  step,
  sessionId = null,
  onOpenSubagent = null,
  entryId = null,
  blockIndex = null,
  active = false,
}) {
  const { t } = useI18n()
  const openArtifact = useUiStore((state) => state.openArtifact)
  const [expanded, setExpanded] = useState(false)
  const [copied, setCopied] = useState(false)
  const [fullOutput, setFullOutput] = useState(null)
  const [loadingFull, setLoadingFull] = useState(false)
  const [fullError, setFullError] = useState(null)

  const toolName = step?.toolName || 'tool'
  const status = step?.status || 'running'
  const interrupted = Boolean(step?.interrupted) || status === 'interrupted'
  const isError = status === 'error' || (Boolean(step?.isError) && !interrupted)
  const isCodemode = isCodemodeToolName(toolName)
  const isBash = isBashToolName(toolName)
  const bashExecution = step?.bashExecution || null
  const normalizedBash = useMemo(
    () => (bashExecution ? normalizeBashExecution(bashExecution) : null),
    [bashExecution],
  )
  const subagent = step?.subagent || extractSubagentFromToolStep(step || {})
  const duration = formatDurationMs(subagent?.durationMs ?? step?.durationMs)
  const isStreamingInput = toolInputIsStreaming(step || {})
  const parsedPartialInput = useMemo(() => {
    if (!isStreamingInput) return null
    return parseStreamingJson(step?.rawInput)
  }, [isStreamingInput, step?.rawInput])

  const codemode = useMemo(() => (
    isCodemode
      ? codemodeView({
        input: step?.input,
        rawInput: step?.rawInput,
        result: step?.result,
        status,
      })
      : null
  ), [isCodemode, status, step?.input, step?.rawInput, step?.result])

  const prettyInput = useMemo(
    () => prettyToolInput(step?.input, step?.rawInput),
    [step?.input, step?.rawInput],
  )
  const toolFields = useMemo(() => {
    if (isCodemode) return null
    const input = parsedPartialInput || step?.input
    return toolFieldsOfInput(input)
  }, [isCodemode, parsedPartialInput, step?.input])

  const resultText = useMemo(() => {
    if (normalizedBash) return stripAnsi(normalizedBash.output)
    if (isCodemode) return stripCodemodeResultText(step?.result)
    if (typeof step?.resultText === 'string' && step.resultText) {
      return stripAnsi(step.resultText)
    }
    if (typeof step?.result?.content === 'string') {
      return stripAnsi(step.result.content)
    }
    return stripAnsi(getToolResultText(step?.result))
  }, [isCodemode, normalizedBash, step?.result, step?.resultText])

  const resultImages = useMemo(() => {
    if (Array.isArray(step?.resultImages) && step.resultImages.length > 0) return step.resultImages
    return getToolResultImages(step?.result)
  }, [step?.result, step?.resultImages])

  const fullOutputPath = (isBash || normalizedBash)
    ? (getFullOutputPath(step?.result)
      || getFullOutputPath(step?.bashExecution)
      || (normalizedBash?.fullOutputPath ?? null))
    : null
  const fullOutputUrl = buildBashOutputUrl(sessionId, fullOutputPath)
  const displayResultText = fullOutput !== null ? stripAnsi(fullOutput) : resultText
  const truncated = Boolean(normalizedBash?.truncated)
    || toolHasTruncatedOutput(step?.result)
    || Boolean(step?.result?.details?.fullOutputPath)
    || Boolean(step?.result?.details?.full_output_path)

  useEffect(() => {
    setFullOutput(null)
    setFullError(null)
    setLoadingFull(false)
  }, [fullOutputPath])

  const previewText = useMemo(() => {
    if (subagent?.description || subagent?.task) {
      return String(subagent.description || subagent.task)
    }
    if (isCodemode && codemode) {
      if (codemode.code) return codemode.preview || codemode.code.replace(/\s+/g, ' ').slice(0, 140)
      if (isStreamingInput) return t('chat.tool.generatingToolInput')
    }
    if (normalizedBash?.command) return normalizedBash.command
    if (isStreamingInput) return t('chat.tool.generatingToolInput')
    return toolInputSummary(step?.input, step?.rawInput, 140)
  }, [codemode, isCodemode, isStreamingInput, normalizedBash, step?.input, step?.rawInput, subagent, t])

  const canOpenSubagent = Boolean(subagent?.childSessionId && onOpenSubagent)
  const hasResult = Boolean(step?.result)
    || Boolean(normalizedBash)
    || Boolean(typeof step?.resultText === 'string' && step.resultText.length > 0)
  const resultIsEmpty = hasResult && !displayResultText.trim() && resultImages.length === 0

  const copyResult = async () => {
    if (!displayResultText) return
    try {
      await navigator.clipboard.writeText(displayResultText)
      setCopied(true)
      setTimeout(() => setCopied(false), 1500)
    } catch {
      // clipboard unavailable
    }
  }

  const loadFullOutput = async () => {
    if (!fullOutputUrl || loadingFull) return
    setLoadingFull(true)
    setFullError(null)
    try {
      const response = await fetch(fullOutputUrl, { headers: getAuthHeaders() })
      const data = await response.json().catch(() => null)
      if (!response.ok || data?.success === false) {
        throw new Error(data?.message || data?.error || `HTTP ${response.status}`)
      }
      const output = data?.data?.output ?? data?.output
      if (typeof output !== 'string') throw new Error(t('chat.tool.fullUnavailable'))
      if (output.length > MAX_INLINE_FULL_OUTPUT) {
        throw new Error(t('chat.tool.fullTooLarge'))
      }
      setFullOutput(output)
    } catch (error) {
      setFullError(error?.message || t('chat.tool.fullUnavailable'))
    } finally {
      setLoadingFull(false)
    }
  }

  const downloadFullOutput = async () => {
    if (!fullOutputUrl) return
    try {
      await fetchTextFile(buildBashOutputUrl(sessionId, fullOutputPath, { download: true }), 'bash-output.log')
    } catch (error) {
      setFullError(error?.message || t('chat.tool.fullUnavailable'))
    }
  }

  return (
    <div
      className={cn(
        'overflow-hidden rounded-md border text-[12px]',
        isError
          ? 'border-destructive/35 bg-destructive/5'
          : interrupted
            ? 'border-warning/35 bg-warning/5'
            : 'border-border bg-surface-1/60',
      )}
      data-tool-call-id={step?.toolCallId || undefined}
      data-tool-state={status}
      data-entry-id={entryId || undefined}
    >
      <div className="flex items-stretch">
        <button
          type="button"
          onClick={() => setExpanded((value) => !value)}
          aria-expanded={expanded}
          className="flex min-w-0 flex-1 items-start gap-2 px-2.5 py-2 text-left transition-colors hover:bg-surface-2/60"
        >
          <span className="mt-0.5 grid h-3.5 w-3.5 shrink-0 place-items-center">
            {statusIcon(status)}
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
              <span className="font-mono text-[11px] font-medium text-foreground">{toolName}</span>
              {subagent ? (
                <>
                  <SubagentStatusPill status={subagent.status || status} />
                  {subagent.profile ? (
                    <span className="rounded bg-surface-2 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                      {subagent.profile}
                    </span>
                  ) : null}
                </>
              ) : (
                <span
                  className={cn(
                    'text-[10px]',
                    isError
                      ? 'text-destructive'
                      : interrupted
                        ? 'text-warning'
                        : 'text-muted-foreground/80',
                  )}
                >
                  {statusLabel(status, t)}
                </span>
              )}
              {interrupted ? (
                <span className="rounded-sm bg-warning/15 px-1.5 py-0.5 text-[10px] font-medium text-warning">
                  {t('chat.tool.interrupted')}
                </span>
              ) : null}
              {isCodemode && codemode?.callCount > 0 ? (
                <span className="text-[10px] tabular-nums text-muted-foreground/80">
                  {t('chat.codemode.callCount', { count: codemode.callCount })}
                </span>
              ) : null}
              {duration ? (
                <span className="inline-flex items-center gap-1 text-[10px] tabular-nums text-muted-foreground/80">
                  <Clock className="h-3 w-3" />
                  {duration}
                </span>
              ) : null}
              {normalizedBash?.exitCode !== undefined ? (
                <span
                  className={cn(
                    'rounded-sm px-1.5 py-0.5 text-[10px] tabular-nums',
                    normalizedBash.exitCode === 0
                      ? 'bg-surface-2 text-muted-foreground'
                      : 'bg-destructive/10 text-destructive',
                  )}
                >
                  {t('chat.tool.exitCode', { code: normalizedBash.exitCode })}
                </span>
              ) : null}
            </div>
            {previewText ? (
              <div
                className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground/80"
                title={previewText}
              >
                {previewText}
              </div>
            ) : null}
          </div>
          {expanded ? (
            <ChevronDown className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          ) : (
            <ChevronRight className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          )}
        </button>
        {canOpenSubagent ? (
          <button
            type="button"
            onClick={(event) => {
              event.stopPropagation()
              onOpenSubagent({
                sessionId: subagent.childSessionId,
                description: subagent.description,
                profile: subagent.profile,
                status: subagent.status,
              })
            }}
            className="inline-flex shrink-0 items-center gap-1 border-l border-border px-2 text-[10px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
            title={t('chat.subagent.openSession')}
          >
            <ExternalLink className="h-3 w-3" />
            <span className="hidden sm:inline">{t('chat.subagent.openSession')}</span>
          </button>
        ) : null}
      </div>

      {resultImages.length > 0 ? (
        <div className="flex flex-wrap gap-2 border-t border-border/60 px-2.5 py-2">
          {resultImages.map((image, index) => (
            <button
              key={`${image.url.slice(0, 32)}-${index}`}
              type="button"
              onClick={() => openArtifact({
                name: image.name || `tool-result-${index + 1}.png`,
                url: image.url,
                mime: image.mime,
                kind: 'image',
              })}
              title={t('chat.tool.openImage')}
              className="group/image max-w-full overflow-hidden rounded-md border border-border bg-background"
            >
              <img
                src={image.url}
                alt={image.name || t('chat.tool.image')}
                loading="lazy"
                className="max-h-64 max-w-full object-contain transition-opacity group-hover/image:opacity-90"
              />
            </button>
          ))}
        </div>
      ) : null}

      {expanded ? (
        <div className="border-t border-border/70">
          {isCodemode ? (
            <CodemodeView
              code={codemode?.code}
              calls={codemode?.calls || []}
              omitted={codemode?.omitted || 0}
              running={codemode?.running}
              progress={codemode?.progress}
              rawInput={step?.rawInput}
            />
          ) : (
            <div className="space-y-1 bg-surface-1/60 px-2.5 py-2">
              <div className="flex items-center gap-2 text-[10px] text-muted-foreground">
                <span>{t('chat.tool.input')}</span>
                {isStreamingInput ? (
                  <span className="inline-flex items-center gap-1 text-primary">
                    <Loader2 className="h-3 w-3 animate-spin" />
                    {t('chat.tool.generatingToolInput')}
                  </span>
                ) : null}
              </div>
              {!isStreamingInput && toolFields ? (
                <div className="overflow-hidden rounded border border-border/70 bg-background/50">
                  {toolFields.map((field) => (
                    <div
                      key={field.key}
                      className="flex min-w-0 gap-2 border-b border-border/50 px-2 py-1 last:border-b-0 font-mono text-[10px]"
                    >
                      <span className="w-28 shrink-0 truncate text-muted-foreground" title={field.key}>
                        {field.key}
                      </span>
                      {field.multiline ? (
                        <pre className="min-w-0 flex-1 whitespace-pre-wrap break-words text-foreground/90">
                          {field.value}
                        </pre>
                      ) : (
                        <span className="min-w-0 flex-1 break-words text-foreground/90">{field.value}</span>
                      )}
                    </div>
                  ))}
                </div>
              ) : (
                <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded border border-border/70 bg-background/50 p-2 font-mono text-[10px] leading-5 text-foreground/90">
                  {prettyInput || t('chat.tool.noInput')}
                </pre>
              )}
            </div>
          )}

          <div className="space-y-1.5 border-t border-border/70 px-2.5 py-2">
            <div className="flex flex-wrap items-center gap-2 text-[10px] text-muted-foreground">
              <span>{normalizedBash ? t('chat.tool.bashOutput') : t('chat.tool.result')}</span>
              {truncated ? (
                <span className="rounded-sm bg-warning/15 px-1.5 py-0.5 text-[10px] text-warning">
                  {t('chat.tool.truncated')}
                </span>
              ) : null}
              {fullOutput !== null ? (
                <span className="rounded-sm bg-success/10 px-1.5 py-0.5 text-[10px] text-success">
                  {t('chat.tool.fullOutputLoaded')}
                </span>
              ) : null}
              <span className="ml-auto flex items-center gap-1">
                {displayResultText ? (
                  <>
                    <button
                      type="button"
                      onClick={() => void copyResult()}
                      className="inline-flex h-6 items-center gap-1 rounded border border-border bg-surface-1 px-1.5 text-[10px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                      title={t('chat.tool.copyResult')}
                    >
                      {copied ? <Check className="h-3 w-3 text-success" /> : <Copy className="h-3 w-3" />}
                      <span>{copied ? t('chat.tool.copied') : t('chat.tool.copy')}</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => saveTextFile(
                        isBash ? 'bash-output.log' : `${toolName || 'tool'}-output.txt`,
                        displayResultText,
                      )}
                      className="inline-flex h-6 items-center gap-1 rounded border border-border bg-surface-1 px-1.5 text-[10px] text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
                      title={t('chat.tool.downloadResult')}
                    >
                      <Download className="h-3 w-3" />
                    </button>
                  </>
                ) : null}
                {fullOutputUrl && fullOutput === null ? (
                  <button
                    type="button"
                    onClick={() => void loadFullOutput()}
                    disabled={loadingFull}
                    className="inline-flex h-6 items-center gap-1 rounded border border-border bg-surface-1 px-1.5 text-[10px] text-primary transition-colors hover:bg-surface-2 disabled:opacity-60"
                  >
                    {loadingFull ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
                    {loadingFull ? t('chat.tool.loadingFullOutput') : t('chat.tool.viewFullOutput')}
                  </button>
                ) : null}
                {fullOutputUrl ? (
                  <button
                    type="button"
                    onClick={() => void downloadFullOutput()}
                    className="inline-flex h-6 items-center gap-1 rounded border border-border bg-surface-1 px-1.5 text-[10px] text-primary transition-colors hover:bg-surface-2"
                  >
                    <Download className="h-3 w-3" />
                    {t('chat.tool.downloadFullOutput')}
                  </button>
                ) : null}
              </span>
            </div>
            {fullError ? (
              <div className="text-[10px] text-destructive">{fullError}</div>
            ) : null}
            {displayResultText ? (
              <pre
                className={cn(
                  'max-h-80 overflow-auto whitespace-pre-wrap break-words rounded border px-2 py-1.5 font-mono text-[11px] leading-5',
                  isError
                    ? 'border-destructive/20 bg-destructive/5 text-destructive'
                    : interrupted
                      ? 'border-warning/20 bg-warning/5 text-warning'
                      : 'border-border/70 bg-background/50 text-muted-foreground',
                )}
              >
                {displayResultText}
              </pre>
            ) : status === 'running' ? (
              <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                <Loader2 className="h-3 w-3 animate-spin" />
                <span>{t('chat.tool.running')}</span>
              </div>
            ) : resultIsEmpty ? (
              <div className="text-[10px] text-muted-foreground">{t('chat.tool.noOutput')}</div>
            ) : !hasResult ? (
              <div className="text-[10px] text-muted-foreground">
                {interrupted ? t('chat.tool.interruptedNoticeSingle') : t('chat.tool.noResult')}
              </div>
            ) : null}
            {normalizedBash?.error && !displayResultText.includes(normalizedBash.error) ? (
              <div className="text-[10px] text-destructive">{normalizedBash.error}</div>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  )
}

export default ToolCallCard
