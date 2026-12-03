import { useParams } from 'react-router-dom'
import { useI18n } from '../../lib/i18n'
import { useExtensions } from '../../lib/extensions'
import { toast } from '../../components/Toast'
import { StatePage } from '../../components/StatePage'

export default function ExtensionPage() {
  const { id } = useParams()
  const { t } = useI18n()
  const { adminTabs = [] } = useExtensions()
  const tab = adminTabs.find((item) => item?.id === id)
  const Component = tab?.component
  const title = id === 'license' ? t('settings.license') : tab?.label || id

  if (!Component) {
    return (
      <StatePage
        icon="warning"
        title={t('app.notFoundTitle')}
        description={t('app.notFoundDesc')}
      />
    )
  }

  return (
    <div className="mx-auto w-full max-w-5xl p-6">
      <div className="mb-4">
        <h1 className="text-base font-semibold">{title}</h1>
        <p className="mt-0.5 text-xs text-muted-foreground">{t('admin.extensionDesc')}</p>
      </div>
      <div className="rounded-lg border border-border bg-card p-4">
        <Component
          onError={(message) => toast.error(message)}
          onSuccess={(message) => toast.success(message)}
        />
      </div>
    </div>
  )
}
