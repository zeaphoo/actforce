import { Link, useLocation, useNavigate } from 'react-router-dom'
import { LogIn, LogOut, Settings, Shield, User as UserIcon } from 'lucide-react'
import { useAuth } from '../lib/AuthContext'
import { useI18n } from '../lib/i18n'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '../components/ui/dropdown-menu'

export function UserMenu() {
  const { t } = useI18n()
  const navigate = useNavigate()
  const location = useLocation()
  const { user, isLoggedIn, isLoading, logout } = useAuth()

  if (isLoading) {
    return (
      <div className="ml-1 grid h-8 w-8 place-items-center">
        <div className="h-6 w-6 animate-pulse rounded-full bg-surface-2" />
      </div>
    )
  }

  if (!isLoggedIn) {
    return (
      <button
        type="button"
        onClick={() => navigate('/login', { state: { from: location.pathname + location.search } })}
        className="ml-1 flex h-8 items-center gap-1.5 rounded-md px-2 text-[12px] font-medium text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
      >
        <LogIn className="h-4 w-4" />
        <span className="hidden sm:inline">{t('auth.signIn')}</span>
      </button>
    )
  }

  const isAdmin = user?.role === 'admin'
  const displayName = user?.display_name || user?.login_id || t('auth.account')
  const initial = displayName.slice(0, 1).toUpperCase()

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          title={displayName}
          aria-label={displayName}
          className="ml-1 grid h-8 w-8 place-items-center rounded-md transition-colors hover:bg-surface-2"
        >
          <span
            className="grid h-6 w-6 place-items-center rounded-full bg-primary-soft text-[11px] font-semibold leading-none text-primary-text ring-1 ring-primary/15 transition-colors hover:ring-primary/30"
          >
            {initial}
          </span>
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-56">
        <DropdownMenuLabel className="px-2 py-1.5">
          <div className="truncate text-[13px] font-medium text-foreground">{displayName}</div>
          <div className="truncate text-[11px] text-muted-foreground">
            {isAdmin ? t('auth.admin') : t('auth.account')}
          </div>
        </DropdownMenuLabel>
        <DropdownMenuSeparator />
        <DropdownMenuItem asChild className="h-8 cursor-pointer">
          <Link to="/settings/profile">
            <UserIcon className="h-4 w-4 text-muted-foreground" />
            {t('auth.profile')}
          </Link>
        </DropdownMenuItem>
        <DropdownMenuItem asChild className="h-8 cursor-pointer">
          <Link to="/settings/preferences">
            <Settings className="h-4 w-4 text-muted-foreground" />
            {t('common.settings')}
          </Link>
        </DropdownMenuItem>
        {isAdmin ? (
          <DropdownMenuItem asChild className="h-8 cursor-pointer">
            <Link to="/settings/admin/users">
              <Shield className="h-4 w-4 text-muted-foreground" />
              {t('auth.admin')}
            </Link>
          </DropdownMenuItem>
        ) : null}
        <DropdownMenuSeparator />
        <DropdownMenuItem
          className="h-8 cursor-pointer text-destructive focus:text-destructive"
          onSelect={async () => {
            await logout()
            navigate('/chat')
          }}
        >
          <LogOut className="h-4 w-4" />
          {t('auth.signOut')}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
