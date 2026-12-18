import { channelEmojiEntry } from '../../lib/channels/icons'
import { cn } from '../../lib/utils'

/**
 * Render an emoji with the bundled Twemoji SVG so every OS shows the same
 * artwork. Unknown emojis without a local asset fall back to the native glyph.
 */
export function ChannelEmoji({ emoji, className }) {
  const entry = channelEmojiEntry(emoji)
  if (!entry.f) {
    return (
      <span className={cn('channel-emoji inline-flex items-center justify-center leading-none', className)}>
        {emoji}
      </span>
    )
  }
  return (
    <img
      src={`/twemoji/${entry.f}.svg`}
      alt={entry.n || emoji}
      draggable={false}
      className={cn('inline-block shrink-0 select-none', className)}
    />
  )
}
