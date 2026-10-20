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

test("active HTML rendering is refused without issuing network probes", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  const probes: string[] = [];
  alice.on("request", request => {
    if (request.url().includes("probe-from-render")) probes.push(request.url());
  });
  await alice.goto("/machines/acme/dev/threads");
  await alice.getByLabel("Task", { exact: true }).fill("chart the build times");
  await alice.getByRole("button", { name: "Start" }).click();
  await expect(alice).toHaveURL(/\/threads\//);
  const call = alice.locator("li.j-call").filter({ hasText: "Build times" });
  await expect(call.locator("summary")).toBeVisible({ timeout: 30_000 });
  await call.locator("summary").click();
  await expect(call).toContainText("Active HTML rendering is disabled");
  await expect(alice.locator("li.j-render iframe")).toHaveCount(0);
  expect(probes, "refused HTML cannot issue a network probe").toEqual([]);
  await check(alice, "render-refused");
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
