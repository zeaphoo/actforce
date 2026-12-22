import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import path from 'path'

// Baseline: Chrome 84+ (desktop shell uses a modern webview).
// ActForce-Super still runs its own legacy build for older embedded browsers.
export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: {
      '@': path.resolve(__dirname, './src'),
    },
  },
  optimizeDeps: {
    // react-syntax-highlighter (used by @actforce/chat-ui markdown) pulls in the
    // CommonJS lowlight; it must be pre-bundled or the browser gets
    // "does not provide an export named 'default'".
    include: ['lowlight'],
  },
  build: {
    target: 'chrome84',
    rollupOptions: {
      onwarn(warning, warn) {
        // @glideapps/glide-data-grid ships a misplaced /*#__PURE__*/ comment
        // that Rollup strips; suppress only that upstream warning.
        if (
          warning.code === 'INVALID_ANNOTATION' &&
          warning.id?.includes('@glideapps/glide-data-grid')
        ) {
          return
        }
        warn(warning)
      },
    },
  },
  server: {
    port: 5193,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:5020',
        changeOrigin: true,
        ws: true,
      },
      // The agent stream bus lives at the root `/stream`, not under `/api`.
      '/stream': {
        target: 'http://127.0.0.1:5020',
        ws: true,
      },
    },
  },
})
