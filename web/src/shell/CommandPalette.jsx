import { useEffect, useMemo, useRef, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import {
  FileText, Folder, Languages, MessageSquareText, Monitor, Moon, Search,
  Settings, Shield, Sun, User as UserIcon,
} from 'lucide-react'
import { Modal } from '../components/ui/modal'
import { Input } from '../components/ui/input'
import { useAuth } from '../lib/AuthContext'
import { useI18n } from '../lib/i18n'
import { useTheme } from '../lib/theme'
import { useExtensions } from '../lib/extensions'

export function CommandPalette({ open, onOpenChange }) {
  const { t, lang, setLang } = useI18n()
  const { setMode } = useTheme()
  const { user, isLoggedIn } = useAuth()
  const { adminTabs = [] } = useExtensions()
  const navigate = useNavigate()
  const [query, setQuery] = useState('')
  const [active, setActive] = useState(0)
  const inputRef = useRef(null)

  useEffect(() => {
    if (!open) return
    setQuery('')
    setActive(0)
    const timer = setTimeout(() => inputRef.current?.focus(), 20)
    return () => clearTimeout(timer)
  }, [open])

  const actions = useMemo(() => {
    const list = [
      { id: 'chat', label: t('nav.chat'), icon: MessageSquareText, run: () => navigate('/chat') },
      { id: 'files', label: t('nav.files'), icon: Folder, run: () => navigate('/files') },
      { id: 'profile', label: t('auth.profile'), icon: UserIcon, run: () => navigate('/settings/profile') },
      { id: 'preferences', label: t('settings.preferences'), icon: Settings, run: () => navigate('/settings/preferences') },
      { id: 'theme-light', label: `${t('theme.light')} · ${t('common.theme')}`, icon: Sun, run: () => setMode('light') },
      { id: 'theme-dark', label: `${t('theme.dark')} · ${t('common.theme')}`, icon: Moon, run: () => setMode('dark') },
      { id: 'theme-system', label: `${t('theme.system')} · ${t('common.theme')}`, icon: Monitor, run: () => setMode('system') },
      {
        id: 'lang-en',
        label: 'English',
        icon: Languages,
        run: () => setLang('en'),
      },
      {
        id: 'lang-zh',
        label: '简体中文',
        icon: Languages,
        run: () => setLang('zh'),
      },
    ]
    if (isLoggedIn && user?.role === 'admin') {
      list.push(
        { id: 'admin-users', label: t('settings.users'), icon: Shield, run: () => navigate('/settings/admin/users') },
        { id: 'admin-skills', label: t('settings.skills'), icon: Shield, run: () => navigate('/settings/admin/skills') },
        { id: 'admin-prompts', label: t('settings.prompts'), icon: Shield, run: () => navigate('/settings/admin/prompts') },
        { id: 'admin-system', label: t('settings.system'), icon: Shield, run: () => navigate('/settings/admin/system') },
        { id: 'admin-status', label: t('settings.status'), icon: Shield, run: () => navigate('/settings/admin/status') },
      )
      for (const tab of adminTabs) {
        if (!tab?.id) continue
        list.push({
          id: `ext-${tab.id}`,
          label: tab.label || tab.id,
          icon: tab.icon || FileText,
          run: () => navigate(`/settings/admin/ext/${tab.id}`),
        })
      }
    }
    return list
  }, [adminTabs, isLoggedIn, navigate, setLang, setMode, t, user?.role])

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return actions
    return actions.filter((a) => a.label.toLowerCase().includes(q) || a.id.includes(q))
  }, [actions, query])

  useEffect(() => {
    if (active > filtered.length - 1) setActive(Math.max(0, filtered.length - 1))
  }, [active, filtered.length])

  const run = (action) => {
    onOpenChange(false)
    action?.run()
  }

  return (
    <Modal open={open} onClose={() => onOpenChange(false)} width="max-w-xl">
      <div className="flex items-center gap-2 border-b border-border pb-2">
        <Search className="h-4 w-4 shrink-0 text-muted-foreground" />
        <Input
          ref={inputRef}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'ArrowDown') {
              e.preventDefault()
              setActive((i) => Math.min(i + 1, filtered.length - 1))
            } else if (e.key === 'ArrowUp') {
              e.preventDefault()
              setActive((i) => Math.max(i - 1, 0))
            } else if (e.key === 'Enter') {
              e.preventDefault()
              run(filtered[active])
            }
          }}
          placeholder={t('nav.searchPlaceholder')}
          className="h-9 border-0 bg-transparent px-0 text-sm"
        />
      </div>
      <div className="mt-2 max-h-80 overflow-auto">
        {filtered.length === 0 ? (
          <div className="px-2 py-8 text-center text-xs text-muted-foreground">{t('files.noResults')}</div>
        ) : (
          filtered.map((action, index) => {
            const Icon = action.icon
            return (
              <button
                key={action.id}
                type="button"
                onMouseEnter={() => setActive(index)}
                onClick={() => run(action)}
                className={`flex h-9 w-full items-center gap-2.5 rounded-md px-2.5 text-left text-[13px] ${
                  index === active ? 'bg-surface-2 text-foreground' : 'text-muted-foreground hover:bg-surface-2 hover:text-foreground'
                }`}
              >
                <Icon className="h-4 w-4 text-muted-foreground" />
                <span className="flex-1 truncate">{action.label}</span>
                {action.id.startsWith('lang-') && action.id.endsWith(lang) ? (
                  <span className="text-[11px] text-muted-foreground">●</span>
                ) : null}
              </button>
            )
          })
        )}
      </div>
      <div className="mt-2 flex items-center gap-4 border-t border-border pt-3 text-[11px] text-muted-foreground">
        <span>↑↓</span>
        <span>↵</span>
        <span>Esc</span>
      </div>
    </Modal>
  )
}
