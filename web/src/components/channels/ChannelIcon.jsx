import {
  CHANNEL_ICON_COLOR_MAP,
  CHANNEL_ICON_MAP,
  isEmojiIcon,
  resolveChannelIconColor,
  resolveChannelIconId,
} from '../../lib/channels/icons'
import { cn } from '../../lib/utils'
import { ChannelEmoji } from './ChannelEmoji'

export function ChannelIcon({ kind, icon, color, size = 'sm', className }) {
  const isEmoji = isEmojiIcon(icon) && !CHANNEL_ICON_MAP.has(icon)
  const id = resolveChannelIconId(kind, isEmoji ? '' : icon)
  const Icon = CHANNEL_ICON_MAP.get(id)?.icon || CHANNEL_ICON_MAP.get('hash').icon
  const colorEntry = CHANNEL_ICON_COLOR_MAP.get(resolveChannelIconColor(color))
  const colored = colorEntry.id !== 'default'

  if (isEmoji) {
    if (size === 'md' || size === 'lg') {
      const tile = size === 'lg' ? 'h-9 w-9 rounded-lg' : 'h-7 w-7 rounded-md'
      return (
        <span
          className={cn(
            'grid shrink-0 place-items-center bg-surface-2',
            tile,
            className,
          )}
        >
          <ChannelEmoji emoji={icon} className={size === 'lg' ? 'h-5 w-5' : 'h-4 w-4'} />
        </span>
      )
    }
    return (
      <span
        className={cn(
          'inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center',
          className,
        )}
      >
        <ChannelEmoji emoji={icon} className="h-3.5 w-3.5" />
      </span>
    )
  }

  if (size === 'md') {
    return (
      <span
        className={cn(
          'grid h-7 w-7 shrink-0 place-items-center rounded-md',
          colorEntry.tileClass,
          className,
        )}
      >
        <Icon className={cn('h-4 w-4', colored ? colorEntry.iconClass : 'text-muted-foreground')} />
      </span>
    )
  }
  if (size === 'lg') {
    return (
      <span
        className={cn(
          'grid h-9 w-9 shrink-0 place-items-center rounded-lg',
          colorEntry.tileClass,
          className,
        )}
      >
        <Icon className={cn('h-5 w-5', colored ? colorEntry.iconClass : 'text-muted-foreground')} />
      </span>
    )
  }
  return (
    <Icon
      className={cn(
        'h-3.5 w-3.5 shrink-0',
        colored ? colorEntry.iconClass : 'text-muted-foreground/70',
        className,
      )}
    />
  )
}
