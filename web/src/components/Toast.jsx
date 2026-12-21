import { useState, useEffect } from 'react'
import { createPortal } from 'react-dom'
import { X, CheckCircle, AlertCircle, Info } from 'lucide-react'

// Toast 类型
export const TOAST_TYPE = {
  SUCCESS: 'success',
  ERROR: 'error',
  INFO: 'info',
}

// Toast 管理器
const toastManager = {
  listeners: [],
  
  subscribe(listener) {
    this.listeners.push(listener)
    return () => {
      this.listeners = this.listeners.filter(l => l !== listener)
    }
  },
  
  notify(toast) {
    this.listeners.forEach(listener => listener(toast))
  },

  dismiss(id) {
    this.listeners.forEach(listener => listener({ id, dismiss: true }))
  },
}

let nextToastId = 1

function pushToast(type, message, duration, action) {
  const id = nextToastId++
  toastManager.notify({
    id,
    type,
    message,
    duration,
    ...(action && typeof action.onClick === 'function' ? { action } : {}),
  })
  return id
}

// 显示 toast 的函数
export const toast = {
  success(message, duration = 3000, action = null) {
    return pushToast(TOAST_TYPE.SUCCESS, message, duration, action)
  },
  
  error(message, duration = 5000, action = null) {
    return pushToast(TOAST_TYPE.ERROR, message, duration, action)
  },
  
  info(message, duration = 3000, action = null) {
    return pushToast(TOAST_TYPE.INFO, message, duration, action)
  },

  undo(message, action, options = {}) {
    const duration = Number.isFinite(options.duration) ? options.duration : 6000
    return pushToast(TOAST_TYPE.INFO, message, duration, action)
  },

  dismiss(id) {
    toastManager.dismiss(id)
  },
}

// Toast 容器组件
export function ToastContainer() {
  const [toasts, setToasts] = useState([])

  useEffect(() => {
    const unsubscribe = toastManager.subscribe((event) => {
      if (event.dismiss) {
        setToasts(prev => prev.filter(t => t.id !== event.id))
        return
      }
      setToasts(prev => [...prev, event])
      
      // 自动移除
      if (event.duration > 0) {
        const id = event.id
        setTimeout(() => {
          setToasts(prev => prev.filter(t => t.id !== id))
        }, event.duration)
      }
    })
    
    return unsubscribe
  }, [])

  const removeToast = (id) => {
    setToasts(prev => prev.filter(t => t.id !== id))
  }

  if (toasts.length === 0) return null

  const getIcon = (type) => {
    switch (type) {
      case TOAST_TYPE.SUCCESS:
        return <CheckCircle className="h-4 w-4 text-success" />
      case TOAST_TYPE.ERROR:
        return <AlertCircle className="h-4 w-4 text-destructive" />
      case TOAST_TYPE.INFO:
        return <Info className="h-4 w-4 text-info" />
      default:
        return null
    }
  }

  const getStyles = (type) => {
    switch (type) {
      default:
        return 'bg-card border-border text-foreground'
    }
  }

  return createPortal(
    <div className="fixed bottom-4 right-4 z-[9999] flex w-[320px] max-w-[calc(100vw-2rem)] flex-col gap-2">
      {toasts.map((toastItem) => (
        <div
          key={toastItem.id}
          className={`flex items-start gap-2.5 rounded-lg border px-3.5 py-3 shadow-popover animate-in slide-in-from-right fade-in duration-200 ${getStyles(toastItem.type)}`}
        >
          <span className="mt-0.5 shrink-0">{getIcon(toastItem.type)}</span>
          <div className="flex-1 text-[13px] leading-5">{toastItem.message}</div>
          {toastItem.action ? (
            <button
              type="button"
              onClick={() => {
                try {
                  toastItem.action.onClick?.()
                } finally {
                  removeToast(toastItem.id)
                }
              }}
              className="shrink-0 rounded-md px-1.5 py-0.5 text-[12px] font-medium text-primary transition-colors hover:bg-surface-2"
            >
              {toastItem.action.label}
            </button>
          ) : null}
          <button
            type="button"
            onClick={() => removeToast(toastItem.id)}
            className="shrink-0 rounded-md p-1 text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground"
            aria-label="Close"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      ))}
    </div>,
    document.body
  )
}

export default toast
