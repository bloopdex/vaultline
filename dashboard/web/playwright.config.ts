import { defineConfig } from "@playwright/test";

// The real stack (e2e/stack.ts); one worker, the tests share its accounts.
export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/stack.ts",
  workers: 1,
  retries: 0,
  timeout: 120_000,
  reporter: [["list"]],
  use: {
    baseURL: `http://127.0.0.1:${process.env.E2E_PORT ?? 18090}`,
    // CI installs Playwright's Chromium; elsewhere set E2E_CHANNEL (msedge, chrome).
    ...(process.env.E2E_CHANNEL ? { channel: process.env.E2E_CHANNEL } : {}),
    trace: "retain-on-failure",
  },
});
