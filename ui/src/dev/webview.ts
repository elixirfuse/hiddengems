import type { Environment } from 'vitest/runtime'

/**
 * Tests run the Svelte that the page runs. Vitest's own environment for Node takes the one for
 * servers, where effects never run. There is no document here either way.
 */
export default {
  name: 'webview',
  viteEnvironment: 'client',
  setup: () => ({ teardown() {} }),
} satisfies Environment
