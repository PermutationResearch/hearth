import { defineConfig } from "@playwright/test";

// Driven by scripts/smoke-console.sh, which starts Dex, Postgres, the
// control plane and a real Firecracker host first. One worker: both
// projects share that stack, and machines take real time to boot.
const out = process.env.HEARTH_E2E_OUT ?? "e2e-out";

export default defineConfig({
  testDir: "e2e",
  outputDir: `${out}/test-results`,
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 6 * 60_000,
  expect: { timeout: 15_000 },
  reporter: [["list"]],
  use: {
    baseURL: process.env.HEARTH_URL ?? "http://127.0.0.1:8080",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    // A host with no Playwright download drives a staged Chromium instead.
    launchOptions: process.env.HEARTH_E2E_CHROME ? { executablePath: process.env.HEARTH_E2E_CHROME } : {},
  },
  projects: [
    {
      name: "desktop",
      use: { browserName: "chromium", viewport: { width: 1280, height: 800 }, colorScheme: "light" },
    },
    {
      name: "phone",
      use: {
        browserName: "chromium",
        viewport: { width: 375, height: 812 },
        deviceScaleFactor: 2,
        isMobile: true,
        hasTouch: true,
        // The desktop pass renders the light theme, this one the dark.
        colorScheme: "dark",
      },
    },
  ],
});
