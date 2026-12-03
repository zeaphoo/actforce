import { createContext, useContext } from 'react'

const ExtensionsContext = createContext({})

export function ExtensionsProvider({ value, children }) {
  return <ExtensionsContext.Provider value={value || {}}>{children}</ExtensionsContext.Provider>
}

export function useExtensions() {
  return useContext(ExtensionsContext)
}
