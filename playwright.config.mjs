import { defineConfig } from '@playwright/test';
export default defineConfig({
  testDir: './tests/ui',
  outputDir: './test-results/ui',
  testMatch: '**/*.spec.mjs',
  testIgnore: '**/*.integration.spec.mjs',
  timeout: 30000,
  workers: 1,
  retries: 0,
  reporter: process.env.CI ? [['github'], ['list']] : 'list',
  use: {
    baseURL: 'http://127.0.0.1:8787',
    viewport: { width: 1360, height: 920 },
    // Fixed UTC+08:00 offset for deterministic date-boundary fixtures.
    timezoneId: 'Etc/GMT-8',
    colorScheme: 'light',
    trace: 'retain-on-failure',
    launchOptions: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE ? { executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE } : {}
  },
  webServer: {
    command: 'node tests/ui/serve.mjs',
    url: 'http://127.0.0.1:8787',
    reuseExistingServer: false
  }
});
