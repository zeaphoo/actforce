import { NavLink, Outlet } from 'react-router-dom'
import { Cpu, KeyRound, ListChecks, MonitorDot, Settings2, ShieldCheck, Users, Wrench } from 'lucide-react'
import { useAuth } from '../../lib/AuthContext'
import { useI18n } from '../../lib/i18n'
import { useExtensions } from '../../lib/extensions'
import { cn } from '../../lib/utils'

export default function SettingsLayout() {
  const { t } = useI18n()
  const { user } = useAuth()
  const { adminTabs = [] } = useExtensions()
  const isAdmin = user?.role === 'admin'

  const personal = [
    { path: '/settings/profile', label: t('settings.profile') },
    { path: '/settings/preferences', label: t('settings.preferences') },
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
      'flex h-9 items-center gap-2 rounded-md border-l-2 border-transparent px-2.5 text-[13px] transition-colors duration-150',
      isActive
        ? 'border-primary bg-surface-2 font-medium text-foreground'
        : 'text-muted-foreground hover:bg-surface-2/70 hover:text-foreground',
    )

  return (
    <div className="flex h-full min-h-0">
      <aside className="hidden w-[216px] shrink-0 flex-col border-r border-border bg-surface-1 md:flex">
        <div className="px-5 pb-2 pt-4 text-[11px] font-medium uppercase tracking-[0.06em] text-muted-foreground">
          {t('settings.title')}
        </div>
        <nav className="flex-1 space-y-0.5 px-3">
          {personal.map((item) => (
            <NavLink key={item.path} to={item.path} className={linkClass}>
              {item.label}
            </NavLink>
          ))}
          {admin.length > 0 ? (
            <>
              <div className="px-2 pb-1 pt-4 text-[11px] font-medium uppercase tracking-[0.06em] text-muted-foreground">
                {t('settings.admin')}
              </div>
              {admin.map((item) => {
                const Icon = item.icon
                return (
                  <NavLink key={item.path} to={item.path} className={linkClass}>
                    {Icon ? <Icon className="h-4 w-4 shrink-0 opacity-70" /> : null}
                    <span className="truncate">{item.label}</span>
                  </NavLink>
                )
              })}
            </>
          ) : null}
        </nav>
        <div className="border-t border-border px-5 py-3.5 text-[12px] text-muted-foreground">
          <div className="flex items-center gap-1.5">
            <ShieldCheck className="h-3.5 w-3.5" />
            <span className="truncate">{user?.display_name || user?.login_id || t('auth.guest')}</span>
          </div>
        </div>
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        <div className="flex h-11 shrink-0 items-center gap-2 overflow-x-auto border-b border-border px-4 md:hidden">
          {[...personal, ...admin].map((item) => (
            <NavLink
              key={item.path}
              to={item.path}
              className={({ isActive }) =>
                cn(
                  'shrink-0 rounded-md px-2 py-1 text-xs',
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
  )
}
