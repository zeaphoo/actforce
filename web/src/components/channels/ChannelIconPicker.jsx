import { useState } from 'react'
import { ChevronDown, RotateCcw, Search } from 'lucide-react'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '../ui/dropdown-menu'
import { useI18n } from '../../lib/i18n'
import {
  CHANNEL_EMOJI_GROUPS,
  CHANNEL_ICON_COLORS,
  CHANNEL_ICON_GROUPS,
  CHANNEL_ICON_MAP,
  channelEmojiEntry,
  isEmojiIcon,
  resolveChannelIconColor,
  resolveChannelIconId,
} from '../../lib/channels/icons'
import { cn } from '../../lib/utils'
import { ChannelEmoji } from './ChannelEmoji'
import { ChannelIcon } from './ChannelIcon'

const EMOJI_RECENT_KEY = 'actforce:channel-emoji-recents'

function readRecentEmojis() {
  try {
    const stored = JSON.parse(localStorage.getItem(EMOJI_RECENT_KEY) || '[]')
    return Array.isArray(stored) ? stored.filter((emoji) => isEmojiIcon(emoji)).slice(0, 16) : []
  } catch {
    return []
  }
}

export function ChannelIconPicker({
  kind,
  value,
  color = '',
  onChange,
  onColorChange,
  disabled = false,
  align = 'start',
}) {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)
  const [mode, setMode] = useState('icon')
  const [query, setQuery] = useState('')
  const [emojiQuery, setEmojiQuery] = useState('')
  const [recentEmojis, setRecentEmojis] = useState([])

  const emojiValue = isEmojiIcon(value) && !CHANNEL_ICON_MAP.has(value)
  const currentId = emojiValue ? null : resolveChannelIconId(kind, value)
  const current = currentId ? CHANNEL_ICON_MAP.get(currentId) : null
  const currentColorId = resolveChannelIconColor(color)

  const q = query.trim().toLowerCase()
  const visibleGroups = CHANNEL_ICON_GROUPS.map((group) => ({
    ...group,
    icons: group.icons.filter(({ id, labelKey }) => {
      if (!q) return true
      return (
        id.includes(q) ||
        t(labelKey).toLowerCase().includes(q) ||
        t(group.labelKey).toLowerCase().includes(q)
      )
    }),
  })).filter((group) => group.icons.length)

  const normalizedEmojiQuery = emojiQuery.trim().toLowerCase()
  const emojiTokens = normalizedEmojiQuery
    .replace(/[:：]/g, ' ')
    .replace(/[_+-]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .split(' ')
    .filter(Boolean)
  const searchingEmoji = emojiTokens.length > 0
  const matchesEmoji = (entry) => {
    if (!searchingEmoji) return true
    if (entry.e.includes(normalizedEmojiQuery)) return true
    const haystack = `${entry.e} ${entry.n} ${entry.k}`.toLowerCase()
    return emojiTokens.every((token) => haystack.includes(token))
  }
  const visibleEmojiGroups = searchingEmoji
    ? CHANNEL_EMOJI_GROUPS.filter((group) => group.id !== 'popular')
        .map((group) => ({
          ...group,
          emojis: group.emojis.filter(matchesEmoji),
        }))
        .filter((group) => group.emojis.length)
    : CHANNEL_EMOJI_GROUPS

  function handleOpenChange(next) {
    setOpen(next)
    if (next) {
      setMode(emojiValue ? 'emoji' : 'icon')
      setQuery('')
      setEmojiQuery('')
      setRecentEmojis(readRecentEmojis())
    }
  }

  function applyEmoji(emoji) {
    if (!isEmojiIcon(emoji)) return
    onChange?.(emoji)
    onColorChange?.('')
    const next = [emoji, ...readRecentEmojis().filter((entry) => entry !== emoji)].slice(0, 16)
    setRecentEmojis(next)
    try {
      localStorage.setItem(EMOJI_RECENT_KEY, JSON.stringify(next))
    } catch {
      // Storage can be blocked; recents are a convenience only.
    }
    setOpen(false)
  }

  return (
    <DropdownMenu open={open} onOpenChange={handleOpenChange}>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          disabled={disabled}
          title={t('channels.iconPicker.choose')}
          aria-label={t('channels.iconPicker.choose')}
          className="flex h-8 shrink-0 items-center gap-1.5 rounded-md border border-border bg-background px-2 text-[12px] text-foreground transition-colors hover:border-border-strong hover:bg-surface-2 disabled:opacity-50"
        >
          <ChannelIcon
            kind={kind}
            icon={emojiValue ? value : currentId}
            color={currentColorId}
          />
          <span className="max-w-[108px] truncate">
            {emojiValue
              ? t('channels.iconPicker.emoji')
              : current
                ? t(current.labelKey)
                : t('channels.iconPicker.choose')}
          </span>
          <ChevronDown className="h-3 w-3 shrink-0 text-muted-foreground" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align={align} className="z-[70] w-[296px] p-1.5">
        <div className="flex gap-0.5 rounded-md bg-surface-1 p-0.5">
          {['icon', 'emoji'].map((entry) => (
            <button
              key={entry}
              type="button"
              onClick={() => setMode(entry)}
              className={cn(
                'h-7 flex-1 rounded-sm text-[12px] transition-colors',
                mode === entry
                  ? 'bg-card font-medium text-foreground shadow-sm'
                  : 'text-muted-foreground hover:text-foreground',
              )}
            >
              {entry === 'icon'
                ? t('channels.iconPicker.iconsTab')
                : t('channels.iconPicker.emojiTab')}
            </button>
          ))}
        </div>

        {mode === 'icon' ? (
          <>
            <div className="mx-1 mt-1.5 flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2 focus-within:border-primary">
              <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key !== 'Escape') event.stopPropagation()
                }}
                placeholder={t('channels.iconPicker.searchPlaceholder')}
                className="h-full min-w-0 flex-1 bg-transparent text-[12px] text-foreground outline-none placeholder:text-muted-foreground/70"
              />
            </div>
            <div className="mt-1 max-h-[260px] overflow-y-auto pr-1">
              {visibleGroups.length ? (
                visibleGroups.map((group) => (
                  <div key={group.id} className="pb-2 last:pb-0">
                    <div className="px-1.5 pb-1 pt-1 text-[10px] font-medium uppercase tracking-[0.06em] text-muted-foreground/75">
                      {t(group.labelKey)}
                    </div>
                    <div className="grid grid-cols-6 gap-1">
                      {group.icons.map(({ id, labelKey, icon: Icon }) => {
                        const selected = currentId === id
                        return (
                          <DropdownMenuItem
                            key={id}
                            title={t(labelKey)}
                            aria-label={t(labelKey)}
                            onSelect={() => onChange?.(id)}
                            className={cn(
                              'grid h-9 w-9 cursor-pointer place-items-center rounded-md p-0 text-muted-foreground outline-none transition-colors focus:bg-surface-2 focus:text-foreground',
                              selected &&
                                'bg-primary-soft text-primary-text focus:bg-primary-soft focus:text-primary-text',
                            )}
                          >
                            <Icon className="h-4 w-4" />
                          </DropdownMenuItem>
                        )
                      })}
                    </div>
                  </div>
                ))
              ) : (
                <p className="px-2 py-4 text-center text-[12px] text-muted-foreground">
                  {t('channels.iconPicker.noResults')}
                </p>
              )}
            </div>
          </>
        ) : (
          <div className="mt-1.5">
            <div className="mx-1 flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2 focus-within:border-primary">
              <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <input
                value={emojiQuery}
                onChange={(event) => setEmojiQuery(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key !== 'Escape') event.stopPropagation()
                }}
                placeholder={t('channels.iconPicker.emojiSearchPlaceholder')}
                className="h-full min-w-0 flex-1 bg-transparent text-[12px] text-foreground outline-none placeholder:text-muted-foreground/70"
              />
            </div>
            <div className="mt-1 max-h-[240px] overflow-y-auto pr-1">
              {!searchingEmoji && recentEmojis.length ? (
                <div className="pb-2">
                  <div className="px-1.5 pb-1 pt-1 text-[10px] font-medium uppercase tracking-[0.06em] text-muted-foreground/75">
                    {t('channels.iconPicker.recents')}
                  </div>
                  <div className="grid grid-cols-8 gap-1">
                    {recentEmojis.map((emoji, index) => {
                      const entry = channelEmojiEntry(emoji)
                      return (
                        <DropdownMenuItem
                          key={`recent-${index}-${emoji}`}
                          title={entry.n || emoji}
                          aria-label={entry.n || emoji}
                          onSelect={() => applyEmoji(emoji)}
                          className={cn(
                            'grid h-8 cursor-pointer place-items-center rounded-md p-0 outline-none transition-colors focus:bg-surface-2',
                            value === emoji && 'bg-primary-soft focus:bg-primary-soft',
                          )}
                        >
                          <ChannelEmoji emoji={emoji} className="h-4 w-4" />
                        </DropdownMenuItem>
                      )
                    })}
                  </div>
                </div>
              ) : null}
              {visibleEmojiGroups.length ? (
                visibleEmojiGroups.map((group) => (
                  <div key={group.id} className="pb-2 last:pb-0">
                    <div className="px-1.5 pb-1 pt-1 text-[10px] font-medium uppercase tracking-[0.06em] text-muted-foreground/75">
                      {t(group.labelKey)}
                    </div>
                    <div className="grid grid-cols-8 gap-1">
                      {group.emojis.map((entry, index) => (
                        <DropdownMenuItem
                          key={`${group.id}-${index}-${entry.e}`}
                          title={entry.n || entry.e}
                          aria-label={entry.n || entry.e}
                          onSelect={() => applyEmoji(entry.e)}
                          className={cn(
                            'grid h-8 cursor-pointer place-items-center rounded-md p-0 outline-none transition-colors focus:bg-surface-2',
                            value === entry.e && 'bg-primary-soft focus:bg-primary-soft',
                          )}
                        >
                          <ChannelEmoji emoji={entry.e} className="h-4 w-4" />
                        </DropdownMenuItem>
                      ))}
                    </div>
                  </div>
                ))
              ) : (
                <p className="px-2 py-4 text-center text-[12px] text-muted-foreground">
                  {t('channels.iconPicker.noEmojiResults')}
                </p>
              )}
            </div>
          </div>
        )}

        {mode === 'icon' ? (
          <>
            <DropdownMenuSeparator />
            <div className="px-1.5 pb-1 pt-0.5 text-[10px] font-medium uppercase tracking-[0.06em] text-muted-foreground/75">
              {t('channels.iconPicker.color')}
            </div>
            <div className="grid grid-cols-6 gap-1 px-1 pb-1">
              {CHANNEL_ICON_COLORS.map((option) => {
                const selected = currentColorId === option.id
                return (
                  <DropdownMenuItem
                    key={option.id}
                    title={t(option.labelKey)}
                    aria-label={t(option.labelKey)}
                    onSelect={() => onColorChange?.(option.id === 'default' ? '' : option.id)}
                    className={cn(
                      'grid h-8 cursor-pointer place-items-center rounded-md p-0 outline-none transition-colors focus:bg-surface-2',
                      selected && 'bg-surface-2 ring-1 ring-border-strong',
                    )}
                  >
                    <span className={cn('h-4 w-4 rounded-full', option.swatchClass)} />
                  </DropdownMenuItem>
                )
              })}
            </div>
          </>
        ) : null}
        <DropdownMenuSeparator />
        <DropdownMenuItem
          onSelect={() => onChange?.('')}
          className="h-8 cursor-pointer text-[12px]"
        >
          <RotateCcw className="h-4 w-4 text-muted-foreground" />
          <span>{t('channels.iconPicker.default')}</span>
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
