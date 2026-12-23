import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { AlertCircle, Check, Copy, ExternalLink, Loader2, RefreshCw } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { discoverProvider, probeLocalProviders } from '../../lib/llm'
import { runModelSetup } from '../../lib/models/model-setup'
import {
  buildLocalConnectRequest,
  buildManualLocalConnectRequest,
  findProviderByBaseUrl,
  localPresetForKind,
  localStartHintPresets,
  parseLocalProbeResponse,
  probeSampleModels,
  validateLocalAddress,
} from '../../lib/models/local-providers'
import { ProviderIcon } from '../ProviderIcon'
import { ApiKeyField, } from './ModelAuthPanels'
import {
  Field,
  alertErrorCls,
  alertInfoCls,
  alertWarningCls,
  cardCls,
  chipCls,
  inputCls,
  softBtnCls,
  subtleBtnCls,
} from './ui'

function isAbortError(error) {
  return Boolean(error && (error.name === 'AbortError' || error.aborted || error.code === 'aborted'))
}

function LocalStartHints() {
  const { t } = useI18n()
  const [copiedKind, setCopiedKind] = useState(null)
  const timerRef = useRef(null)
  useEffect(() => () => { if (timerRef.current) clearTimeout(timerRef.current) }, [])
  const copy = async (kind, command) => {
    try {
      await navigator.clipboard?.writeText(command)
      setCopiedKind(kind)
      if (timerRef.current) clearTimeout(timerRef.current)
      timerRef.current = setTimeout(() => setCopiedKind(null), 1800)
    } catch {
      // Commands stay visible/selectable when clipboard access is denied.
    }
  }
  return (
    <section className="space-y-2" aria-labelledby="models-local-hints-title">
      <h3 id="models-local-hints-title" className="text-[12px] font-semibold text-foreground">
        {t('models.setup.local.startHints')}
      </h3>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-2 max-sm:grid-cols-1">
        {localStartHintPresets().map((preset) => {
          const command = preset.commands[0] || ''
          const kindName = t(preset.nameKey)
          return (
            <article key={preset.kind} className={`${cardCls} space-y-2`} data-local-kind={preset.kind}>
              <h4 className="text-[12px] font-medium text-foreground">{kindName}</h4>
              {command ? (
                <div className="flex items-center gap-1.5">
                  <code className="min-w-0 flex-1 overflow-x-auto rounded-md border border-border bg-surface-2 px-2 py-1 font-mono text-[10px] text-foreground">
                    {command}
                  </code>
                  <button
                    type="button"
                    onClick={() => void copy(preset.kind, command)}
                    className="inline-flex min-h-8 max-sm:min-h-11 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2 text-[10px] text-muted-foreground hover:bg-surface-2 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    aria-label={`${t('models.setup.local.copyCommand')} ${kindName}`}
                  >
                    {copiedKind === preset.kind ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
                    {copiedKind === preset.kind ? t('models.setup.local.copied') : t('models.setup.local.copyCommand')}
                  </button>
                </div>
              ) : null}
              {preset.docsUrl ? (
                <a
                  href={preset.docsUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex min-h-9 max-sm:min-h-11 items-center gap-1 text-[11px] text-muted-foreground underline-offset-2 hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {t('models.setup.local.docs')} <ExternalLink className="h-3 w-3" />
                </a>
              ) : null}
            </article>
          )
        })}
      </div>
      <p className="text-[11px] text-muted-foreground">{t('models.setup.local.noAutoInstall')}</p>
    </section>
  )
}

function LocalCandidateCard({ candidate, existingProvider, busy, disabled, onConnect, onManage }) {
  const { t } = useI18n()
  const preset = localPresetForKind(candidate.kind)
  const name = candidate.name.trim() || t(preset.nameKey)
  const sample = candidate.models.filter(Boolean).slice(0, 5)
  const connected = Boolean(existingProvider)
  return (
    <article
      className={`${cardCls} flex min-w-0 flex-col gap-2.5`}
      data-local-kind={candidate.kind}
      data-local-state={connected ? 'connected' : 'discovered'}
      data-base-url={candidate.baseUrl}
    >
      <div className="flex min-w-0 items-start gap-2.5">
        <span className="grid h-10 w-10 shrink-0 place-items-center rounded-lg border border-border bg-surface-2 text-[13px] font-semibold text-muted-foreground">
          {name.slice(0, 1).toUpperCase()}
        </span>
        <div className="min-w-0 flex-1">
          <h3 className="truncate text-[13px] font-semibold text-foreground">{name}</h3>
          <p className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">{candidate.baseUrl}</p>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-1.5">
        <span className={chipCls}>
          {candidate.modelCount === 1
            ? t('models.overview.modelsCount', { enabled: 1, total: 1 })
            : t('models.setup.local.modelCount', { count: candidate.modelCount })}
        </span>
        {connected ? (
          <span className="inline-flex items-center gap-1 rounded-md border border-success/35 bg-success/10 px-1.5 py-0.5 text-[10px] font-medium text-success">
            <Check className="h-3 w-3" /> {t('models.setup.local.connectedBadge')}
          </span>
        ) : null}
      </div>
      {sample.length > 0 ? (
        <p className="truncate text-[11px] text-muted-foreground" title={sample.join(', ')}>
          {t('models.setup.local.sampleModels', { models: sample.join(', ') })}
        </p>
      ) : null}
      <div className="mt-auto flex justify-end">
        {connected ? (
          <button type="button" onClick={() => onManage?.(existingProvider.id)} className={subtleBtnCls}>
            {t('models.setup.connectedManage')}
          </button>
        ) : (
          <button
            type="button"
            onClick={() => onConnect?.(candidate)}
            disabled={disabled || busy}
            aria-busy={busy || undefined}
            className={softBtnCls}
          >
            {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
            {busy ? t('models.setup.local.connecting') : t('models.setup.connect')}
          </button>
        )}
      </div>
    </article>
  )
}

export function ModelLocalProviders({
  existingProviders = [],
  query = '',
  onConnected,
  onManageProvider,
  onOpenAdvanced,
  onError,
}) {
  const { t } = useI18n()
  const [probe, setProbe] = useState({ phase: 'probing', response: null })
  const [manualUrl, setManualUrl] = useState('')
  const [manualApiKey, setManualApiKey] = useState('')
  const [manualAck, setManualAck] = useState(false)
  const [manualFieldError, setManualFieldError] = useState(null)
  const [connectBusy, setConnectBusy] = useState(null)
  const [connectError, setConnectError] = useState(null)
  const aliveRef = useRef(true)
  const probeControllerRef = useRef(null)
  const probeRequestRef = useRef(0)
  const connectControllerRef = useRef(null)
  const connectBusyRef = useRef(false)

  const runProbe = useCallback(() => {
    probeControllerRef.current?.abort()
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null
    probeControllerRef.current = controller
    const requestId = ++probeRequestRef.current
    setProbe({ phase: 'probing', response: null })
    setConnectError(null)
    void probeLocalProviders({
      ...(controller ? { signal: controller.signal } : {}),
      timeoutMs: 8_000,
    })
      .then((response) => {
        if (!aliveRef.current || controller?.signal.aborted || requestId !== probeRequestRef.current) return
        setProbe({ phase: 'done', response: parseLocalProbeResponse(response) })
      })
      .catch((error) => {
        if (!aliveRef.current || controller?.signal.aborted || requestId !== probeRequestRef.current) return
        if (isAbortError(error)) return
        setProbe({ phase: 'error', response: null })
      })
  }, [])

  useEffect(() => {
    aliveRef.current = true
    runProbe()
    return () => {
      aliveRef.current = false
      probeRequestRef.current += 1
      probeControllerRef.current?.abort()
      connectControllerRef.current?.abort()
      connectBusyRef.current = false
    }
  }, [runProbe])

  const manualAnalysis = useMemo(() => validateLocalAddress(manualUrl), [manualUrl])
  const manualHasWarnings = manualAnalysis.ok && (manualAnalysis.remote || manualAnalysis.plainHttp)

  const beginConnect = (key) => {
    if (connectBusyRef.current) return null
    connectBusyRef.current = true
    connectControllerRef.current?.abort()
    const controller = typeof AbortController !== 'undefined' ? new AbortController() : null
    connectControllerRef.current = controller
    setConnectBusy(key)
    setConnectError(null)
    return controller
  }

  const endConnect = (controller, key) => {
    if (connectControllerRef.current === controller) connectControllerRef.current = null
    if (!controller?.signal.aborted) {
      connectBusyRef.current = false
      if (aliveRef.current) setConnectBusy((current) => (current === key ? null : current))
    }
  }

  const handleConnectCandidate = async (candidate) => {
    const existing = findProviderByBaseUrl(existingProviders, candidate.baseUrl)
    if (existing) {
      onManageProvider?.(existing.id)
      return
    }
    const key = `candidate:${candidate.kind}:${candidate.baseUrl}`
    const controller = beginConnect(key)
    if (!controller && connectBusyRef.current) return
    const preset = localPresetForKind(candidate.kind)
    const providerName = candidate.name.trim() || t(preset.nameKey)
    try {
      let models = probeSampleModels(candidate)
      try {
        const discovered = await discoverProvider({
          providerName,
          baseUrl: candidate.baseUrl,
          api: 'openai-completions',
          ...(controller ? { signal: controller.signal } : {}),
          timeoutMs: 10_000,
        })
        if (Array.isArray(discovered?.models) && discovered.models.length > 0) {
          models = discovered.models
        }
      } catch (error) {
        if (isAbortError(error)) throw error
        // Probe already confirmed the runtime; keep sample model names.
      }
      const request = buildLocalConnectRequest({
        kind: candidate.kind,
        name: providerName,
        baseUrl: candidate.baseUrl,
        models,
        existingProviders,
      })
      if (!request) throw new Error(t('models.setup.local.manualUrlInvalid'))
      const summary = await runModelSetup({
        payload: request,
        ...(controller ? { signal: controller.signal } : {}),
        timeoutMs: 20_000,
      })
      if (!aliveRef.current || controller?.signal.aborted) return
      endConnect(controller, key)
      onConnected?.(summary)
    } catch (error) {
      if (!aliveRef.current || controller?.signal.aborted || isAbortError(error)) return
      const message = error?.message || t('models.setup.local.connectFailed')
      setConnectError(message)
      onError?.(message)
    } finally {
      endConnect(controller, key)
    }
  }

  const handleManualConnect = async (event) => {
    event.preventDefault()
    const analysis = validateLocalAddress(manualUrl)
    if (!analysis.ok) {
      setManualFieldError(
        analysis.reason === 'empty'
          ? 'models.setup.local.manualUrlRequired'
          : 'models.setup.local.manualUrlInvalid',
      )
      return
    }
    if ((analysis.remote || analysis.plainHttp) && !manualAck) return
    setManualFieldError(null)
    const controller = beginConnect('manual')
    if (!controller && connectBusyRef.current) return
    try {
      let models = []
      try {
        const discovered = await discoverProvider({
          providerName: t('models.setup.local.presetOpenAiCompatible'),
          baseUrl: analysis.normalized,
          api: 'openai-completions',
          apiKey: manualApiKey || undefined,
          ...(controller ? { signal: controller.signal } : {}),
          timeoutMs: 10_000,
        })
        if (Array.isArray(discovered?.models)) models = discovered.models
      } catch (error) {
        if (isAbortError(error)) throw error
        // The address can still be saved; the connect flow retries discovery.
        models = []
      }
      const request = buildManualLocalConnectRequest({
        baseUrl: analysis.normalized,
        apiKey: manualApiKey,
        models,
        existingProviders,
      })
      if (!request) {
        setManualFieldError('models.setup.local.manualUrlInvalid')
        return
      }
      const summary = await runModelSetup({
        payload: request,
        secrets: manualApiKey ? [manualApiKey] : [],
        ...(controller ? { signal: controller.signal } : {}),
        timeoutMs: 20_000,
      })
      if (!aliveRef.current || controller?.signal.aborted) return
      endConnect(controller, 'manual')
      onConnected?.(summary)
    } catch (error) {
      if (!aliveRef.current || controller?.signal.aborted || isAbortError(error)) return
      const message = error?.message || t('models.setup.local.connectFailed')
      setConnectError(message)
      onError?.(message)
    } finally {
      endConnect(controller, 'manual')
    }
  }

  const candidates = probe.phase === 'done' ? (probe.response?.candidates || []) : []
  const connectedCount = candidates.filter((candidate) => (
    Boolean(findProviderByBaseUrl(existingProviders, candidate.baseUrl))
  )).length
  const isProbing = probe.phase === 'probing'
  const anyBusy = connectBusy !== null

  return (
    <section
      className="space-y-4"
      aria-label={t('models.setup.localPlaceholderTitle')}
      aria-busy={isProbing || anyBusy || undefined}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <h3 className="text-[13px] font-semibold text-foreground">{t('models.setup.localPlaceholderTitle')}</h3>
          <p className="mt-0.5 text-[11px] text-muted-foreground">
            {probe.phase === 'done' && candidates.length > 0
              ? t('models.setup.local.probeSummary', { found: candidates.length, connected: connectedCount })
              : t('models.setup.local.probeHint')}
          </p>
        </div>
        <button type="button" onClick={runProbe} disabled={isProbing} className={subtleBtnCls} aria-busy={isProbing || undefined}>
          {isProbing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
          {t('models.setup.local.recheck')}
        </button>
      </div>

      {isProbing ? (
        <div className="flex items-center gap-2 rounded-lg border border-border bg-surface-2 px-3 py-3 text-[12px] text-muted-foreground" role="status" aria-live="polite">
          <Loader2 className="h-4 w-4 animate-spin" /> {t('models.setup.local.probing')}
        </div>
      ) : null}

      {probe.phase === 'error' ? (
        <div className={`${alertErrorCls} space-y-2`} role="alert">
          <p className="flex items-start gap-1.5">
            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span>{t('models.setup.local.probeFailed')}</span>
          </p>
          <button type="button" onClick={runProbe} className={softBtnCls}>
            <RefreshCw className="h-3.5 w-3.5" /> {t('models.setup.local.recheck')}
          </button>
        </div>
      ) : null}

      {probe.phase === 'done' && candidates.length === 0 ? (
        <div className="space-y-3">
          <div className="rounded-lg border border-border bg-surface-2 px-3 py-3" role="status" aria-live="polite">
            <h4 className="text-[12px] font-semibold text-foreground">{t('models.setup.local.notFoundTitle')}</h4>
            <p className="mt-1 text-[11px] text-muted-foreground">{t('models.setup.local.notFoundBody')}</p>
          </div>
          <LocalStartHints />
        </div>
      ) : null}

      {probe.phase === 'done' && candidates.length > 0 ? (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3 max-sm:grid-cols-1">
          {candidates.map((candidate) => {
            const existing = findProviderByBaseUrl(existingProviders, candidate.baseUrl)
            const key = `candidate:${candidate.kind}:${candidate.baseUrl}`
            return (
              <LocalCandidateCard
                key={key}
                candidate={candidate}
                existingProvider={existing}
                busy={connectBusy === key}
                disabled={anyBusy}
                onConnect={(entry) => void handleConnectCandidate(entry)}
                onManage={onManageProvider}
              />
            )
          })}
        </div>
      ) : null}

      {connectError ? (
        <div role="alert" aria-live="assertive" className={alertErrorCls}>
          <p className="break-words">{connectError}</p>
        </div>
      ) : null}

      <section className={`${cardCls} space-y-3`} aria-labelledby="models-local-manual-title">
        <div>
          <h3 id="models-local-manual-title" className="text-[13px] font-semibold text-foreground">
            {t('models.setup.local.manualTitle')}
          </h3>
          <p className="mt-0.5 text-[11px] text-muted-foreground">{t('models.setup.local.manualHint')}</p>
        </div>
        <form className="space-y-3" onSubmit={(event) => void handleManualConnect(event)} noValidate>
          <Field label={t('models.setup.local.manualUrlLabel')}>
            <input
              id="models-local-manual-url"
              className={`${inputCls} h-9 max-sm:min-h-11 font-mono`}
              type="url"
              inputMode="url"
              value={manualUrl}
              onChange={(event) => {
                setManualUrl(event.target.value)
                if (manualFieldError) setManualFieldError(null)
              }}
              placeholder="http://127.0.0.1:11434/v1"
              aria-invalid={manualFieldError ? true : undefined}
              aria-describedby={manualFieldError ? 'models-local-manual-url-error' : undefined}
              autoComplete="off"
              spellCheck={false}
            />
          </Field>
          {manualFieldError ? (
            <p id="models-local-manual-url-error" className="text-[11px] text-destructive" role="alert">
              {t(manualFieldError)}
            </p>
          ) : null}
          {manualAnalysis.ok && manualAnalysis.remote ? (
            <div className={`${alertInfoCls} flex flex-wrap items-center gap-2`} role="status">
              <span className={chipCls}>{t('models.setup.local.remoteBadge')}</span>
              <span>{t('models.setup.local.manualRemote')}</span>
            </div>
          ) : null}
          {manualAnalysis.ok && manualAnalysis.plainHttp ? (
            <div className={alertWarningCls} role="status">
              {t('models.setup.local.manualHttpWarning')}
            </div>
          ) : null}
          {manualHasWarnings ? (
            <label className="flex items-start gap-2 text-[11px] text-muted-foreground">
              <input
                type="checkbox"
                className="mt-0.5"
                checked={manualAck}
                onChange={(event) => setManualAck(event.target.checked)}
              />
              <span>{t('models.setup.local.manualAcknowledge')}</span>
            </label>
          ) : null}
          <div>
            <ApiKeyField
              value={manualApiKey}
              onChange={setManualApiKey}
              placeholder={t('models.setup.custom.apiKeyPlaceholder')}
              hint={t('models.setup.local.manualApiKeyHint')}
            />
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="submit"
              disabled={anyBusy || (manualHasWarnings && !manualAck) || !manualUrl.trim()}
              aria-busy={connectBusy === 'manual' || undefined}
              className={softBtnCls}
            >
              {connectBusy === 'manual' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
              {connectBusy === 'manual'
                ? t('models.setup.local.connecting')
                : manualHasWarnings
                  ? t('models.setup.local.manualContinue')
                  : t('models.setup.local.manualConnect')}
            </button>
            {onOpenAdvanced ? (
              <button type="button" onClick={onOpenAdvanced} className={subtleBtnCls}>
                {t('models.setup.openAdvanced')}
              </button>
            ) : null}
          </div>
        </form>
      </section>
    </section>
  )
}
