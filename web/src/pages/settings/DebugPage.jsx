import { DebugPanel } from '../../components/DebugPanel'
import { useI18n } from '../../lib/i18n'

export default function DebugPage() {
  const { t } = useI18n()
  return (
    <div className="mx-auto w-full max-w-5xl p-6 sm:p-8">
      <div className="mb-5">
        <h1 className="text-xl font-semibold tracking-[-0.02em]">{t('settings.debug')}</h1>
        <p className="mt-1 text-[13px] text-muted-foreground">{t('settings.debugDesc')}</p>
      </div>
      <DebugPanel />
    </div>
  )
}
