import { User } from 'lucide-react'

const SIZE_CLASSES = {
  sm: 'h-6 w-6 text-xs',
  md: 'h-8 w-8 text-sm',
  lg: 'h-10 w-10 text-base',
  xl: 'h-16 w-16 text-xl',
  '2xl': 'h-20 w-20 text-2xl',
}

/**
 * 用户头像组件
 * - 匿名用户显示灰色头像
 * - 登录用户优先显示头像图片，否则显示首字母头像（管理员为琥珀色）
 */
export function UserAvatar({ user, size = 'md', className = '' }) {
  const sizeClass = SIZE_CLASSES[size] || SIZE_CLASSES.md
  const avatarUrl = user?.avatar_url || user?.avatarUrl || ''
  const displayName = user?.display_name || user?.login_id || 'U'

  if (!user) {
    return (
      <div className={`${sizeClass} flex shrink-0 items-center justify-center rounded-full bg-surface-2 text-muted-foreground ${className}`}>
        <User className="h-1/2 w-1/2" />
      </div>
    )
  }

  if (avatarUrl) {
    return (
      <span className={`${sizeClass} block shrink-0 overflow-hidden rounded-full bg-surface-2 ${className}`}>
        <img
          src={avatarUrl}
          alt={displayName}
          className="h-full w-full object-cover"
          draggable={false}
        />
      </span>
    )
  }

  const initial = (displayName.trim()[0] || 'U').toUpperCase()
  const isAdmin = user.role === 'admin'
  return (
    <div className={`${sizeClass} flex shrink-0 items-center justify-center rounded-full font-medium ${isAdmin ? 'bg-warning/15 text-warning' : 'bg-primary-soft text-primary-text'} ${className}`}>
      {initial}
    </div>
  )
}
