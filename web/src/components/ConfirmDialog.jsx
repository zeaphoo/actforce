import { AlertTriangle } from 'lucide-react'
import { useI18n } from '../lib/i18n'

/**
 * 确认对话框组件
 * 用于需要用户确认的操作(如删除、重置等)
 * 
 * @param {boolean} isOpen - 是否显示对话框
 * @param {Function} onClose - 关闭对话框回调
 * @param {Function} onConfirm - 确认操作回调
 * @param {string} title - 对话框标题
 * @param {string} message - 确认消息内容
 * @param {string} confirmText - 确认按钮文本
 * @param {string} cancelText - 取消按钮文本
 * @param {string} variant - 变体类型: 'destructive'(破坏性操作) | 'warning'(警告) | 'info'(信息)
 */
export function ConfirmDialog({
  isOpen,
  onClose,
  onConfirm,
  title,
  message,
  confirmText,
  cancelText,
  variant = 'destructive',
}) {
  const { t } = useI18n()
  if (!isOpen) return null
  const heading = title || t('common.confirm')
  const confirmLabel = confirmText || t('common.confirm')
  const cancelLabel = cancelText || t('common.cancel')

  const variantStyles = {
    destructive: {
      icon: 'bg-destructive/10 text-destructive',
      button: 'bg-destructive text-destructive-foreground hover:bg-destructive/90',
    },
    warning: {
      icon: 'bg-warning/10 text-warning',
      button: 'bg-warning text-warning-foreground hover:bg-warning/90',
    },
    info: {
      icon: 'bg-primary/10 text-primary',
      button: 'bg-primary text-primary-foreground hover:bg-primary/90',
    },
  }

  const style = variantStyles[variant] || variantStyles.destructive

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      {/* 背景遮罩 */}
      <div 
        className="absolute inset-0 bg-black/60"
        onClick={onClose}
      />
      
      {/* 对话框内容 */}
      <div className="relative mx-4 w-full max-w-md rounded-lg border border-border bg-card p-4 shadow-dialog">
        <div className="flex items-start gap-3">
          <div className={`grid h-9 w-9 shrink-0 place-items-center rounded-full ${style.icon}`}>
            <AlertTriangle className="h-4 w-4" />
          </div>
          <div className="min-w-0 flex-1">
            <h3 className="mb-1 text-[14px] font-semibold text-foreground">{heading}</h3>
            <p className="text-[12px] leading-5 text-muted-foreground">{message}</p>
          </div>
        </div>
        <div className="mt-4 flex justify-end gap-2">
          <button
            type="button"
            onClick={onClose}
            className="h-7 rounded-md px-2.5 text-[12px] font-medium text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
          >
            {cancelLabel}
          </button>
          <button
            type="button"
            onClick={() => {
              onConfirm()
              onClose()
            }}
            className={`h-7 rounded-md px-2.5 text-[12px] font-medium transition-colors ${style.button}`}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  )
}
