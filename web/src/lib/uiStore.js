import { create } from 'zustand'
import { persist } from 'zustand/middleware'

/**
 * Small UI-only store shared across the shell, chat, and preview panes.
 * Never store messages or server state here.
 */
const useUiStore = create(
  persist(
    (set) => ({
      artifact: null,
      diff: null,
      openArtifact: (artifact) => set({ artifact: artifact || null, diff: null }),
      closeArtifact: () => set({ artifact: null }),
      openDiff: (diff) => {
        if (!diff) {
          set({ diff: null })
          return
        }
        set({
          diff: {
            ...diff,
            nonce: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
          },
          artifact: null,
        })
      },
      closeDiff: () => set({ diff: null }),

      subagentViewer: null,
      openSubagent: (target) => {
        if (!target) {
          set({ subagentViewer: null })
          return
        }
        const normalized = typeof target === 'string'
          ? { sessionId: target }
          : target
        if (!normalized?.sessionId) return
        set({
          subagentViewer: {
            ...normalized,
            sessionId: String(normalized.sessionId),
            nonce: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
          },
        })
      },
      closeSubagent: () => set({ subagentViewer: null }),

      sidebarCollapsed: false,
      toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
      setSidebarCollapsed: (collapsed) => set({ sidebarCollapsed: Boolean(collapsed) }),
    }),
    {
      name: 'actforce-ui',
      partialize: (state) => ({ sidebarCollapsed: state.sidebarCollapsed }),
    },
  ),
)

export default useUiStore
