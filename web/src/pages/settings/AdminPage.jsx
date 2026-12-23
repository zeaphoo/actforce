import { useEffect, useRef, useState } from 'react'
import { useLocation, useNavigate, useParams } from 'react-router-dom'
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

const DEFAULT_MODELS_ENTRY = Object.freeze({
  view: 'overview',
  segment: null,
  providerId: null,
})

function modelsEntryFromState(state) {
  if (!state || typeof state !== 'object') return DEFAULT_MODELS_ENTRY
  if (state.modelsView === 'add') {
    return {
      view: 'add',
      segment: typeof state.addSegment === 'string' ? state.addSegment : null,
      providerId: null,
    }
  }
  if (state.modelsView === 'advanced') {
    return {
      view: 'advanced',
      segment: null,
      providerId: typeof state.providerId === 'string' ? state.providerId : null,
    }
  }
  return DEFAULT_MODELS_ENTRY
}

export default function AdminPage() {
  const { section } = useParams()
  const { t } = useI18n()
  const location = useLocation()
  const navigate = useNavigate()
  const isModels = section === 'models'
  const [modelsEntry, setModelsEntry] = useState(() => (
    isModels ? modelsEntryFromState(location.state) : DEFAULT_MODELS_ENTRY
  ))
  const consumedLocationKeyRef = useRef(null)
  const skipNextNoStateResetRef = useRef(false)

  useEffect(() => {
    if (!isModels) {
      setModelsEntry((current) => (
        current.view === 'overview' && !current.segment && !current.providerId
          ? current
          : DEFAULT_MODELS_ENTRY
      ))
      return
    }
    const state = location.state
    if (!state || typeof state !== 'object' || !Object.prototype.hasOwnProperty.call(state, 'modelsView')) {
      if (skipNextNoStateResetRef.current) {
        skipNextNoStateResetRef.current = false
        return
      }
      setModelsEntry((current) => (
        current.view === 'overview' && !current.segment && !current.providerId
          ? current
          : DEFAULT_MODELS_ENTRY
      ))
      return
    }
    if (consumedLocationKeyRef.current === location.key) return
    consumedLocationKeyRef.current = location.key
    setModelsEntry(modelsEntryFromState(state))
    // One-shot navigation state: clear it so refresh/back does not reopen add.
    skipNextNoStateResetRef.current = true
    navigate(location.pathname, { replace: true, state: null })
  }, [isModels, location.state, location.key, location.pathname, navigate])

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
    <div
      className={`mx-auto w-full p-6 sm:p-8 ${
        isModels
          ? 'flex h-full min-h-0 max-w-6xl flex-col overflow-hidden'
          : 'max-w-5xl'
      }`}
    >
      <div className={`mb-5 ${isModels ? 'shrink-0' : ''}`}>
        <h1 className="text-xl font-semibold tracking-[-0.02em]">{t(config.titleKey)}</h1>
        <p className="mt-1 text-[13px] text-muted-foreground">{t(config.descKey)}</p>
      </div>
      {isModels ? (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <Component
            onError={(message) => toast.error(message)}
            onSuccess={(message) => toast.success(message)}
            initialView={modelsEntry.view}
            initialAddSegment={modelsEntry.segment}
            initialProviderId={modelsEntry.providerId}
          />
        </div>
      ) : (
        <Component
          onError={(message) => toast.error(message)}
          onSuccess={(message) => toast.success(message)}
        />
      )}
    </div>
  )
}
