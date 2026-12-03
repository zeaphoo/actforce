import { createContext, useContext } from 'react'
import { useInferenceHealth } from '../hooks/useInferenceHealth'

const InferenceHealthContext = createContext({ isReady: true, processState: 'stopped', message: '' })

export function InferenceHealthProvider({ children }) {
  const health = useInferenceHealth()
  return <InferenceHealthContext.Provider value={health}>{children}</InferenceHealthContext.Provider>
}

export function useInferenceHealthContext() {
  return useContext(InferenceHealthContext)
}
