import { useState, useEffect, useRef, useCallback } from 'react'
import { getInferenceHealth } from '../lib/api'

const POLL_INTERVAL = 5000
// Only starting/transitional process states are worth polling. Once the
// process is stopped/failed or ready there is nothing to wait for, so the
// hook must not keep hitting /api/inference/health forever.
const TRANSITIONAL_STATES = new Set(['starting', 'warming_up', 'restarting'])

function isReadyPayload(data) {
  return Boolean(data?.is_ready || data?.ready)
}

export function useInferenceHealth() {
  const [isReady, setIsReady] = useState(true) // 默认 true 避免闪烁
  const [processState, setProcessState] = useState('stopped') // stopped/starting/warming_up/running/restarting/failed
  const [message, setMessage] = useState('')
  const [checking, setChecking] = useState(false)
  const timerRef = useRef(null)
  const mountedRef = useRef(true)
  const requestRef = useRef(0)

  const check = useCallback(async () => {
    const requestId = ++requestRef.current
    setChecking(true)
    try {
      const data = await getInferenceHealth()
      if (!mountedRef.current || requestId !== requestRef.current) return null
      setIsReady(isReadyPayload(data))
      setProcessState(data.process_state || 'stopped')
      setMessage(data.message || '')
      return data
    } catch {
      if (!mountedRef.current || requestId !== requestRef.current) return null
      setIsReady(false)
      setMessage('无法连接到推理引擎')
      return null
    } finally {
      if (mountedRef.current && requestId === requestRef.current) setChecking(false)
    }
  }, [])

  useEffect(() => {
    mountedRef.current = true
    let cancelled = false

    const schedule = (data) => {
      clearTimeout(timerRef.current)
      if (cancelled || !mountedRef.current || !data) return
      const state = String(data.process_state || '').toLowerCase()
      if (isReadyPayload(data) || !TRANSITIONAL_STATES.has(state)) return
      timerRef.current = setTimeout(async () => {
        const next = await check()
        if (!cancelled) schedule(next)
      }, POLL_INTERVAL)
    }

    const runCheck = async () => {
      const data = await check()
      if (!cancelled) schedule(data)
    }

    void runCheck()

    // Re-check once when the tab becomes visible again; do not poll in the
    // background while the user is away or on every window focus event.
    const onVisibility = () => {
      if (document.visibilityState === 'visible') void runCheck()
    }
    document.addEventListener('visibilitychange', onVisibility)

    return () => {
      cancelled = true
      mountedRef.current = false
      requestRef.current += 1
      clearTimeout(timerRef.current)
      document.removeEventListener('visibilitychange', onVisibility)
    }
  }, [check])

  return { isReady, processState, message, checking, recheck: check }
}
