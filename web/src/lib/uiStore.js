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
      openArtifact: (artifact) => set({ artifact: artifact || null }),
      closeArtifact: () => set({ artifact: null }),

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
