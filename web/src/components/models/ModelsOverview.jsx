import { AlertCircle, Plus, Settings2 } from 'lucide-react'
import { useI18n } from '../../lib/i18n'
import { ProviderIcon } from '../ProviderIcon'
import { ModelRegionSelect } from './ModelRegionSelect'
import {
  alertErrorCls,
  cardCls,
  chipCls,
  skeletonCls,
  softBtnCls,
  subtleBtnCls,
} from './ui'

const ACCESS_TYPE_KEYS = {
  subscription: 'models.overview.typeSubscription',
  apiKey: 'models.overview.typeApiKey',
  local: 'models.overview.typeLocal',
  custom: 'models.overview.typeCustom',
}

const AUTH_METHOD_KEYS = {
  oauth: 'models.auth.methodOAuth',
  apiKey: 'models.auth.methodApiKey',
  none: 'models.auth.methodNone',
}

function statusToneClass(service) {
  if (service.status === 'reauth') return 'border-destructive/35 bg-destructive/10 text-destructive'
  if (service.status === 'disabled') return 'border-border bg-surface-2 text-muted-foreground'
  return 'border-success/35 bg-success/10 text-success'
}

function OverviewCard({ service, onManage }) {
  const { t } = useI18n()
  const statusLabel = t(service.statusLabelKey || 'models.overview.statusAvailable')
  return (
    <article className={`${cardCls} flex min-w-0 flex-col gap-3`} data-provider-id={service.id}>
      <div className="flex min-w-0 items-start gap-2.5">
        <span className="grid h-10 w-10 shrink-0 place-items-center rounded-lg border border-border bg-surface-2">
          <ProviderIcon id={service.id} name={service.name} size={24} />
        </span>
        <div className="min-w-0 flex-1">
          <h3 className="truncate text-[13px] font-semibold text-foreground">{service.name}</h3>
          <div className="mt-1 flex flex-wrap items-center gap-1.5">
            <span className={chipCls}>{t(ACCESS_TYPE_KEYS[service.accessType] || 'models.overview.typeCustom')}</span>
            <span className={chipCls}>{t(AUTH_METHOD_KEYS[service.authMethod] || 'models.auth.methodNone')}</span>
            <span className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[10px] font-medium leading-none ${statusToneClass(service)}`}>
              <span aria-hidden="true" className="h-1.5 w-1.5 rounded-full bg-current" />
              {statusLabel}
            </span>
          </div>
        </div>
      </div>

      <div className="flex items-center justify-between gap-2 text-[11px] text-muted-foreground">
        <span>{t('models.overview.modelsCount', { enabled: service.enabledCount, total: service.totalCount })}</span>
        {service.statusReason === 'no-models' ? (
          <span>{t('models.overview.noModels')}</span>
        ) : null}
      </div>

      {service.isDefault ? (
        <div className="w-full rounded-lg border border-border bg-surface-2/70 px-2.5 py-1.5 text-[11px] text-foreground">
          <span className="text-muted-foreground">{t('models.overview.defaultLabel')}</span>{' '}
          <span className="break-all font-mono text-[11px]">
            {service.defaultModelId || t('models.overview.defaultBadge')}
          </span>
        </div>
      ) : null}

      <div className="mt-auto flex items-center justify-end">
        <button type="button" onClick={() => onManage?.(service.id)} className={softBtnCls}>
          {t('models.overview.manage')}
        </button>
      </div>
    </article>
  )
}

function OverviewSkeleton() {
  return (
    <div className="grid grid-cols-[repeat(auto-fill,minmax(210px,1fr))] gap-3 max-sm:grid-cols-1" aria-hidden="true">
      {[0, 1, 2, 3].map((index) => (
        <div key={index} className={`${skeletonCls} space-y-3 p-3`}>
          <div className="flex items-center gap-2.5">
            <span className="h-10 w-10 rounded-lg bg-background" />
            <span className="h-3 w-1/2 rounded bg-background" />
          </div>
          <span className="block h-3 w-2/3 rounded bg-background" />
          <span className="block h-9 w-full rounded-lg bg-background" />
        </div>
      ))}
    </div>
  )
}

export function ModelsOverview({
  overview,
  loading,
  loadError,
  regionPreference,
  onRegionPreferenceChange,
  onAddService,
  onOpenAdvanced,
  onManageProvider,
  addButtonRef,
  advancedButtonRef,
  emptyAdd,
}) {
  const { t } = useI18n()
  const isEmpty = Boolean(overview?.isEmpty)

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <h2 className="text-[14px] font-semibold text-foreground">{t('models.overview.heading')}</h2>
          <button
            ref={advancedButtonRef}
            type="button"
            onClick={onOpenAdvanced}
            className={subtleBtnCls}
          >
            <Settings2 className="h-3.5 w-3.5" />
            {t('models.overview.advancedEdit')}
          </button>
        </div>
        {!isEmpty ? (
          <div className="flex flex-wrap items-center gap-2">
            <ModelRegionSelect value={regionPreference} onChange={onRegionPreferenceChange} />
            <button ref={addButtonRef} type="button" onClick={onAddService} className={softBtnCls}>
              <Plus className="h-3.5 w-3.5" />
              {t('models.overview.addService')}
            </button>
          </div>
        ) : null}
      </div>

      {loadError ? (
        <div role="alert" className={`${alertErrorCls} flex items-start gap-2`}>
          <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span className="min-w-0 break-words">{t('models.overview.loadError', { error: loadError })}</span>
        </div>
      ) : null}

      {loading ? (
        <div role="status" aria-live="polite" className="space-y-2">
          <span className="text-[12px] text-muted-foreground">{t('common.loading')}</span>
          <OverviewSkeleton />
        </div>
      ) : isEmpty ? (
        <div className="min-w-0">{emptyAdd}</div>
      ) : (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(210px,1fr))] gap-3 max-sm:grid-cols-1">
          {(overview?.services || []).map((service) => (
            <OverviewCard key={service.id} service={service} onManage={onManageProvider} />
          ))}
        </div>
      )}
    </div>
  )
}
