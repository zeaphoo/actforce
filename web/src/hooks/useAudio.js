import { useCallback, useEffect, useRef, useState } from 'react'
import {
  getSoundEnabled,
  setSoundEnabled as persistSoundEnabled,
  subscribeNotificationPreferences,
} from '../lib/notification-preferences'

export const AUDIO_IDLE_SUSPEND_MS = 1000
export const AUDIO_STALE_CHIME_MS = 3000

function playTone(ctx) {
  const now = ctx.currentTime
  const freqs = [523.25, 659.25]
  for (let i = 0; i < freqs.length; i += 1) {
    const osc = ctx.createOscillator()
    const gain = ctx.createGain()
    osc.connect(gain)
    gain.connect(ctx.destination)
    osc.type = 'sine'
    osc.frequency.value = freqs[i]
    const start = now + i * 0.18
    gain.gain.setValueAtTime(0, start)
    gain.gain.linearRampToValueAtTime(0.18, start + 0.02)
    gain.gain.exponentialRampToValueAtTime(0.001, start + 0.45)
    osc.start(start)
    osc.stop(start + 0.45)
  }
}

function createAudioContext() {
  try {
    const Ctor = globalThis.AudioContext || globalThis.webkitAudioContext
    if (!Ctor) return null
    return new Ctor()
  } catch {
    return null
  }
}

/**
 * Synthesized completion chime. The context is resumed on user gestures
 * (pointerdown/keydown) and suspended when idle so no audio device stays open.
 */
export function useAudio() {
  const [soundEnabled, setSoundEnabledState] = useState(() => getSoundEnabled())
  const enabledRef = useRef(soundEnabled)
  const ctxRef = useRef(null)
  const resumingRef = useRef(0)
  const idleTimerRef = useRef(null)

  useEffect(() => {
    const sync = () => {
      const next = getSoundEnabled()
      enabledRef.current = next
      setSoundEnabledState(next)
      if (!next) ctxRef.current?.suspend?.().catch?.(() => {})
    }
    return subscribeNotificationPreferences(sync)
  }, [])

  const getCtx = useCallback(() => {
    if (ctxRef.current && ctxRef.current.state !== 'closed') return ctxRef.current
    ctxRef.current = createAudioContext()
    return ctxRef.current
  }, [])

  const scheduleIdleSuspend = useCallback((ctx) => {
    if (idleTimerRef.current) clearTimeout(idleTimerRef.current)
    idleTimerRef.current = setTimeout(() => {
      idleTimerRef.current = null
      if (resumingRef.current === 0) ctx.suspend?.().catch?.(() => {})
    }, AUDIO_IDLE_SUSPEND_MS)
  }, [])

  const runBriefly = useCallback((ctx, onRunning) => {
    resumingRef.current += 1
    const settled = () => {
      resumingRef.current = Math.max(0, resumingRef.current - 1)
      scheduleIdleSuspend(ctx)
    }
    Promise.resolve()
      .then(() => ctx.resume())
      .then(onRunning)
      .catch(() => {})
      .then(settled)
  }, [scheduleIdleSuspend])

  const unlockAudio = useCallback((force = false) => {
    if (!force && !enabledRef.current) return
    const ctx = getCtx()
    if (!ctx || ctx.state === 'running') return
    try {
      runBriefly(ctx, () => {})
    } catch {
      // Audio is best-effort.
    }
  }, [getCtx, runBriefly])

  const playDoneSound = useCallback(() => {
    if (!enabledRef.current) return
    const ctx = getCtx()
    if (!ctx) return
    const requestedAt = Date.now()
    try {
      if (ctx.state === 'running') {
        playTone(ctx)
        scheduleIdleSuspend(ctx)
        return
      }
      runBriefly(ctx, () => {
        if (!enabledRef.current) return
        if (Date.now() - requestedAt > AUDIO_STALE_CHIME_MS) return
        try {
          playTone(ctx)
        } catch {
          // Ignore synthesis failures.
        }
      })
    } catch {
      // Ignore synthesis failures.
    }
  }, [getCtx, runBriefly, scheduleIdleSuspend])

  const setEnabled = useCallback((next) => {
    const value = Boolean(next)
    enabledRef.current = value
    setSoundEnabledState(value)
    persistSoundEnabled(value)
    if (value) unlockAudio(true)
    else ctxRef.current?.suspend?.().catch?.(() => {})
  }, [unlockAudio])

  const toggle = useCallback(() => setEnabled(!enabledRef.current), [setEnabled])

  // Any click/keypress counts as the user gesture that unlocks WebAudio.
  useEffect(() => {
    if (typeof window === 'undefined') return undefined
    const onGesture = () => unlockAudio()
    window.addEventListener('pointerdown', onGesture, { capture: true, passive: true })
    window.addEventListener('keydown', onGesture, { capture: true })
    return () => {
      window.removeEventListener('pointerdown', onGesture, { capture: true })
      window.removeEventListener('keydown', onGesture, { capture: true })
      if (idleTimerRef.current) {
        clearTimeout(idleTimerRef.current)
        idleTimerRef.current = null
      }
    }
  }, [unlockAudio])

  return {
    soundEnabled,
    setSoundEnabled: setEnabled,
    toggleSound: toggle,
    playDoneSound,
    unlockAudio,
  }
}

export default useAudio
