import { type Browser, type Page, expect, test } from "@playwright/test";
import { mkdirSync, readFileSync } from "node:fs";
import { type Server, createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { join } from "node:path";

// html_render pages as static snapshots (docs/plans/html-render-static-snapshots.md),
// in a real browser, with no stack: this spec serves the frame and the
// snapshot itself, under the console's own sandbox (HtmlRenderFrame.tsx) and
// the control plane's own CSP (renders.rs), both read from their sources.
//
// P3: a hostile snapshot, as if the sanitizer had let everything through,
// runs no script and loads nothing; each layer is removed in turn to show
// which one holds what, and with both removed the script runs.
// P6: snapshots drawn by a real Chromium at both widths
// (tests/render_samples.rs, run first into HEARTH_RENDER_SAMPLES),
// screenshotted light and dark: the desktop drawing inline and full screen,
// the phone drawing inline at a phone's width.
//
//   HEARTH_E2E_CHROME=<chrome> [HEARTH_RENDER_SAMPLES=<dir>] npx playwright test e2e/static-render.spec.ts --project desktop

const chrome = process.env.HEARTH_E2E_CHROME;
if (chrome) test.use({ launchOptions: { executablePath: chrome } });

const OUT = process.env.HEARTH_E2E_OUT ?? "e2e-out";
const SAMPLES = process.env.HEARTH_RENDER_SAMPLES;

/** The frame's sandbox, as HtmlRenderFrame.tsx grants it. */
const SANDBOX = /export const STATIC_SANDBOX = "([^"]+)"/.exec(
  readFileSync(new URL("../src/components/HtmlRenderFrame.tsx", import.meta.url), "utf8"),
)![1];

/** A snapshot's CSP, as renders.rs sends it (a Rust string with `\` line
 * continuations). */
const CSP = /pub const STATIC_CSP: &str = "((?:[^"\\]|\\\n)+)";/
  .exec(readFileSync(new URL("../../../crates/hearth-control/src/renders.rs", import.meta.url), "utf8"))![1]
  .replace(/\\\n\s*/g, "");

/** Everything a snapshot could do if the sanitizer kept it. */
const HOSTILE = `<!doctype html><html><head>
<meta http-equiv="refresh" content="1;url=/hit?refresh">
<link rel="stylesheet" href="/hit?css">
<style>body { background: url(/hit?background); }</style>
</head><body>
<p id="text">a page</p>
<script>document.body.dataset.ran = "script"; fetch("/hit?fetch");</script>
<img src="x" onerror="document.body.dataset.ran = 'onerror'">
<img src="/hit?img">
<svg onload="document.body.dataset.ran = 'svg-onload'"><circle r="1"/></svg>
<iframe srcdoc="<script>parent.document.body.dataset.ran = 'nested'</script>"></iframe>
<form action="/hit" method="get"><input type="hidden" name="form" value="1"><button id="submit">submit</button></form>
<a id="js" href="javascript:document.body.dataset.ran = 'javascript-url'">js</a>
<a id="out" href="/hit?popup" target="_blank" rel="noopener noreferrer">out</a>
</body></html>`;

type Layers = { sandbox: boolean; csp: boolean };

let server: Server;
let base = "";
const hits: string[] = [];
let layers: Layers = { sandbox: true, csp: true };

test.beforeAll(async () => {
  server = createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://x");
    if (url.pathname === "/hit") {
      hits.push(url.search.slice(1));
      res.end("hit");
    } else if (url.pathname === "/frame") {
      // The console's frame: its sandbox, or, without that layer, one that
      // grants scripts (the pre-10-20 frame).
      const sandbox = layers.sandbox ? SANDBOX : `allow-scripts ${SANDBOX}`;
      res.setHeader("content-type", "text/html; charset=utf-8");
      res.end(`<!doctype html><body style="margin:0"><iframe id="f" sandbox="${sandbox}" src="/snapshot" width="728" height="400" style="border:0"></iframe></body>`);
    } else if (url.pathname === "/snapshot") {
      res.setHeader("content-type", "text/html; charset=utf-8");
      if (layers.csp) res.setHeader("content-security-policy", CSP);
      res.end(HOSTILE);
    } else if (url.pathname.startsWith("/sample/") && SAMPLES) {
      res.setHeader("content-type", "text/html; charset=utf-8");
      res.setHeader("content-security-policy", CSP);
      res.end(readFileSync(join(SAMPLES, url.pathname.slice("/sample/".length).replace(/[^a-z0-9-.]/g, ""))));
    } else if (url.pathname === "/layout" && SAMPLES) {
      // The thread column (728 px on a desktop, the screen less 16 px
      // gutters on a phone), or the full-screen dialog's 78vh frame.
      const name = url.searchParams.get("name") ?? "";
      const height = Number(url.searchParams.get("height"));
      const full = url.searchParams.get("full") === "1";
      const bg = url.searchParams.get("scheme") === "dark" ? "#060606" : "#ffffff";
      const frame = full
        ? `<iframe id="f" sandbox="${SANDBOX}" src="/sample/${name}" style="display:block;width:100%;height:78vh;border:0"></iframe>`
        : `<div style="max-width:728px;margin:24px auto;padding:0 16px"><iframe id="f" sandbox="${SANDBOX}" src="/sample/${name}" height="${height}" style="display:block;width:100%;border:0"></iframe></div>`;
      res.setHeader("content-type", "text/html; charset=utf-8");
      res.end(`<!doctype html><html style="background:${bg}"><body style="margin:0">${frame}</body></html>`);
    } else {
      res.statusCode = 404;
      res.end();
    }
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

test.afterAll(async () => {
  await new Promise((done) => server.close(done));
});

/** Load the hostile snapshot with `use` layers, try what a reader could
 * trigger, and report what ran and what was requested. */
async function attack(browser: Browser, use: Layers) {
  layers = use;
  hits.length = 0;
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(`${base}/frame`);
  const frame = page.frameLocator("#f");
  await expect(frame.locator("#text")).toHaveText("a page");
  const ranAt = () => frame.locator("body").getAttribute("data-ran", { timeout: 1_000 }).catch(() => null);
  // Read before anything may navigate the frame away.
  const ranOnLoad = await ranAt();
  const popup = page.waitForEvent("popup", { timeout: 5_000 }).catch(() => null);
  await frame.locator("#out").click({ timeout: 2_000 }).catch(() => {});
  const opened = await popup;
  await frame.locator("#js").click({ timeout: 2_000 }).catch(() => {});
  const ranOnClick = await ranAt();
  await frame.locator("#submit").click({ timeout: 2_000 }).catch(() => {});
  await page.waitForTimeout(2_000); // past the meta refresh's one second
  const ran = ranOnLoad ?? ranOnClick;
  const automatic = hits.filter((h) => h !== "popup");
  await context.close();
  return { ran, automatic, popup: opened !== null };
}

test.describe("P3: a hostile snapshot in the reader's frame", () => {
  test("with the sandbox and the CSP, nothing runs and nothing loads; links still open a new tab", async ({ browser }) => {
    expect(SANDBOX).toBe("allow-popups allow-popups-to-escape-sandbox");
    expect(CSP).toContain("script-src 'none'");
    const r = await attack(browser, { sandbox: true, csp: true });
    expect(r.ran, "no script, handler, javascript: URL or nested frame ran").toBeNull();
    expect(r.automatic, "no load, refresh, fetch or form submission").toEqual([]);
    expect(r.popup, "a link opens in a new tab").toBe(true);
  });

  test("with the sandbox alone, nothing runs, but the CSP is what stops loads", async ({ browser }) => {
    const r = await attack(browser, { sandbox: true, csp: false });
    expect(r.ran).toBeNull();
    expect(r.automatic.filter((h) => ["fetch", "form=1", "refresh"].includes(h))).toEqual([]);
    // Recorded, not required: which loads the sandbox alone lets through.
    test.info().annotations.push({ type: "loads without the CSP", description: r.automatic.join(", ") || "none" });
  });

  test("with the CSP alone, against a frame that grants scripts, nothing runs and nothing loads", async ({ browser }) => {
    const r = await attack(browser, { sandbox: false, csp: true });
    expect(r.ran).toBeNull();
    expect(r.automatic).toEqual([]);
  });

  test("red: with neither, the script runs and reaches the network", async ({ browser }) => {
    const r = await attack(browser, { sandbox: false, csp: false });
    expect(r.ran, "the proof can see a script run").not.toBeNull();
    expect(r.automatic, "and see it reach the network").toContain("fetch");
  });
});

test.describe("P6: drawn samples, light and dark", () => {
  test.skip(!SAMPLES, "set HEARTH_RENDER_SAMPLES (tests/render_samples.rs writes it)");

  const heights: Record<string, number> = SAMPLES ? JSON.parse(readFileSync(join(SAMPLES, "heights.json"), "utf8")) : {};
  const layouts = [
    // The drawing each frame shows (HtmlRenderFrame's drawnWidth).
    { name: "desktop", viewport: { width: 1280, height: 900 }, full: false, drawn: 728 },
    { name: "phone", viewport: { width: 375, height: 812 }, full: false, drawn: 320 },
    { name: "full", viewport: { width: 1280, height: 900 }, full: true, drawn: 728 },
  ];

  for (const sample of ["chart", "dashboard", "diagram"]) {
    for (const scheme of ["light", "dark"] as const) {
      test(`${sample}, ${scheme}`, async ({ browser }) => {
        const dir = join(OUT, "screens", "static-render");
        mkdirSync(dir, { recursive: true });
        for (const layout of layouts) {
          const key = `${sample}-${scheme}-${layout.drawn}`;
          const context = await browser.newContext({ viewport: layout.viewport, colorScheme: scheme, deviceScaleFactor: 2 });
          const page: Page = await context.newPage();
          await page.goto(
            `${base}/layout?name=${key}.html&height=${heights[key]}&scheme=${scheme}&full=${layout.full ? 1 : 0}`,
          );
          const frame = page.frameLocator("#f");
          await expect(frame.locator("body")).not.toBeEmpty();
          await expect(frame.locator("script")).toHaveCount(0);
          if (sample === "chart") {
            const bars = frame.locator("svg#chart rect");
            await expect(bars).toHaveCount(5);
            // Thursday's bar, drawn to its full height by the transition.
            expect(Number(await bars.nth(3).getAttribute("height"))).toBeGreaterThan(100);
          }
          await page.screenshot({ path: join(dir, `${layout.name}-${sample}-${scheme}.png`), fullPage: true });
          await context.close();
        }
      });
    }
  }
});
