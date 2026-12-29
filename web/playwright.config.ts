import { defineConfig } from '@playwright/test'
const desktop = !!process.env.NAINOTE_DESKTOP_TEST
export default defineConfig({
  testDir: 'tests',
  testMatch: desktop ? '**/desktop.spec.ts' : '**/*.spec.ts',
  testIgnore: desktop ? [] : ['**/desktop.spec.ts'],
  workers: 1,
  use: { channel: 'msedge', baseURL: 'http://127.0.0.1:5187', viewport: { width: 1280, height: 820 } },
  webServer: {
    command: `pnpm exec vite preview ${desktop ? '--mode desktop' : ''} --port 5187 --host 127.0.0.1`,
    url: 'http://127.0.0.1:5187',
    timeout: 45000,
  },
})
