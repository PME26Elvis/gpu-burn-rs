import { defineConfig } from '@playwright/test';
import base from './playwright.config.mjs';
export default defineConfig({
  ...base,
  outputDir: './test-results/integration',
  testMatch: '**/*.integration.spec.mjs',
  testIgnore: [],
  use: {...base.use, baseURL: 'http://127.0.0.1:8788'},
  webServer: {
    command: 'node tests/ui/live-server.mjs',
    url: 'http://127.0.0.1:8788',
    reuseExistingServer: false,
    timeout: 45000
  }
});
