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

// 显示 toast 的函数
export const toast = {
  success(message, duration = 3000) {
    const id = Date.now()
    toastManager.notify({ id, type: TOAST_TYPE.SUCCESS, message, duration })
    return id
  },
  
  error(message, duration = 5000) {
    const id = Date.now()
    toastManager.notify({ id, type: TOAST_TYPE.ERROR, message, duration })
    return id
  },
  
  info(message, duration = 3000) {
    const id = Date.now()
    toastManager.notify({ id, type: TOAST_TYPE.INFO, message, duration })
    return id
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
