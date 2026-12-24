import { svelte } from '@sveltejs/vite-plugin-svelte'
import { defaultClientConditions } from 'vite'
import { defineConfig } from 'vitest/config'

export default defineConfig({
  plugins: [svelte()],
  // Vite's own choice. Without it here, tests get the Svelte for servers, which runs no effects.
  resolve: { conditions: [...defaultClientConditions] },
  // Tauri waits for this exact port (tauri.conf.json, devUrl).
  server: { port: 5183, strictPort: true },
  clearScreen: false,
  // The oldest webview the app supports: Safari 16 on macOS 13.
  build: { target: 'safari16' },
  test: { include: ['src/**/*.test.ts'], environment: './src/dev/webview.ts' },
})
