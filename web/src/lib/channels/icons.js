/**
 * Curated channel icon catalog.
 *
 * Preset ids mirror `crates/actforce-core/src/channels/icons.rs` (`ICON_IDS`).
 * Stored `channel.icon` values are either one of these stable ids or a short
 * emoji sequence. Keeping a curated Lucide set ensures monotone platform icons;
 * the emoji tab provides a richer expressive escape hatch without allowing
 * arbitrary SVG/URL uploads.
 */
import {
  Archive,
  Award,
  BarChart3,
  Bell,
  BookOpen,
  Bookmark,
  Briefcase,
  Calendar,
  Camera,
  ClipboardList,
  Clock,
  Code,
  Coffee,
  Compass,
  Cpu,
  Database,
  FileText,
  Flag,
  Folder,
  Gift,
  Globe,
  Hash,
  Headphones,
  Heart,
  Image as ImageIcon,
  LifeBuoy,
  Lightbulb,
  Mail,
  Map as MapIcon,
  Megaphone,
  MessageSquare,
  MessagesSquare,
  Music,
  Palette,
  Pin,
  Rocket,
  Shield,
  ShoppingBag,
  Sparkles,
  Star,
  Target,
  Terminal,
  Ticket,
  Trophy,
  Users,
  Video,
  Wrench,
  Zap,
} from 'lucide-react'
import { EMOJI_DATA_GROUPS } from './emojiData'

export const CHANNEL_ICON_GROUPS = [
  {
    id: 'general',
    labelKey: 'channels.iconGroups.general',
    icons: [
      { id: 'hash', labelKey: 'channels.icons.hash', icon: Hash },
      { id: 'megaphone', labelKey: 'channels.icons.megaphone', icon: Megaphone },
      { id: 'bell', labelKey: 'channels.icons.bell', icon: Bell },
      { id: 'pin', labelKey: 'channels.icons.pin', icon: Pin },
      { id: 'bookmark', labelKey: 'channels.icons.bookmark', icon: Bookmark },
      { id: 'star', labelKey: 'channels.icons.star', icon: Star },
      { id: 'flag', labelKey: 'channels.icons.flag', icon: Flag },
      { id: 'sparkles', labelKey: 'channels.icons.sparkles', icon: Sparkles },
    ],
  },
  {
    id: 'collaboration',
    labelKey: 'channels.iconGroups.collaboration',
    icons: [
      { id: 'users', labelKey: 'channels.icons.users', icon: Users },
      { id: 'briefcase', labelKey: 'channels.icons.briefcase', icon: Briefcase },
      { id: 'target', labelKey: 'channels.icons.target', icon: Target },
      { id: 'rocket', labelKey: 'channels.icons.rocket', icon: Rocket },
      { id: 'lightbulb', labelKey: 'channels.icons.lightbulb', icon: Lightbulb },
      { id: 'clipboard-list', labelKey: 'channels.icons.clipboardList', icon: ClipboardList },
      { id: 'calendar', labelKey: 'channels.icons.calendar', icon: Calendar },
      { id: 'coffee', labelKey: 'channels.icons.coffee', icon: Coffee },
    ],
  },
  {
    id: 'content',
    labelKey: 'channels.iconGroups.content',
    icons: [
      { id: 'file-text', labelKey: 'channels.icons.fileText', icon: FileText },
      { id: 'book-open', labelKey: 'channels.icons.bookOpen', icon: BookOpen },
      { id: 'globe', labelKey: 'channels.icons.globe', icon: Globe },
      { id: 'image', labelKey: 'channels.icons.image', icon: ImageIcon },
      { id: 'video', labelKey: 'channels.icons.video', icon: Video },
      { id: 'palette', labelKey: 'channels.icons.palette', icon: Palette },
      { id: 'camera', labelKey: 'channels.icons.camera', icon: Camera },
      { id: 'music', labelKey: 'channels.icons.music', icon: Music },
    ],
  },
  {
    id: 'service',
    labelKey: 'channels.iconGroups.service',
    icons: [
      { id: 'life-buoy', labelKey: 'channels.icons.lifeBuoy', icon: LifeBuoy },
      { id: 'headphones', labelKey: 'channels.icons.headphones', icon: Headphones },
      { id: 'ticket', labelKey: 'channels.icons.ticket', icon: Ticket },
      { id: 'mail', labelKey: 'channels.icons.mail', icon: Mail },
      { id: 'message-square', labelKey: 'channels.icons.messageSquare', icon: MessageSquare },
      { id: 'messages-square', labelKey: 'channels.icons.messagesSquare', icon: MessagesSquare },
      { id: 'shopping-bag', labelKey: 'channels.icons.shoppingBag', icon: ShoppingBag },
      { id: 'heart', labelKey: 'channels.icons.heart', icon: Heart },
    ],
  },
  {
    id: 'tech',
    labelKey: 'channels.iconGroups.tech',
    icons: [
      { id: 'code', labelKey: 'channels.icons.code', icon: Code },
      { id: 'wrench', labelKey: 'channels.icons.wrench', icon: Wrench },
      { id: 'database', labelKey: 'channels.icons.database', icon: Database },
      { id: 'bar-chart-3', labelKey: 'channels.icons.barChart3', icon: BarChart3 },
      { id: 'shield', labelKey: 'channels.icons.shield', icon: Shield },
      { id: 'zap', labelKey: 'channels.icons.zap', icon: Zap },
      { id: 'terminal', labelKey: 'channels.icons.terminal', icon: Terminal },
      { id: 'cpu', labelKey: 'channels.icons.cpu', icon: Cpu },
    ],
  },
  {
    id: 'other',
    labelKey: 'channels.iconGroups.other',
    icons: [
      { id: 'folder', labelKey: 'channels.icons.folder', icon: Folder },
      { id: 'archive', labelKey: 'channels.icons.archive', icon: Archive },
      { id: 'gift', labelKey: 'channels.icons.gift', icon: Gift },
      { id: 'award', labelKey: 'channels.icons.award', icon: Award },
      { id: 'trophy', labelKey: 'channels.icons.trophy', icon: Trophy },
      { id: 'compass', labelKey: 'channels.icons.compass', icon: Compass },
      { id: 'map', labelKey: 'channels.icons.map', icon: MapIcon },
      { id: 'clock', labelKey: 'channels.icons.clock', icon: Clock },
    ],
  },
]

export const CHANNEL_ICON_MAP = new Map(
  CHANNEL_ICON_GROUPS.flatMap((group) => group.icons).map((entry) => [entry.id, entry]),
)

export const CHANNEL_ICON_COLORS = [
  {
    id: 'default',
    labelKey: 'channels.iconColors.default',
    swatchClass: 'border border-border bg-background',
    iconClass: 'text-muted-foreground/70',
    tileClass: 'bg-surface-2',
  },
  {
    id: 'coral',
    labelKey: 'channels.iconColors.coral',
    swatchClass: 'bg-chart-1',
    iconClass: 'text-chart-1',
    tileClass: 'bg-chart-1/15',
  },
  {
    id: 'amber',
    labelKey: 'channels.iconColors.amber',
    swatchClass: 'bg-chart-2',
    iconClass: 'text-chart-2',
    tileClass: 'bg-chart-2/15',
  },
  {
    id: 'green',
    labelKey: 'channels.iconColors.green',
    swatchClass: 'bg-chart-3',
    iconClass: 'text-chart-3',
    tileClass: 'bg-chart-3/15',
  },
  {
    id: 'blue',
    labelKey: 'channels.iconColors.blue',
    swatchClass: 'bg-chart-4',
    iconClass: 'text-chart-4',
    tileClass: 'bg-chart-4/15',
  },
  {
    id: 'slate',
    labelKey: 'channels.iconColors.slate',
    swatchClass: 'bg-chart-5',
    iconClass: 'text-chart-5',
    tileClass: 'bg-chart-5/15',
  },
]

export const CHANNEL_ICON_COLOR_MAP = new Map(
  CHANNEL_ICON_COLORS.map((entry) => [entry.id, entry]),
)

const POPULAR_EMOJIS = [
  '💬', '🗣️', '📢', '📣', '🔔', '📌', '📍', '⭐',
  '🌟', '✨', '✅', '☑️', '🔥', '🎉', '🎊', '🎯',
  '🚀', '💡', '🧠', '🤖', '⚙️', '🛠️', '🧪', '🔬',
  '📊', '📈', '📉', '📁', '🗂️', '📝', '📚', '📖',
  '🔗', '🌍', '🧭', '🗺️', '🏆', '🥇', '🎨', '🎵',
  '🎬', '📷', '💼', '👥', '🧑‍💻', '🎧', '📞', '✉️',
  '🎫', '🛒', '🧩', '⚡', '🌱', '☕', '❤️', '👍',
  '🙌', '🤝', '🔒', '🔑', '🛡️', '⏰', '📅', '📦',
]

const EMOJI_ENTRY_MAP = new Map(
  EMOJI_DATA_GROUPS.flatMap((group) => group.emojis).map((entry) => [entry.e, entry]),
)

export function channelEmojiEntry(emoji) {
  return EMOJI_ENTRY_MAP.get(emoji) || { e: emoji, n: emoji, k: emoji }
}

export const CHANNEL_EMOJI_GROUPS = [
  {
    id: 'popular',
    labelKey: 'channels.emojiGroups.popular',
    emojis: POPULAR_EMOJIS.map(channelEmojiEntry),
  },
  ...EMOJI_DATA_GROUPS,
]

export const CHANNEL_EMOJIS = CHANNEL_EMOJI_GROUPS.flatMap((group) =>
  group.emojis.map((entry) => entry.e),
)

// Keep this list in sync with `is_emoji_icon` in
// crates/actforce-core/src/channels/icons.rs.
const EMOJI_ALLOWED_SINGLE = new Set([
  0x00a9, 0x00ae, 0x203c, 0x2049, 0x2122, 0x2139, 0x24c2,
  0x3030, 0x303d, 0x3297, 0x3299,
])

function isEmojiCodepoint(cp) {
  return (
    (cp >= 0x1f000 && cp <= 0x1faff) ||
    (cp >= 0x2600 && cp <= 0x27bf) ||
    (cp >= 0x2300 && cp <= 0x23ff) ||
    (cp >= 0x2b00 && cp <= 0x2bff) ||
    (cp >= 0x2190 && cp <= 0x21ff) ||
    (cp >= 0x25aa && cp <= 0x25fe) ||
    (cp >= 0x2934 && cp <= 0x2935) ||
    (cp >= 0xe0020 && cp <= 0xe007f) ||
    cp === 0xfe0f ||
    cp === 0xfe0e ||
    cp === 0x200d ||
    cp === 0x20e3 ||
    EMOJI_ALLOWED_SINGLE.has(cp)
  )
}
export function isEmojiIcon(value) {
  if (typeof value !== 'string') return false
  const chars = [...value.trim()]
  if (!chars.length || chars.length > 16) return false
  let hasEmoji = false
  for (const ch of chars) {
    const cp = ch.codePointAt(0)
    if (!isEmojiCodepoint(cp)) return false
    if (![0xfe0e, 0xfe0f, 0x200d, 0x20e3].includes(cp)) hasEmoji = true
  }
  return hasEmoji
}

export function resolveChannelIconColor(color) {
  if (color && CHANNEL_ICON_COLOR_MAP.has(color)) return color
  return 'default'
}

export const DEFAULT_CHANNEL_ICON_BY_KIND = {
  chat: 'hash',
  category: 'hash',
  support: 'life-buoy',
  work: 'target',
}

export function defaultChannelIconId(kind) {
  return DEFAULT_CHANNEL_ICON_BY_KIND[kind] || 'hash'
}

export function resolveChannelIconId(kind, icon) {
  if (icon && CHANNEL_ICON_MAP.has(icon)) return icon
  return defaultChannelIconId(kind)
}
