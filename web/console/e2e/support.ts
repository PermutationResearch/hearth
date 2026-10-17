import AxeBuilder from "@axe-core/playwright";
import { type Browser, type BrowserContext, type Page, expect, test } from "@playwright/test";
import { mkdirSync } from "node:fs";

// Helpers shared by the end-to-end specs, run against the real stack that
// scripts/smoke-console.sh or scripts/smoke-changes.sh starts.

export const PASSWORD = process.env.HEARTH_E2E_PASSWORD ?? "";
export const OUT = process.env.HEARTH_E2E_OUT ?? "e2e-out";
export const ALICE = "alice@example.test";
export const BOB = "bob@example.test";
export const BOOT = 120_000;

export async function signIn(context: BrowserContext, email: string): Promise<Page> {
  const page = await context.newPage();
  await page.goto("/");
  // Signed out, the console sends the browser to the identity provider.
  await page.locator('input[name="login"]').fill(email);
  await page.locator('input[name="password"]').fill(PASSWORD);
  await page.locator('button[type="submit"]').click();
  await expect(page.getByRole("heading", { name: "Overview" })).toBeVisible();
  return page;
}

/** On a phone the sidebar is a drawer: open it before using its links. */
export async function openSidebar(page: Page) {
  const menu = page.getByRole("button", { name: /^Menu/ });
  if (await menu.isVisible()) {
    await menu.click();
    await expect(page.getByRole("navigation", { name: "Workspace" })).toBeVisible();
  }
}

/** Accessibility scan, sideways-scroll check and a screenshot of what is on screen. */
export async function check(page: Page, name: string) {
  const project = test.info().project.name;
  await page.waitForLoadState("networkidle");
  // A page an agent rendered (html_render) is its content, not the console's.
  const scan = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
    .exclude(".render iframe")
    .analyze();
  const problems = scan.violations.map(
    (v) => `${v.id} (${v.impact}): ${v.help}\n    ${v.nodes.map((n) => n.target.join(" ")).join("\n    ")}`,
  );
  expect(problems, `axe on ${name}`).toEqual([]);
  // Against the configured width: with mobile emulation the browser widens
  // window.innerWidth to fit content that overflows, which hid a header that
  // ran past the edge of a phone.
  const viewport = page.viewportSize()?.width ?? 0;
  const width = await page.evaluate(() => document.documentElement.scrollWidth);
  expect(width, `${name} scrolls sideways (${width} > ${viewport})`).toBeLessThanOrEqual(viewport);
  mkdirSync(`${OUT}/screens/${project}`, { recursive: true });
  await page.screenshot({ path: `${OUT}/screens/${project}/${name}.png`, fullPage: true });
}

export async function newContext(browser: Browser): Promise<BrowserContext> {
  const project = test.info().project.use;
  return browser.newContext({
    baseURL: project.baseURL,
    viewport: project.viewport,
    deviceScaleFactor: project.deviceScaleFactor,
    isMobile: project.isMobile,
    hasTouch: project.hasTouch,
    colorScheme: project.colorScheme,
  });
}

