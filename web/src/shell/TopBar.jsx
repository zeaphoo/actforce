import { useEffect, useMemo, useState } from 'react'
import { Link, NavLink, useLocation } from 'react-router-dom'
import { Check, MessageSquareText, Moon, Search, Sun, Folder, Monitor } from 'lucide-react'
import { useAppConfig } from '../lib/AppConfigContext'
import { useI18n } from '../lib/i18n'
import { useTheme } from '../lib/theme'
import { useExtensions } from '../lib/extensions'
import { cn } from '../lib/utils'
import { UserMenu } from './UserMenu'
import { CommandPalette } from './CommandPalette'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from '../components/ui/dropdown-menu'

const BUILTIN_NAV = [
  { id: 'chat', path: '/chat', labelKey: 'nav.chat', icon: MessageSquareText, order: 10 },
  { id: 'files', path: '/files', labelKey: 'nav.files', icon: Folder, order: 20 },
]

function useNavItems() {
  const { navItems: extra = [] } = useExtensions()
  return useMemo(() => {
    const items = [...BUILTIN_NAV]
    for (const item of extra) {
      if (!item || !item.path) continue
      if (typeof item.visible === 'function' && !item.visible()) continue
      items.push(item)
    }
    return items.sort((a, b) => (a.order ?? 100) - (b.order ?? 100))
  }, [extra])
}

function ThemeMenu() {
  const { t } = useI18n()
  const { mode, setMode } = useTheme()
  const options = [
    { value: 'light', label: t('theme.light'), icon: Sun },
    { value: 'dark', label: t('theme.dark'), icon: Moon },
    { value: 'system', label: t('theme.system'), icon: Monitor },
  ]
  const ActiveIcon = options.find((o) => o.value === mode)?.icon || Monitor
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          title={t('common.theme')}
          aria-label={t('common.theme')}
          className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors duration-150 hover:bg-surface-2 hover:text-foreground"
        >
          <ActiveIcon className="h-4 w-4" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-40">
        <DropdownMenuLabel className="px-2.5 py-1.5 text-[11px] font-medium uppercase tracking-[0.06em] text-muted-foreground">
          {t('common.theme')}
        </DropdownMenuLabel>
        {options.map((option) => {
          const Icon = option.icon
          return (
            <DropdownMenuItem
              key={option.value}
              onSelect={() => setMode(option.value)}
              className="h-8 cursor-pointer text-[13px]"
            >
              <Icon className="h-4 w-4 text-muted-foreground" />
              <span className="flex-1">{option.label}</span>
              {mode === option.value ? <Check className="h-3.5 w-3.5 text-primary-text" /> : null}
            </DropdownMenuItem>
          )
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function LanguageMenu() {
  const { t, lang, setLang } = useI18n()
  const options = [
    { value: 'en', label: 'English' },
    { value: 'zh', label: '简体中文' },
  ]
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          title={t('common.language')}
          aria-label={t('common.language')}
          className="flex h-8 items-center gap-1 rounded-md px-2 text-[12px] font-medium text-muted-foreground transition-colors duration-150 hover:bg-surface-2 hover:text-foreground"
        >
          <span>{lang === 'zh' ? '中' : 'EN'}</span>
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-40">
        {options.map((option) => (
          <DropdownMenuItem
            key={option.value}
            onSelect={() => setLang(option.value)}
            className="h-8 cursor-pointer text-[13px]"
          >
            <span className="flex-1">{option.label}</span>
            {lang === option.value ? <Check className="h-3.5 w-3.5 text-primary-text" /> : null}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

export function TopBar() {
  const location = useLocation()
  const chatOwnsUserMenu = location.pathname.startsWith('/chat')
  const { t } = useI18n()
  const { productName, ui } = useAppConfig()
  const { headerActions } = useExtensions()
  const navItems = useNavItems()
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [logoError, setLogoError] = useState(false)
  const logoUrl = ui?.logo_url || '/actforce-logo-a0.svg'

  useEffect(() => {
    const onKey = (event) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        setPaletteOpen((open) => !open)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  return (
    <>
      <header className="flex h-topbar shrink-0 items-center gap-2 border-b border-border bg-card px-4">
        <Link to="/chat" className="flex min-w-0 items-center gap-2 rounded-md pr-1.5">
          {!logoError ? (
            <img
              src={logoUrl}
              alt=""
              className="h-6 w-6 shrink-0 object-contain"
              onError={() => setLogoError(true)}
            />
          ) : null}
          <span className="hidden truncate text-[14px] font-semibold tracking-[-0.01em] sm:inline">{productName}</span>
        </Link>

        <nav className="flex h-full items-center gap-1" aria-label="Primary">
          {navItems.map((item) => {
            const Icon = item.icon
            return (
              <NavLink
                key={item.id || item.path}
                to={item.path}
                className={({ isActive }) =>
                  cn(
                    'relative flex h-full items-center gap-1.5 px-2.5 text-[13px] transition-colors duration-150',
                    isActive
                      ? 'font-medium text-foreground'
                      : 'text-muted-foreground hover:bg-surface-1 hover:text-foreground',
                  )
                }
              >
                {({ isActive }) => (
                  <>
                    {Icon ? <Icon className="h-4 w-4" /> : null}
                    <span className="hidden sm:inline">{item.labelKey ? t(item.labelKey) : item.label}</span>
                    {isActive ? (
                      <span className="absolute inset-x-2 bottom-0 h-0.5 rounded-full bg-primary" />
                    ) : null}
                  </>
                )}
              </NavLink>
            )
          })}
        </nav>

        <div className="flex-1" />

        <div className="flex items-center gap-0.5">
          <button
            type="button"
            onClick={() => setPaletteOpen(true)}
            className="hidden h-8 items-center gap-2 rounded-md border border-border bg-surface-1 px-2.5 text-[12px] text-muted-foreground transition-colors duration-150 hover:border-border-strong hover:bg-surface-2 hover:text-foreground md:flex"
          >
            <Search className="h-3.5 w-3.5" />
            <span>{t('nav.search')}</span>
            <kbd className="rounded border border-border bg-card px-1.5 py-0.5 text-[11px] text-muted-foreground">
              ⌘K
            </kbd>
          </button>
          <button
            type="button"
            onClick={() => setPaletteOpen(true)}
            title={t('nav.search')}
            aria-label={t('nav.search')}
            className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground md:hidden"
          >
            <Search className="h-4 w-4" />
          </button>
          <LanguageMenu />
          <ThemeMenu />
          {headerActions}
          {chatOwnsUserMenu ? null : <UserMenu />}
        </div>
      </header>
      <CommandPalette open={paletteOpen} onOpenChange={setPaletteOpen} />
    </>
  )
}
