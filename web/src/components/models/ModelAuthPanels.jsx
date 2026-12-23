import { useCallback, useEffect, useRef, useState } from 'react'
import { AlertCircle, Check, Copy, ExternalLink, Eye, EyeOff, Loader2, RefreshCw } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { getProviderCatalogEntry } from '../../lib/models/provider-catalog'
import {
  createOAuthFlowState,
  isOAuthFlowTerminal,
  startOAuthFlowClient,
} from '../../lib/models/model-oauth-flow'
import { sanitizeSecretMessage } from '../../lib/models/provider-endpoint'
import { ProviderIcon } from '../ProviderIcon'
import {
  Field,
  alertErrorCls,
  alertInfoCls,
  inputCls,
  smallSecondaryBtnCls,
  softBtnCls,
  subtleBtnCls,
} from './ui'

async function copyText(value, fallback) {
  try {
    if (navigator?.clipboard?.writeText) {
      await navigator.clipboard.writeText(value)
      return true
    }
  } catch {
    // Clipboard can be unavailable; the value remains visible/selectable.
  }
  return false
}

/** Shared API-key field with show/hide and optional clear-state controls. */
export function ApiKeyField({
  value,
  onChange,
  hint,
  placeholder,
  configured,
  clearRequested,
  onRequestClear,
  onCancelClear,
  hideLabel = false,
  inputRef,
  onKeyDown,
  id,
}) {
  const { t } = useI18n()
  const [showKey, setShowKey] = useState(false)
  const content = (
    <>
      <div className="flex gap-1.5">
        <div className="relative min-w-0 flex-1">
          <input
            id={id}
            ref={inputRef}
            className={`${inputCls} h-9 max-sm:min-h-11 pr-9`}
            type={showKey ? 'text' : 'password'}
            value={value}
            onChange={(event) => onChange(event.target.value)}
            onKeyDown={onKeyDown}
            autoComplete="off"
            spellCheck={false}
            placeholder={placeholder}
          />
          <button
            type="button"
            onClick={() => setShowKey((current) => !current)}
            className="absolute right-1 top-1/2 grid h-8 w-8 max-sm:h-11 max-sm:w-11 -translate-y-1/2 place-items-center rounded-md text-muted-foreground hover:bg-surface-2 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            title={showKey ? t('models.hideKey') : t('models.showKey')}
            aria-label={showKey ? t('models.hideKey') : t('models.showKey')}
          >
            {showKey ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
          </button>
        </div>
        {configured ? (
          <button
            type="button"
            onClick={clearRequested ? onCancelClear : onRequestClear}
            className={smallSecondaryBtnCls}
          >
            {clearRequested ? t('models.keepKey') : t('models.clearKey')}
          </button>
        ) : null}
      </div>
      {clearRequested ? (
        <span className="mt-1 block text-[10px] text-destructive">{t('models.keyWillClear')}</span>
      ) : null}
      {hideLabel && hint ? <span className="mt-1 block text-[10px] text-muted-foreground">{hint}</span> : null}
    </>
  )
  if (hideLabel) return <div className="min-w-0">{content}</div>
  return <Field label="API Key" hint={hint}>{content}</Field>
}

/**
 * Shared OAuth login state machine built on the pure `model-oauth-flow`
 * client. Never persists or displays access/refresh tokens.
 */
export function useOAuthLogin({
  providerId,
  providerName = '',
  autoStart = false,
  onConnected,
} = {}) {
  const { t } = useI18n()
  const [flowState, setFlowState] = useState(() => createOAuthFlowState({ providerId }))
  const [starting, setStarting] = useState(false)
  const [startError, setStartError] = useState(null)
  const clientRef = useRef(null)
  const aliveRef = useRef(true)
  const startIdRef = useRef(0)
  const startingRef = useRef(false)
  const connectedNotifiedRef = useRef(false)
  const connectedRef = useRef(onConnected)
  connectedRef.current = onConnected
  const autoStartedRef = useRef(null)

  const stopClient = useCallback(({ cancelFlow = false } = {}) => {
    const client = clientRef.current
    clientRef.current = null
    if (!client) return
    const current = client.getState()
    if (cancelFlow && !isOAuthFlowTerminal(current)) {
      Promise.resolve().then(() => client.cancel()).catch(() => {})
    }
    try { client.stop() } catch {}
  }, [])

  const start = useCallback(async () => {
    if (!providerId || startingRef.current) return
    startingRef.current = true
    const startId = ++startIdRef.current
    stopClient({ cancelFlow: true })
    setStarting(true)
    setStartError(null)
    connectedNotifiedRef.current = false
    setFlowState(createOAuthFlowState({ providerId }))
    try {
      const client = await startOAuthFlowClient({
        providerId,
        providerName,
        autoStart: false,
      })
      if (!aliveRef.current || startId !== startIdRef.current) {
        try { client.stop() } catch {}
        return
      }
      clientRef.current = client
      client.subscribe((next) => {
        if (!aliveRef.current || startId !== startIdRef.current) return
        setFlowState(next)
      })
      setFlowState(client.getState())
      client.start()
      setStarting(false)
    } catch (error) {
      if (!aliveRef.current || startId !== startIdRef.current) return
      setStarting(false)
      setStartError(sanitizeSecretMessage(error?.message || String(error || '')))
    } finally {
      if (startId === startIdRef.current) startingRef.current = false
    }
  }, [providerId, providerName, stopClient])

  const cancel = useCallback(async () => {
    startIdRef.current += 1
    startingRef.current = false
    setStarting(false)
    const client = clientRef.current
    if (client && !isOAuthFlowTerminal(client.getState())) {
      try {
        await client.cancel()
      } catch {
        // Cancellation is best-effort; still tear down local subscription.
      }
    }
    stopClient()
    setFlowState((current) => (isOAuthFlowTerminal(current)
      ? current
      : { ...current, status: 'cancelled', terminal: true, error: null, prompt: null, select: null, replyToken: null }))
  }, [stopClient])

  const reply = useCallback(async (payload) => {
    const client = clientRef.current
    if (!client) return null
    try {
      const result = await client.reply(payload)
      setFlowState(client.getState())
      return result
    } catch (error) {
      setFlowState(client.getState())
      throw error
    }
  }, [])

  useEffect(() => {
    aliveRef.current = true
    return () => {
      aliveRef.current = false
      startIdRef.current += 1
      startingRef.current = false
      stopClient({ cancelFlow: true })
    }
  }, [stopClient])

  useEffect(() => {
    const id = providerId || ''
    autoStartedRef.current = null
    connectedNotifiedRef.current = false
    startIdRef.current += 1
    startingRef.current = false
    setStarting(false)
    setStartError(null)
    setFlowState(createOAuthFlowState({ providerId: id }))
    stopClient({ cancelFlow: true })
  }, [providerId, stopClient])

  useEffect(() => {
    if (!autoStart || !providerId) return
    if (autoStartedRef.current === providerId) return
    autoStartedRef.current = providerId
    void start()
  }, [autoStart, providerId, start])

  useEffect(() => {
    if (flowState.status !== 'success' || connectedNotifiedRef.current) return
    connectedNotifiedRef.current = true
    connectedRef.current?.(flowState)
  }, [flowState])

  const terminal = isOAuthFlowTerminal(flowState)
  const active = starting || (!terminal && flowState.status !== 'idle')

  useEffect(() => {
    if (!active) return undefined
    const handler = (event) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      event.stopPropagation()
      void cancel()
    }
    window.addEventListener('keydown', handler, true)
    return () => window.removeEventListener('keydown', handler, true)
  }, [active, cancel])

  const phase = startError
    ? 'error'
    : starting
      ? 'connecting'
      : (flowState.status === 'idle' ? 'idle' : flowState.status)
  const errorMessage = startError || flowState.replyError || flowState.error || null

  return {
    state: flowState,
    phase,
    error: errorMessage,
    starting,
    active,
    start,
    cancel,
    reply,
    isTerminal: terminal,
    t,
  }
}

function CopyButton({ value, label, className = '' }) {
  const { t } = useI18n()
  const [copied, setCopied] = useState(false)
  const timerRef = useRef(null)
  useEffect(() => () => { if (timerRef.current) clearTimeout(timerRef.current) }, [])
  const handleCopy = async () => {
    const ok = await copyText(value)
    if (!ok) return
    setCopied(true)
    if (timerRef.current) clearTimeout(timerRef.current)
    timerRef.current = setTimeout(() => setCopied(false), 1800)
  }
  return (
    <button
      type="button"
      onClick={handleCopy}
      className={className || smallSecondaryBtnCls}
      aria-label={label || t('common.copy')}
    >
      {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
      <span>{copied ? t('common.copied') : (label || t('common.copy'))}</span>
    </button>
  )
}

/**
 * OAuth status/interaction panel shared by the add flow and provider detail.
 */
export function OAuthLoginPanel({
  providerId,
  providerName = '',
  autoStart = false,
  onConnected,
  showIdleStart = true,
  idleMessageKey = 'models.auth.oauthConnect',
  loginLabelKey = 'models.auth.loginWithOAuth',
  className = '',
}) {
  const { t } = useI18n()
  const login = useOAuthLogin({ providerId, providerName, autoStart, onConnected })
  const { phase, state, error, active, start, cancel, reply } = login
  const [inputValue, setInputValue] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const [submitError, setSubmitError] = useState(null)
  const inputRef = useRef(null)

  useEffect(() => {
    setInputValue('')
    setSubmitError(null)
  }, [providerId, state.status, state.prompt?.token, state.select?.token, state.authUrl])

  useEffect(() => {
    if (phase === 'auth' || phase === 'prompt') {
      const timer = setTimeout(() => inputRef.current?.focus(), 30)
      return () => clearTimeout(timer)
    }
    return undefined
  }, [phase, state.status])

  const submitReply = async (value) => {
    const token = state.prompt?.token || state.select?.token || state.replyToken
    const trimmed = String(value ?? '').trim()
    if (!token || !trimmed || submitting) return
    setSubmitting(true)
    setSubmitError(null)
    try {
      await reply({ token, value: trimmed })
      setInputValue('')
    } catch (err) {
      setSubmitError(sanitizeSecretMessage(err?.message || String(err || '')))
    } finally {
      setSubmitting(false)
    }
  }

  const ariaBusy = phase === 'connecting' || phase === 'progress' || submitting || undefined
  const oauthEntry = getProviderCatalogEntry(providerId)

  return (
    <div
      className={`space-y-3 ${className}`}
      data-oauth-panel={providerId}
      aria-busy={ariaBusy}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && active) {
          event.preventDefault()
          event.stopPropagation()
          void cancel()
        }
      }}
    >
      {phase === 'idle' && (
        <div className="space-y-2">
          {showIdleStart ? (
            <>
              <p className="text-[12px] text-muted-foreground">
                {t(idleMessageKey, { provider: providerName || providerId })}
              </p>
              <div className="flex flex-wrap items-center gap-2">
                <button type="button" onClick={() => void start()} className={softBtnCls}>
                  {t(loginLabelKey, { provider: providerName || providerId })}
                </button>
                {oauthEntry.docsUrl ? (
                  <a
                    href={oauthEntry.docsUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex min-h-9 max-sm:min-h-11 items-center gap-1 text-[11px] text-muted-foreground underline-offset-2 hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    {t('models.auth.docs')} <ExternalLink className="h-3 w-3" />
                  </a>
                ) : null}
              </div>
            </>
          ) : null}
        </div>
      )}

      {phase === 'connecting' && (
        <p className="flex items-center gap-2 text-[12px] text-muted-foreground" role="status" aria-live="polite">
          <Loader2 className="h-3.5 w-3.5 animate-spin" /> {t('models.auth.opening')}
        </p>
      )}

      {phase === 'auth' && (
        <div className="space-y-2" role="status" aria-live="polite">
          {state.instructions ? <p className="text-[12px] text-muted-foreground">{state.instructions}</p> : null}
          {state.authUrl ? (
            <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-surface-2 p-2">
              <a
                href={state.authUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="min-w-0 flex-1 truncate text-[12px] font-medium text-primary-text underline-offset-2 hover:underline"
              >
                {t('models.auth.openAuthorizationPage')}
              </a>
              <CopyButton value={state.authUrl} label={t('models.auth.copyLink')} />
            </div>
          ) : null}
          <label className="block">
            <span className="mb-1 block text-[11px] font-medium text-muted-foreground">
              {t('models.auth.pasteCallback')}
            </span>
            <div className="flex flex-col gap-2 sm:flex-row">
              <input
                ref={inputRef}
                className={`${inputCls} h-9 max-sm:min-h-11 min-w-0 flex-1 font-mono`}
                value={inputValue}
                onChange={(event) => setInputValue(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' && !event.nativeEvent?.isComposing && event.keyCode !== 229) {
                    event.preventDefault()
                    void submitReply(inputValue)
                  }
                }}
                placeholder={t('models.auth.callbackPlaceholder')}
                autoComplete="off"
                spellCheck={false}
              />
              <button
                type="button"
                onClick={() => void submitReply(inputValue)}
                disabled={!inputValue.trim() || submitting || !state.replyToken}
                className={softBtnCls}
              >
                {submitting ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
                {t('models.auth.submitCode')}
              </button>
            </div>
          </label>
        </div>
      )}

      {phase === 'device' && state.deviceCode && (
        <div className="space-y-2 rounded-lg border border-border bg-surface-2 p-3" role="status" aria-live="polite">
          <p className="text-[12px] text-muted-foreground">{t('models.auth.deviceCodeHint')}</p>
          <div className="flex flex-wrap items-center gap-2">
            <code className="rounded-md border border-border bg-background px-2 py-1 font-mono text-[14px] font-semibold tracking-wider text-foreground">
              {state.deviceCode.userCode}
            </code>
            <CopyButton value={state.deviceCode.userCode} label={t('models.auth.copyCode')} />
          </div>
          {state.deviceCode.verificationUri ? (
            <div className="flex flex-wrap items-center gap-2">
              <a
                href={state.deviceCode.verificationUri}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex items-center gap-1 text-[12px] text-primary-text underline-offset-2 hover:underline"
              >
                {state.deviceCode.verificationUri} <ExternalLink className="h-3 w-3" />
              </a>
              <CopyButton value={state.deviceCode.verificationUri} label={t('models.auth.copyLink')} />
            </div>
          ) : null}
          {state.deviceCode.expiresInSeconds ? (
            <p className="text-[11px] text-muted-foreground">
              {t('models.auth.deviceExpires', { minutes: Math.max(1, Math.ceil(state.deviceCode.expiresInSeconds / 60)) })}
            </p>
          ) : null}
        </div>
      )}

      {phase === 'prompt' && state.prompt && (
        <div className="space-y-2">
          <p className="text-[12px] text-muted-foreground" role="status" aria-live="polite">{state.prompt.message}</p>
          <div className="flex flex-col gap-2 sm:flex-row">
            <input
              ref={inputRef}
              className={`${inputCls} h-9 max-sm:min-h-11 min-w-0 flex-1`}
              value={inputValue}
              onChange={(event) => setInputValue(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && !event.nativeEvent?.isComposing && event.keyCode !== 229) {
                  event.preventDefault()
                  void submitReply(inputValue)
                }
              }}
              placeholder={state.prompt.placeholder || t('models.auth.valuePlaceholder')}
              autoComplete="off"
            />
            <button
              type="button"
              onClick={() => void submitReply(inputValue)}
              disabled={!inputValue.trim() || submitting || !state.prompt.token}
              className={softBtnCls}
            >
              {t('models.auth.submit')}
            </button>
          </div>
        </div>
      )}

      {phase === 'select' && state.select && (
        <div className="space-y-2">
          <p className="text-[12px] text-muted-foreground" role="status" aria-live="polite">{state.select.message}</p>
          <div className="flex flex-wrap gap-2">
            {state.select.options.map((option) => (
              <button
                key={option.value}
                type="button"
                disabled={submitting || !state.select.token}
                onClick={() => void submitReply(option.value)}
                className={subtleBtnCls}
              >
                {option.label}
              </button>
            ))}
          </div>
        </div>
      )}

      {phase === 'progress' && (
        <p className="flex items-center gap-2 text-[12px] text-muted-foreground" role="status" aria-live="polite">
          <Loader2 className="h-3.5 w-3.5 animate-spin" /> {state.progress || t('models.auth.waiting')}
        </p>
      )}

      {phase === 'success' && (
        <p className="flex items-center gap-2 rounded-lg border border-success/35 bg-success/10 px-3 py-2 text-[12px] text-success" role="status" aria-live="polite">
          <Check className="h-4 w-4 shrink-0" /> {t('models.auth.success')}
        </p>
      )}

      {phase === 'cancelled' && (
        <div className="space-y-2">
          <p className="text-[12px] text-muted-foreground" role="status" aria-live="polite">{t('models.auth.cancelled')}</p>
          <button type="button" onClick={() => void start()} className={softBtnCls}>
            <RefreshCw className="h-3.5 w-3.5" /> {t('models.auth.restart')}
          </button>
        </div>
      )}

      {(phase === 'timeout' || phase === 'disconnected') && (
        <div role="alert" className={`${alertErrorCls} space-y-2`}>
          <p>{phase === 'timeout' ? t('models.auth.timedOut') : t('models.auth.disconnected')}</p>
          <button type="button" onClick={() => void start()} className={softBtnCls}>
            <RefreshCw className="h-3.5 w-3.5" /> {t('models.auth.restart')}
          </button>
        </div>
      )}

      {phase === 'error' && (
        <div role="alert" className={`${alertErrorCls} space-y-2`}>
          <p className="flex items-start gap-1.5">
            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span className="min-w-0 break-words">{error || t('models.auth.failed')}</span>
          </p>
          <button type="button" onClick={() => void start()} className={softBtnCls}>
            <RefreshCw className="h-3.5 w-3.5" /> {t('models.auth.retry')}
          </button>
        </div>
      )}

      {submitError && phase !== 'error' ? (
        <p className={alertErrorCls} role="alert">{submitError}</p>
      ) : null}

      {state.replyError && phase !== 'error' && !submitError ? (
        <p className={alertErrorCls} role="alert">{state.replyError}</p>
      ) : null}

      {active || phase === 'success' || phase === 'cancelled' ? (
        <div className="flex flex-wrap items-center gap-2">
          {active ? (
            <button type="button" onClick={() => void cancel()} className={subtleBtnCls}>
              {t('common.cancel')}
            </button>
          ) : null}
        </div>
      ) : null}

      {phase === 'idle' && !showIdleStart ? (
        <p className="text-[12px] text-muted-foreground">{t(idleMessageKey, { provider: providerName || providerId })}</p>
      ) : null}
    </div>
  )
}

/** Add-flow OAuth step: automatically starts the flow and reuses the panel. */
export function OAuthConnectStep({ provider, onConnected }) {
  const { t } = useI18n()
  const providerId = provider?.id || ''
  const providerName = provider?.name || providerId
  return (
    <section className="mx-auto w-full max-w-2xl space-y-4" aria-label={t('models.auth.oauthTitle', { provider: providerName })}>
      <div className="flex items-center gap-3">
        <span className="grid h-10 w-10 shrink-0 place-items-center rounded-lg border border-border bg-surface-2">
          <ProviderIcon id={providerId} name={providerName} size={24} />
        </span>
        <div className="min-w-0">
          <h2 className="truncate text-[14px] font-semibold text-foreground">
            {t('models.auth.oauthTitle', { provider: providerName })}
          </h2>
          {provider?.oauthLabel ? (
            <p className="mt-0.5 text-[11px] text-muted-foreground">{provider.oauthLabel}</p>
          ) : null}
        </div>
      </div>
      <div className="rounded-xl border border-border bg-card p-4">
        <OAuthLoginPanel
          providerId={providerId}
          providerName={providerName}
          autoStart
          onConnected={onConnected}
          showIdleStart={false}
        />
      </div>
    </section>
  )
}

/** Add-flow API-key step built from the shared API-key field/save logic. */
export function ApiKeyConnectStep({ provider, onConnect }) {
  const { t } = useI18n()
  const [apiKey, setApiKey] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState(null)
  const inputRef = useRef(null)
  const providerId = provider?.id || ''
  const providerName = provider?.name || providerId
  const entry = getProviderCatalogEntry(providerId)
  const keyUrl = entry.keyUrl
  const modelCount = provider?.modelCount ?? provider?.models?.length ?? 0

  useEffect(() => {
    setApiKey('')
    setError(null)
    const timer = setTimeout(() => inputRef.current?.focus(), 30)
    return () => clearTimeout(timer)
  }, [providerId])

  const submit = async () => {
    const trimmed = apiKey.trim()
    if (!trimmed || submitting) return
    setSubmitting(true)
    setError(null)
    try {
      await onConnect(trimmed)
    } catch (err) {
      setError(sanitizeSecretMessage(err?.message || String(err || ''), [trimmed]))
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <section
      className="mx-auto w-full max-w-2xl space-y-4"
      aria-label={t('models.setup.authTitleApiKey', { provider: providerName })}
      aria-busy={submitting || undefined}
    >
      <div className="flex items-center gap-3">
        <span className="grid h-10 w-10 shrink-0 place-items-center rounded-lg border border-border bg-surface-2">
          <ProviderIcon id={providerId} name={providerName} size={24} />
        </span>
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-[14px] font-semibold text-foreground">
            {t('models.setup.authTitleApiKey', { provider: providerName })}
          </h2>
          {modelCount > 0 ? (
            <p className="mt-0.5 text-[11px] text-muted-foreground">
              {t('models.apiKeyEnableModels', { count: modelCount })}
            </p>
          ) : (
            <p className="mt-0.5 text-[11px] text-muted-foreground">{t('models.apiKeyHint')}</p>
          )}
        </div>
        {keyUrl ? (
          <a
            href={keyUrl}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex shrink-0 items-center gap-1 text-[11px] text-primary-text underline-offset-2 hover:underline"
          >
            {t('models.auth.getKey')} <ExternalLink className="h-3 w-3" />
          </a>
        ) : null}
      </div>
      <div className="space-y-3 rounded-xl border border-border bg-card p-4">
        <ApiKeyField
          value={apiKey}
          onChange={(value) => { setApiKey(value); if (error) setError(null) }}
          inputRef={inputRef}
          placeholder="sk-..."
          hint={t('models.setup.apiKeyConnectHint')}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.nativeEvent?.isComposing && event.keyCode !== 229) {
              event.preventDefault()
              void submit()
            }
          }}
        />
        {error ? <p className={alertErrorCls} role="alert">{error}</p> : null}
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => void submit()}
            disabled={!apiKey.trim() || submitting}
            className={softBtnCls}
          >
            {submitting ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
            {submitting ? t('models.setup.connecting') : t('models.setup.connect')}
          </button>
          <span className={alertInfoCls}>{t('models.setup.apiKeySafetyHint')}</span>
        </div>
      </div>
    </section>
  )
}

/** Compact auth-state summary used by provider detail screens. */
export function ProviderAuthSummary({ provider, authMethods }) {
  const { t } = useI18n()
  if (!provider) return null
  const authType = provider.auth_type || (provider.oauth_connected ? 'oauth' : provider.api_key_set ? 'api_key' : 'none')
  const supportsOAuth = Array.isArray(authMethods) && authMethods.includes('oauth')
  const oauthConnected = provider.oauth_connected === true
  const oauthStatus = provider.oauth_status || (oauthConnected ? 'connected' : 'disconnected')
  const apiKeySet = provider.api_key_set === true
  const authLabel = authType === 'oauth'
    ? t('models.auth.methodOAuth')
    : authType === 'api_key'
      ? t('models.auth.methodApiKey')
      : t('models.auth.methodNone')
  const oauthStateLabel = oauthConnected
    ? t('models.auth.oauthConnected')
    : oauthStatus === 'error' || oauthStatus === 'expired'
      ? t('models.auth.oauthReauth')
      : t('models.auth.oauthNotConnected')
  return (
    <div className="rounded-lg border border-border bg-surface-2/60 px-3 py-2.5 text-[12px]">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium text-foreground">{t('models.auth.currentAuth')}</span>
        <span className="rounded-md border border-border bg-background px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
          {authLabel}
        </span>
        {authType === 'oauth' || supportsOAuth ? (
          <span className={`rounded-md border px-1.5 py-0.5 text-[10px] font-medium ${
            oauthConnected
              ? 'border-success/35 bg-success/10 text-success'
              : oauthStatus === 'error' || oauthStatus === 'expired'
                ? 'border-destructive/35 bg-destructive/10 text-destructive'
                : 'border-border bg-background text-muted-foreground'
          }`}>
            {oauthStateLabel}
          </span>
        ) : null}
        {apiKeySet ? <Check className="h-3.5 w-3.5 text-success" aria-hidden="true" /> : null}
      </div>
      {authType === 'oauth' || oauthConnected ? (
        <p className="mt-1 text-[11px] text-muted-foreground">
          {provider.oauth_label
            ? t('models.auth.accountLabel', { label: provider.oauth_label })
            : t('models.auth.oauthNoAccountLabel')}
        </p>
      ) : null}
      {apiKeySet ? (
        <p className="mt-1 text-[11px] text-muted-foreground">
          {t('models.auth.apiKeyHint', { hint: provider.api_key_hint || '••••' })}
        </p>
      ) : null}
    </div>
  )
}
