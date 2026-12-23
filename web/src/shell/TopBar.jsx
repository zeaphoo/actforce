import { useEffect, useMemo, useRef, useState } from 'react'
import { Link, NavLink, useLocation } from 'react-router-dom'
import { Bug, Check, HardDrive, MessageSquareText, Moon, MoreHorizontal, Search, Settings, Sun, Monitor } from 'lucide-react'
import { useAppConfig } from '../lib/AppConfigContext'
import { useI18n } from '../lib/i18n'
import { useTheme } from '../lib/theme'
import { useExtensions } from '../lib/extensions'
import { cn } from '../lib/utils'
import { UserMenu } from './UserMenu'
import { CommandPalette } from './CommandPalette'
import { DebugWindow } from '../components/DebugWindow'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from '../components/ui/dropdown-menu'

const BUILTIN_NAV = [
  { id: 'chat', path: '/chat', labelKey: 'nav.chat', icon: MessageSquareText, order: 10 },
]

function isNavPathActive(itemPath, pathname) {
  if (!itemPath) return false
  const base = itemPath.split(/[?#]/)[0]
  if (base === '/') return pathname === '/'
  return pathname === base || pathname.startsWith(`${base}/`)
}

function navItemLabel(item, t) {
  return item.labelKey ? t(item.labelKey) : item.label
}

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

function LocalConnectionTag({ productName }) {
  const { t } = useI18n()
  return (
    <span
      title={t('nav.connectionTooltip', { product: productName })}
      className="flex h-7 min-w-[96px] max-w-[220px] shrink-0 items-center justify-between gap-2 rounded-md border border-border bg-surface-1 px-2 text-[12px] font-medium text-foreground"
    >
      <span className="flex min-w-0 items-center gap-1.5">
        <HardDrive className="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
        <span className="truncate">{t('nav.local')}</span>
      </span>
      <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-success" aria-hidden="true" />
    </span>
  )
}

function AllTabsMenu({ items }) {
  const { t } = useI18n()
  const location = useLocation()
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          title={t('nav.allTabs')}
          aria-label={t('nav.allTabs')}
          className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-muted-foreground transition-colors duration-150 hover:bg-surface-2 hover:text-foreground"
        >
          <MoreHorizontal className="h-4 w-4" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-48">
        <DropdownMenuLabel className="px-2.5 py-1.5 text-[11px] font-medium uppercase tracking-[0.06em] text-muted-foreground">
          {t('nav.allTabs')}
        </DropdownMenuLabel>
        {items.map((item) => {
          const Icon = item.icon
          const active = isNavPathActive(item.path, location.pathname)
          return (
            <DropdownMenuItem
              key={item.id || item.path}
              asChild
              className={cn('h-8 cursor-pointer text-[13px]', active && 'font-medium')}
            >
              <Link to={item.path}>
                {Icon ? <Icon className="h-4 w-4 text-muted-foreground" /> : null}
                <span className="flex-1 truncate">{navItemLabel(item, t)}</span>
                {active ? <Check className="h-3.5 w-3.5 text-primary-text" /> : null}
              </Link>
            </DropdownMenuItem>
          )
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  )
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
  const { t } = useI18n()
  const { productName, ui, debugEnabled } = useAppConfig()
  const { headerActions } = useExtensions()
  const navItems = useNavItems()
  const location = useLocation()
  const navRef = useRef(null)
  const [paletteOpen, setPaletteOpen] = useState(false)
  const [debugOpen, setDebugOpen] = useState(false)
  const [debugPlacement, setDebugPlacement] = useState('top')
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

  useEffect(() => {
    if (!debugEnabled) setDebugOpen(false)
  }, [debugEnabled])

  useEffect(() => {
    const nav = navRef.current
    if (!nav) return
    const active = nav.querySelector('[aria-current="page"]')
    if (active && typeof active.scrollIntoView === 'function') {
      active.scrollIntoView({ block: 'nearest', inline: 'center' })
    }
  }, [location.pathname, navItems])

  return (
    <>
      <header className="flex h-topbar min-w-0 shrink-0 items-center gap-2 overflow-hidden border-b border-border bg-card px-2 sm:gap-3 sm:px-4">
        <Link to="/chat" className="flex shrink-0 items-center gap-2 rounded-md">
          {!logoError ? (
            <img
              src={logoUrl}
              alt=""
              className="h-6 w-6 shrink-0 object-contain"
              onError={() => setLogoError(true)}
            />
          ) : null}
          <span className="hidden max-w-[180px] truncate text-[14px] font-semibold tracking-[-0.01em] md:inline-block">{productName}</span>
        </Link>

        <div className="hidden shrink-0 sm:flex">
          <LocalConnectionTag productName={productName} />
        </div>

        <span aria-hidden="true" className="hidden h-4 w-px shrink-0 bg-border sm:block" />

        <div className="flex h-full min-w-0 flex-1 items-center gap-1">
          <nav
            ref={navRef}
            className="flex h-full min-w-0 flex-1 items-center gap-0.5 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
            aria-label={t('nav.primary')}
          >
            {navItems.map((item) => {
              const Icon = item.icon
              const label = navItemLabel(item, t)
              return (
                <NavLink
                  key={item.id || item.path}
                  to={item.path}
                  title={label}
                  aria-label={label}
                  className="group relative flex h-full shrink-0 items-center px-0.5"
                >
                  {({ isActive }) => (
                    <>
                      <span
                        className={cn(
                          'flex h-8 items-center gap-1.5 rounded-md px-2 text-[13px] transition-colors duration-150',
                          isActive
                            ? 'font-medium text-foreground'
                            : 'text-muted-foreground group-hover:bg-surface-2 group-hover:text-foreground',
                        )}
                      >
                        {Icon ? <Icon className="h-4 w-4 shrink-0" /> : null}
                        <span className="hidden sm:inline">{label}</span>
                      </span>
                      {isActive ? (
                        <span className="absolute inset-x-2 bottom-0 h-0.5 rounded-full bg-primary" />
                      ) : null}
                    </>
                  )}
                </NavLink>
              )
            })}
          </nav>
          {navItems.length > 1 ? <AllTabsMenu items={navItems} /> : null}
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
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
          {debugEnabled ? (
            <button
              type="button"
              onClick={() => setDebugOpen((open) => !open)}
              aria-pressed={debugOpen}
              title={t('settings.debug')}
              aria-label={t('settings.debug')}
              className={cn(
                'grid h-8 w-8 place-items-center rounded-md transition-colors duration-150',
                debugOpen
                  ? 'bg-surface-2 text-foreground'
                  : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
              )}
            >
              <Bug className="h-4 w-4" />
            </button>
          ) : null}
          <LanguageMenu />
          <ThemeMenu />
          {headerActions}
          <Link
            to="/settings/profile"
            state={{ from: location.pathname + location.search }}
            title={t('common.settings')}
            aria-label={t('common.settings')}
            className={cn(
              'grid h-8 w-8 place-items-center rounded-md transition-colors duration-150',
              location.pathname.startsWith('/settings')
                ? 'bg-surface-2 text-foreground'
                : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
            )}
          >
            <Settings className="h-4 w-4" />
          </Link>
          <UserMenu />
        </div>
      </header>
      <CommandPalette open={paletteOpen} onOpenChange={setPaletteOpen} />
      {debugEnabled && debugOpen ? (
        <DebugWindow
          placement={debugPlacement}
          onPlacementChange={setDebugPlacement}
          onClose={() => setDebugOpen(false)}
        />
      ) : null}
    </>
  )
}
