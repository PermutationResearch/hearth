import { type Locator, expect, test } from "@playwright/test";
import { ALICE, PASSWORD, check, newContext, signIn } from "./support";

// T-D17 and C2-D3 in a real browser, against the stack that
// scripts/smoke-visuals.sh starts: the scripted model streams a reply with an
// ```svg block slowly, one with a Mermaid diagram, and calls html_render.

test.skip(!PASSWORD || !process.env.HEARTH_E2E_VISUALS, "run through scripts/smoke-visuals.sh");

/** The SVG an image shows; empty while there is no image yet. */
async function source(img: Locator): Promise<string> {
  const src = await img.getAttribute("src", { timeout: 500 }).catch(() => null);
  return decodeURIComponent((src ?? ",").split(",")[1]);
}

test("a picture is drawn while the reply streams", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await alice.goto("/machines/acme/dev/threads");
  await alice.getByLabel("Task", { exact: true }).fill("draw the build times");
  await alice.getByRole("button", { name: "Start" }).click();
  await expect(alice).toHaveURL(/\/threads\//);

  // Mid-stream: bars are drawn while the labels are still being written.
  const drawing = alice.locator("li.j-agent.streaming figure.drawing img:not([hidden])");
  const shown = () => source(drawing);
  await expect.poll(shown, { timeout: 30_000, intervals: [100] }).toContain("<rect");
  const partial = await shown();
  expect(partial, "drawn before the source was complete").not.toContain("Fri</text>");
  await alice.screenshot({ path: `${process.env.HEARTH_E2E_OUT}/screens/${test.info().project.name}/drawing-streaming.png` });

  // Done: the stored reply draws the whole picture, named by its title.
  const done = alice.locator("li.j-agent:not(.streaming) figure.drawing img:not([hidden])");
  await expect(done).toHaveAccessibleName("Build time by day", { timeout: 60_000 });
  const whole = decodeURIComponent((await done.getAttribute("src"))!.split(",")[1]);
  expect(whole).toContain("Fri</text>");
  expect(await done.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0), "the browser drew it").toBe(true);
  await expect(alice.getByText("Thursday is the slow one.")).toBeVisible();
  await check(alice, "drawing");
  await context.close();
});

test("a Mermaid diagram grows line by line, drawn by Pele", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await alice.goto("/machines/acme/dev/threads");
  await alice.getByLabel("Task", { exact: true }).fill("draw the release path");
  await alice.getByRole("button", { name: "Start" }).click();
  await expect(alice).toHaveURL(/\/threads\//);

  const growing = alice.locator("li.j-agent.streaming figure.drawing img:not([hidden])");
  await expect(growing).toHaveAccessibleName("A flowchart by the agent", { timeout: 30_000 });
  const shown = () => source(growing);
  await expect.poll(shown, { timeout: 30_000, intervals: [100] }).toContain("Tests pass?");
  const partial = await shown();
  expect(partial, "drawn before the last lines arrived").not.toContain("Fix");
  await alice.screenshot({ path: `${process.env.HEARTH_E2E_OUT}/screens/${test.info().project.name}/diagram-streaming.png` });

  const done = alice.locator("li.j-agent:not(.streaming) figure.drawing img:not([hidden])");
  await expect(done).toHaveAccessibleName("A flowchart by the agent", { timeout: 60_000 });
  const whole = decodeURIComponent((await done.getAttribute("src"))!.split(",")[1]);
  expect(whole).toContain("pele-flowchart");
  expect(whole).toContain("Fix");
  expect(await done.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth > 0), "the browser drew it").toBe(true);
  await check(alice, "diagram");
  await context.close();
});

test("a page the agent shows runs sandboxed, fits its frame, and cannot reach the network", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  const probes: string[] = [];
  alice.on("response", (r) => {
    if (r.url().includes("probe-from-render")) probes.push(r.url());
  });
  await alice.goto("/machines/acme/dev/threads");
  await alice.getByLabel("Task", { exact: true }).fill("chart the build times");
  await alice.getByRole("button", { name: "Start" }).click();
  await expect(alice).toHaveURL(/\/threads\//);

  const frame = alice.locator("li.j-render iframe");
  await expect(frame).toHaveAttribute("title", "Build times", { timeout: 30_000 });
  await expect(frame).toHaveAttribute("sandbox", "allow-scripts");
  await expect(frame, "borderless on the thread").toHaveCSS("border-top-width", "0px");
  const page = alice.frameLocator("li.j-render iframe");
  // d3, inlined by Hearth, drew the bars; the page's fetch out was refused;
  // it has no storage of this origin's; it has the theme's variables.
  await expect(page.locator("#chart rect.bar")).toHaveCount(5);
  expect(
    await (await frame.elementHandle())!
      .contentFrame()
      .then((f) => f!.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--chart-1").trim())),
  ).toMatch(/^#[0-9a-f]{6}$/);
  await expect(page.locator("#net")).toHaveText("blocked");
  await expect(page.locator("#storage")).toHaveText("no storage");
  // The agent asked for 600 px; the frame shrinks to the page's content:
  // nothing cut off below its last line, and no tall empty space.
  const inner = await (await frame.elementHandle())!.contentFrame();
  const last = await inner!.evaluate(() => Math.ceil(document.getElementById("storage")!.getBoundingClientRect().bottom));
  expect(last, "the page is shorter than the frame asked for").toBeLessThan(450);
  await expect
    .poll(async () => Number(await frame.getAttribute("height")), { timeout: 10_000 })
    .toBeGreaterThanOrEqual(last);
  expect(Number(await frame.getAttribute("height")), "fitted, not as asked").toBeLessThanOrEqual(last + 48);
  await expect(alice.getByText("Thursday is the slow one.")).toBeVisible({ timeout: 30_000 });
  await check(alice, "render");

  // A link in the page opens in a new tab; the page stays in the thread.
  const opened = alice.context().waitForEvent("page");
  await page.locator("#out").click();
  const tab = await opened;
  await tab.waitForURL(/^http:\/\/127\.0\.0\.1:8080\//);
  await tab.close();
  await expect(page.locator("#chart rect.bar")).toHaveCount(5);

  await alice.getByRole("button", { name: "Open full screen" }).click();
  const dialog = alice.getByRole("dialog", { name: "Build times" });
  await expect(dialog.locator("iframe")).toHaveAttribute("sandbox", "allow-scripts");
  await expect(alice.frameLocator("dialog iframe").locator(".bar")).toHaveCount(5);
  await alice.screenshot({ path: `${process.env.HEARTH_E2E_OUT}/screens/${test.info().project.name}/render-full.png` });
  await dialog.getByRole("button", { name: "Close" }).click();
  expect(probes, "no request left the page").toEqual([]);
  await context.close();
});

test("a reply's numeric table gets the chart it asks for", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await alice.goto("/machines/acme/dev/threads");
  await alice.getByLabel("Task", { exact: true }).fill("compare the builds");
  await alice.getByRole("button", { name: "Start" }).click();
  await expect(alice).toHaveURL(/\/threads\//);
  const chart = alice.getByRole("img", { name: "Change from 0.7.0 cold to 0.7.1 warm, by row, on a log scale" });
  await expect(chart).toBeVisible({ timeout: 30_000 });
  for (const label of ["−33%", "23× less", "+2%", "same"]) await expect(chart).toContainText(label);
  await expect(chart.locator("path.c1")).toHaveCount(6);
  await check(alice, "table-chart");
  await context.close();
});
