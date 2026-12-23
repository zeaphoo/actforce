import { useCallback, useEffect, useMemo, useState } from 'react'
import { Check, ChevronLeft, Loader2, Settings2 } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import {
  batchUpdateModels,
  deleteProvider,
  notifyModelCatalogChanged,
  testProvider,
  updateProvider,
} from '../../lib/llm'
import { ConfirmDialog } from '../ConfirmDialog'
import { AddModelsModal } from './AddModelsModal'
import { ProviderDetail } from './ProviderDetail'
import {
  emptyProvider,
  normalizedUrl,
  parseJson,
  providerToForm,
  rowsToHeaders,
} from './helpers'
import { primaryBtnCls, secondaryBtnCls, subtleBtnCls } from './ui'

export function ModelProviderDetailScreen({
  provider,
  providers = [],
  presets = [],
  onReload,
  onBack,
  onOpenAdvanced,
  onAuthChanged,
  onOAuthConnected,
  onError,
  onSuccess,
}) {
  const { t } = useI18n()
  const [providerForm, setProviderForm] = useState(() => (provider ? providerToForm(provider) : emptyProvider))
  const [providerBaseline, setProviderBaseline] = useState(() => JSON.stringify(provider ? providerToForm(provider) : emptyProvider))
  const [apiKeyClear, setApiKeyClear] = useState(false)
  const [saving, setSaving] = useState(false)
  const [formError, setFormError] = useState('')
  const [testState, setTestState] = useState({ phase: 'idle', message: '' })
  const [addModels, setAddModels] = useState(null)
  const [confirm, setConfirm] = useState(null)

  useEffect(() => {
    if (!provider) return
    setProviderForm(providerToForm(provider))
    setProviderBaseline(JSON.stringify(providerToForm(provider)))
    setApiKeyClear(false)
    setFormError('')
  }, [provider?.id])

  const preset = useMemo(() => {
    if (!provider) return null
    const url = normalizedUrl(provider.base_url)
    return presets.find((item) => item.id === provider.id)
      || presets.find((item) => normalizedUrl(item.base_url) === url)
      || presets.find((item) => (item.name || '').toLowerCase() === (provider.name || '').toLowerCase())
      || null
  }, [presets, provider])

  const dirty = provider
    ? JSON.stringify(providerForm) !== providerBaseline || apiKeyClear
    : false

  const setField = (key, value) => {
    setProviderForm((prev) => ({ ...prev, [key]: value }))
    setFormError('')
  }

  const refresh = useCallback(async () => {
    const list = await onReload?.()
    return Array.isArray(list) ? list : []
  }, [onReload])

  const discardChanges = () => {
    if (!provider) return
    const form = providerToForm(provider)
    setProviderForm(form)
    setProviderBaseline(JSON.stringify(form))
    setApiKeyClear(false)
    setFormError('')
  }

  const guardDirty = (action) => {
    if (!dirty) {
      action()
      return
    }
    setConfirm({
      title: t('models.unsavedTitle'),
      message: t('models.unsavedDiscardConfirm'),
      confirmText: t('models.discardChanges'),
      cancelText: t('common.cancel'),
      variant: 'warning',
      onConfirm: () => action(),
    })
  }

  const requestBack = () => {
    guardDirty(() => onBack?.())
  }

  const saveProvider = async () => {
    if (!provider) return
    setSaving(true)
    setFormError('')
    try {
      const payload = {
        name: providerForm.name.trim(),
        api: providerForm.api,
        base_url: providerForm.base_url.trim(),
        headers: rowsToHeaders(providerForm.headers),
        compat: parseJson(providerForm.compat, 'Compat'),
        is_enabled: providerForm.is_enabled,
      }
      if (providerForm.api_key) payload.api_key = providerForm.api_key
      if (apiKeyClear) payload.api_key = ''
      const saved = await updateProvider(provider.id, payload)
      const list = await refresh()
      notifyModelCatalogChanged()
      const fresh = list.find((item) => item.id === provider.id) || saved
      const form = providerToForm(fresh)
      setProviderForm(form)
      setProviderBaseline(JSON.stringify(form))
      setApiKeyClear(false)
      onSuccess?.(t('models.providerSaved'))
    } catch (error) {
      setFormError(error?.message || t('models.saveFailed'))
      onError?.(error?.message || t('models.saveFailed'))
    } finally {
      setSaving(false)
    }
  }

  const runTest = async () => {
    if (!provider) return
    setTestState({ phase: 'running', message: t('models.testing') })
    try {
      const result = await testProvider(provider.id)
      if (result.ok) {
        const parts = [
          t('models.testSuccess'),
          result.status ? `HTTP ${result.status}` : null,
          result.latency_ms != null ? `${result.latency_ms}ms` : null,
          result.model_count != null ? t('models.modelCountShort', { count: result.model_count }) : null,
        ].filter(Boolean)
        setTestState({ phase: 'success', message: parts.join(' · ') })
      } else {
        const parts = [t('models.testFailed'), result.status ? `HTTP ${result.status}` : null, result.error].filter(Boolean)
        setTestState({ phase: 'error', message: parts.join(' · ') })
      }
    } catch (error) {
      setTestState({ phase: 'error', message: error?.message || t('models.testFailed') })
    }
  }

  const setBatchEnabled = async (enabled) => {
    if (!provider) return
    try {
      await batchUpdateModels({ provider_id: provider.id, is_enabled: enabled })
      await refresh()
      notifyModelCatalogChanged()
      onSuccess?.(t('models.batchUpdated', { count: provider.models?.length || 0 }))
    } catch (error) {
      onError?.(error.message)
    }
  }

  const requestDelete = () => {
    if (!provider) return
    const target = provider
    setConfirm({
      title: t('common.delete'),
      message: t('models.deleteMessage', { name: target.name }),
      confirmText: t('common.delete'),
      cancelText: t('common.cancel'),
      onConfirm: async () => {
        try {
          await deleteProvider(target.id)
          await refresh()
          notifyModelCatalogChanged()
          onSuccess?.(t('models.deleted'))
          onBack?.()
        } catch (error) {
          onError?.(error.message)
        }
      },
    })
  }

  const handleModelsImported = async (count) => {
    setAddModels(null)
    await refresh()
    notifyModelCatalogChanged()
    onSuccess?.(t('models.imported', { count }))
  }

  if (!provider) {
    return (
      <div className="space-y-3">
        <button type="button" onClick={onBack} className={subtleBtnCls}>
          <ChevronLeft className="h-3.5 w-3.5" /> {t('models.overview.backToOverview')}
        </button>
        <p className="text-[12px] text-muted-foreground">{t('models.empty')}</p>
      </div>
    )
  }

  return (
    <div
      className="space-y-4"
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || event.defaultPrevented || confirm || addModels) return
        event.preventDefault()
        requestBack()
      }}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <button type="button" onClick={requestBack} className={subtleBtnCls}>
          <ChevronLeft className="h-3.5 w-3.5" /> {t('models.overview.backToOverview')}
        </button>
        <button type="button" onClick={() => onOpenAdvanced?.(provider.id)} className={subtleBtnCls}>
          <Settings2 className="h-3.5 w-3.5" /> {t('models.overview.advancedEdit')}
        </button>
      </div>

      <ProviderDetail
        existing
        provider={provider}
        form={providerForm}
        setField={setField}
        preset={preset}
        matchedPreset={preset}
        apiKeyClear={apiKeyClear}
        onRequestClearKey={() => {
          setApiKeyClear(true)
          setField('api_key', '')
        }}
        onCancelClearKey={() => setApiKeyClear(false)}
        testState={testState}
        onTest={runTest}
        onOpenAddModels={(tab) => setAddModels({ tab })}
        onBatchEnabled={setBatchEnabled}
        onDelete={requestDelete}
        onBack={requestBack}
        onAuthChanged={onAuthChanged}
        onOAuthConnected={onOAuthConnected}
      />

      {dirty ? (
        <div className="sticky bottom-0 z-10 flex flex-wrap items-center justify-between gap-2 border-t border-border bg-card/95 py-3 backdrop-blur">
          <div className={`min-w-0 flex-1 truncate text-[11px] ${formError ? 'text-destructive' : 'text-muted-foreground'}`}>
            {formError || t('models.unsavedChanges')}
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <button type="button" onClick={discardChanges} disabled={saving} className={secondaryBtnCls}>
              {t('models.discardChanges')}
            </button>
            <button type="button" onClick={() => void saveProvider()} disabled={saving} className={primaryBtnCls}>
              {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Check className="h-3.5 w-3.5" />}
              {saving ? t('common.saving') : t('models.saveChanges')}
            </button>
          </div>
        </div>
      ) : null}

      <AddModelsModal
        open={Boolean(addModels)}
        provider={provider}
        presets={presets}
        initialTab={addModels?.tab || 'catalog'}
        onClose={() => setAddModels(null)}
        onImported={handleModelsImported}
        onError={(message) => onError?.(message)}
      />

      <ConfirmDialog
        isOpen={Boolean(confirm)}
        onClose={() => setConfirm(null)}
        onConfirm={() => { confirm?.onConfirm?.() }}
        title={confirm?.title}
        message={confirm?.message}
        confirmText={confirm?.confirmText}
        cancelText={confirm?.cancelText}
        variant={confirm?.variant || 'destructive'}
      />
    </div>
  )
}
