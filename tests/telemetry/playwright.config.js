import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: '.',
  testMatch: process.env.YOUDO_LOCAL_TEST ? '**/local.pw.js' : '**/dashboard.pw.js',
  outputDir: process.env.YOUDO_LOCAL_TEST ? '../../test-results/local-telemetry' : '../../test-results/telemetry',
  workers: 1,
  use: {
    baseURL: process.env.YOUDO_BASE_URL,
    launchOptions: { args: ['--ignore-certificate-errors-spki-list=' + process.env.YOUDO_TLS_PIN] },
    trace: 'off',
  },
});
