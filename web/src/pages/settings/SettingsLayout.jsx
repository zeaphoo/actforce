import { useCallback, useEffect } from 'react'
import { NavLink, Outlet, useLocation, useNavigate } from 'react-router-dom'
import {
  Bot,
  Bug,
  Cable,
  Cpu,
  Folder,
  KeyRound,
  ListChecks,
  MonitorDot,
  Palette,
  Settings2,
  ShieldCheck,
  UserRound,
  Users,
  Wrench,
  X,
} from 'lucide-react'
import { useAuth } from '../../lib/AuthContext'
import { useI18n } from '../../lib/i18n'
import { useExtensions } from '../../lib/extensions'
import { cn } from '../../lib/utils'

export default function SettingsLayout() {
  const { t } = useI18n()
  const { user } = useAuth()
  const { adminTabs = [] } = useExtensions()
  const location = useLocation()
  const navigate = useNavigate()
  const isAdmin = user?.role === 'admin'

  const closeSettings = useCallback(() => {
    const from = location.state?.from
    navigate(from && !from.startsWith('/settings') ? from : '/chat')
  }, [location.state, navigate])

  useEffect(() => {
    const onKeyDown = (event) => {
      if (event.key === 'Escape' && !event.defaultPrevented) {
        closeSettings()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [closeSettings])

  const personal = [
    { path: '/settings/profile', label: t('settings.profile'), icon: UserRound },
    { path: '/settings/preferences', label: t('settings.preferences'), icon: Palette },
    { path: '/settings/connectors', label: t('settings.connectors'), icon: Cable },
    { path: '/settings/projects', label: t('settings.projects'), icon: Folder },
    { path: '/settings/subagents', label: t('settings.subagents'), icon: Bot },
    { path: '/settings/debug', label: t('settings.debug'), icon: Bug },
  ]

  const admin = isAdmin
    ? [
        { path: '/settings/admin/users', label: t('settings.users'), icon: Users },
        { path: '/settings/admin/skills', label: t('settings.skills'), icon: Wrench },
        { path: '/settings/admin/prompts', label: t('settings.prompts'), icon: ListChecks },
        { path: '/settings/admin/models', label: t('settings.models'), icon: Cpu },
        { path: '/settings/admin/system', label: t('settings.system'), icon: Settings2 },
        { path: '/settings/admin/status', label: t('settings.status'), icon: MonitorDot },
        ...adminTabs
          .filter((tab) => tab?.id)
          .map((tab) => ({
            path: `/settings/admin/ext/${tab.id}`,
            label: tab.id === 'license' ? t('settings.license') : tab.label || tab.id,
            icon: tab.icon || KeyRound,
          })),
      ]
    : []

  const linkClass = ({ isActive }) =>
    cn(
      'flex h-9 items-center gap-2.5 rounded-lg px-2.5 text-[13px] transition-colors duration-150',
      isActive
        ? 'bg-surface-2 font-medium text-foreground'
        : 'text-muted-foreground hover:bg-surface-2/70 hover:text-foreground',
    )

  const renderNav = (items) =>
    items.map((item) => {
      const Icon = item.icon
      return (
        <NavLink
          key={item.path}
          to={item.path}
          state={{ from: location.state?.from }}
          className={linkClass}
        >
          {({ isActive }) => (
            <>
              {Icon ? <Icon className={`h-4 w-4 shrink-0 ${isActive ? 'opacity-100' : 'opacity-70'}`} /> : null}
              <span className="truncate">{item.label}</span>
              {isActive ? <span aria-hidden="true" className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-primary" /> : null}
            </>
          )}
        </NavLink>
      )
    })

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-2 sm:p-4"
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t('settings.title')}
        className="flex h-[calc(100vh-1rem)] w-full max-w-[1440px] overflow-hidden rounded-2xl border border-border bg-background shadow-2xl sm:h-[calc(100vh-2rem)]"
      >
        <aside className="hidden w-[220px] shrink-0 flex-col bg-surface-1 md:flex md:border-r md:border-border/60">
          <div className="px-5 pb-3 pt-5 text-[15px] font-semibold tracking-[-0.01em] text-foreground">
            {t('settings.title')}
          </div>
          <nav className="flex-1 space-y-0.5 overflow-y-auto px-3 pb-3">
            {renderNav(personal)}
            {admin.length > 0 ? (
              <>
                <div className="px-2.5 pb-1 pt-5 text-[11px] font-medium uppercase tracking-[0.06em] text-muted-foreground">
                  {t('settings.admin')}
                </div>
                {renderNav(admin)}
              </>
            ) : null}
          </nav>
          <div className="px-5 py-4 text-[12px] text-muted-foreground">
            <div className="flex items-center gap-1.5">
              <ShieldCheck className="h-3.5 w-3.5" />
              <span className="truncate">{user?.display_name || user?.login_id || t('auth.guest')}</span>
            </div>
          </div>
        </aside>

        <div className="flex min-w-0 flex-1 flex-col">
          <header className="flex h-11 shrink-0 items-center gap-3 px-4">
            <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground md:hidden">
              {t('settings.title')}
            </span>
            <div className="hidden flex-1 md:block" />
            <button
              type="button"
              onClick={closeSettings}
              title={t('common.close')}
              aria-label={t('common.close')}
              className="grid h-8 w-8 shrink-0 place-items-center rounded-lg text-muted-foreground transition-colors duration-150 hover:bg-surface-2 hover:text-foreground"
            >
              <X className="h-4 w-4" />
            </button>
          </header>

          <div className="flex shrink-0 items-center gap-1 overflow-x-auto bg-surface-1/60 px-3 py-2 md:hidden">
            {[...personal, ...admin].map((item) => (
              <NavLink
                key={item.path}
                to={item.path}
                state={{ from: location.state?.from }}
                className={({ isActive }) =>
                  cn(
                    'shrink-0 rounded-md px-2.5 py-1.5 text-xs transition-colors',
                    isActive ? 'bg-surface-2 font-medium text-foreground' : 'text-muted-foreground',
                  )
                }
              >
                {item.label}
              </NavLink>
            ))}
          </div>

          <div className="min-h-0 flex-1 overflow-auto">
            <Outlet />
          </div>
        </div>
      </div>
    </div>
  )
}
