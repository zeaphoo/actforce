import { useParams } from 'react-router-dom'
import { useI18n } from '../../lib/i18n'
import { toast } from '../../components/Toast'
import { StatePage } from '../../components/StatePage'
import { UserManagement } from '../../components/UserManagement'
import { SkillManagement } from '../../components/SkillManagement'
import { QuickPromptManagement } from '../../components/QuickPromptManagement'
import { SystemSettings } from '../../components/SystemSettings'
import { SystemStatus } from '../../components/SystemStatus'
import { ModelManagement } from '../../components/ModelManagement'

const SECTIONS = {
  users: {
    titleKey: 'settings.users',
    descKey: 'admin.usersDesc',
    Component: UserManagement,
  },
  skills: {
    titleKey: 'settings.skills',
    descKey: 'admin.skillsDesc',
    Component: SkillManagement,
  },
  prompts: {
    titleKey: 'settings.prompts',
    descKey: 'admin.promptsDesc',
    Component: QuickPromptManagement,
  },
  models: {
    titleKey: 'settings.models',
    descKey: 'admin.modelsDesc',
    Component: ModelManagement,
  },
  system: {
    titleKey: 'settings.system',
    descKey: 'admin.systemDesc',
    Component: SystemSettings,
  },
  status: {
    titleKey: 'settings.status',
    descKey: 'admin.statusDesc',
    Component: SystemStatus,
  },
}

export default function AdminPage() {
  const { section } = useParams()
  const { t } = useI18n()
  const config = SECTIONS[section]

  if (!config) {
    return (
      <StatePage
        icon="warning"
        title={t('app.notFoundTitle')}
        description={t('app.notFoundDesc')}
      />
    )
  }

  const { Component } = config
  return (
    <div className="mx-auto w-full max-w-5xl p-6 sm:p-8">
      <div className="mb-6">
        <h1 className="text-xl font-semibold tracking-[-0.02em]">{t(config.titleKey)}</h1>
        <p className="mt-1 text-[13px] text-muted-foreground">{t(config.descKey)}</p>
      </div>
      <div className="rounded-xl border border-border bg-card p-5">
        <Component
          onError={(message) => toast.error(message)}
          onSuccess={(message) => toast.success(message)}
        />
      </div>
    </div>
  )
}
