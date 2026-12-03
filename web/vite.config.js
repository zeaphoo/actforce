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
  },
  server: {
    port: 5193,
    proxy: {
      '/api': {
        target: 'http://localhost:5020',
        changeOrigin: true,
        ws: true,
      },
    },
  },
})
