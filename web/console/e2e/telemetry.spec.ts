import { type Page, expect, test } from "@playwright/test";
import { ALICE, BOB, PASSWORD, check, newContext, signIn } from "./support";
import type { UsageSnapshot } from "../src/telemetry";

// Primary acceptance uses actual model producers, PostgreSQL and HTTP/SSE.
// No page.route()/mock responses. scripts/smoke-live-data.sh owns the stack.
test.skip(!PASSWORD || process.env.HEARTH_E2E_LIVE_DATA !== "1", "run through scripts/smoke-live-data.sh");
test.use({ actionTimeout: 15_000 });

async function post(page: Page, path: string, body: unknown): Promise<{ id: string }> {
  const result = await page.evaluate(async ({ path, body }) => {
    const csrf = (await (await fetch("/api/v1/csrf")).json()).csrf as string;
    const response = await fetch(path, { method: "POST", headers: { "x-hearth-csrf": csrf, "content-type": "application/json" }, body: JSON.stringify(body) });
    return { status: response.status, ok: response.ok, body: await response.text() };
  }, { path, body });
  expect(result.ok, `${path}: ${result.status} ${result.body}`).toBe(true);
  return JSON.parse(result.body) as { id: string };
}

async function usage(page: Page): Promise<UsageSnapshot> {
  const response = await page.request.get("/api/v1/usage?scope=me&team=acme&days=30");
  expect(response.ok()).toBe(true);
  return response.json() as Promise<UsageSnapshot>;
}

const requests = (snapshot: UsageSnapshot) => snapshot.groups.reduce((n, g) => n + g.requests, 0);

test("real scoped usage, request context and reported tasks survive replay", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  const machine = `telemetry-${test.info().project.name}`;
  await post(alice, "/api/v1/teams/acme/machines", { name: machine, image: "ubuntu", mem_mib: 1024 });
  const started = await post(alice, `/api/v1/teams/acme/machines/${machine}/threads`, {
    message: "Track the live-data acceptance", mode: "auto", workdir: "~", token_budget: 50_000,
  });
  const threadUrl = `/threads/${started.id}`;
  await alice.goto(threadUrl);
  const meter = alice.locator(".thread-context");
  await expect(meter.locator("summary")).toContainText("estimated", { timeout: 120_000 });
  await meter.locator("summary").click();
  await expect(meter.getByText(/serialized request UTF-8 bytes/)).toBeVisible();
  await expect(meter.getByText("Unknown until capacity and reserve are reported")).toBeVisible();
  await expect(meter.getByRole("meter")).toHaveCount(0);

  const progress = alice.locator(".thread-progress");
  await expect(progress.locator(":scope > summary")).toHaveText("Tasks · 1/2 reported done", { timeout: 120_000 });
  await expect(progress.getByText(/Agent-reported progress, not verified completion/)).toBeVisible();
  await expect(progress.getByText("Separate release gate remains pending")).toBeVisible();
  await expect(alice.getByText(/^Live data answer received\./)).toBeVisible();
  await expect(alice.locator(".chat-meta")).toContainText("Idle");
  await expect(meter.locator("summary")).toHaveText("Context · 240 input tokens");
  await expect(meter.getByText(/cache tokens counted once/)).toBeVisible();
  await check(alice, "live-data-thread");

  // Close the transport and reconnect to the real journal, then reload from
  // durable history. The reported checklist must never become verification.
  await context.setOffline(true);
  await expect(progress.getByRole("status")).toContainText("Progress may be stale", { timeout: 30_000 });
  await context.setOffline(false);
  await expect(progress.getByRole("status")).toHaveCount(0, { timeout: 30_000 });
  await alice.reload();
  await expect(progress.locator(":scope > summary")).toHaveText("Tasks · 1/2 reported done");
  await expect(progress.getByText("Observe real usage accounting", { exact: true })).toHaveCount(1);
  await expect(progress.getByText("Separate release gate remains pending")).toBeVisible();
  await expect(meter.locator("summary")).toHaveText("Context · 240 input tokens");

  const before = await usage(alice);
  const calls = before.calls.filter(c => c.thread === started.id);
  expect(calls).toHaveLength(2);
  expect(calls.map(c => c.input_tokens).sort((a, b) => (a ?? 0) - (b ?? 0))).toEqual([120, 240]);
  expect(calls.every(c => c.cost_micros === null), "unconfigured prices stay unknown").toBe(true);
  expect(before.budgets.some(b => b.thread === started.id && b.limit === 50_000 && b.used > 0)).toBe(true);
  const postedMessages: string[] = [];
  const record = (request: { method(): string; url(): string }) => {
    if (request.method() === "POST" && request.url().endsWith(`/threads/${started.id}/messages`)) postedMessages.push(request.url());
  };
  alice.on("request", record);
  await alice.getByRole("textbox", { name: "Message", exact: true }).fill("/usage");
  await alice.getByRole("textbox", { name: "Message", exact: true }).press("Enter");
  await expect(alice).toHaveURL(/\/usage\?team=acme$/);
  await expect(alice.getByRole("heading", { name: "Usage", exact: true })).toBeVisible();
  await expect(alice.getByRole("status")).toContainText("your calls only");
  const overview = alice.locator(".usage-overview");
  await expect(overview.locator("div").filter({ hasText: "Known cost subtotal" })).toContainText("Unknown");
  await expect(alice.getByText(/Provider quotas\/reset times and team-wide budgets are not reported/)).toBeVisible();
  await expect(alice.getByRole("heading", { name: "Thread token budgets" })).toBeVisible();
  expect(requests(await usage(alice))).toBe(requests(before));
  expect(postedMessages, "/usage is local navigation, not a thread message").toEqual([]);
  alice.off("request", record);
  await check(alice, "live-data-usage");
  await alice.getByRole("combobox", { name: /^Scope/ }).selectOption("team");
  await expect(alice.getByRole("status")).toContainText("whole team");
  await expect(overview.locator("div").filter({ hasText: /^Requests/ })).toContainText(String(requests(before)));
  const refresh = alice.getByRole("button", { name: "Refresh", exact: true });
  await refresh.click();
  await expect(refresh).toBeEnabled();
  await expect(alice.getByRole("status")).toContainText("whole team");
  expect(new URL(alice.url()).searchParams.get("scope"), "refresh preserves the authorized scope").toBe("team");


  const bobContext = await newContext(browser);
  const bob = await signIn(bobContext, BOB);
  await bob.goto("/usage?team=acme");
  await expect(bob.getByText("No calls recorded in this scope and period.")).toBeVisible();
  await expect(bob.getByRole("option", { name: "Whole team · admins only" })).toHaveJSProperty("disabled", true);
  expect((await bob.request.get("/api/v1/usage?scope=team&team=acme&days=30")).status()).toBe(403);
  await check(bob, "live-data-person-scope");
  await bob.goto("/usage?scope=team&team=acme");
  await expect(bob.getByRole("alert")).toContainText("no totals are being presented as current");
  await expect(bob.locator(".usage-overview")).toHaveCount(0);
  await check(bob, "live-data-denied-scope");
  await bobContext.close();

  // A separate real thread keeps the reported checklist proof independent of
  // memory packing. Long messages exceed the production 512-byte node limit;
  // the next turn must summarize them before its model request is assembled.
  const memory = await post(alice, `/api/v1/teams/acme/machines/${machine}/threads`, {
    message: "Prepare the memory lifecycle proof", mode: "auto", workdir: "~",
  });
  await alice.goto(`/threads/${memory.id}`);
  await expect(alice.getByText("Memory proof ready.", { exact: true })).toBeVisible();
  await expect(alice.locator(".chat-meta")).toContainText("Idle");
  async function message(text: string, answer: string) {
    const composer = alice.getByRole("textbox", { name: "Message", exact: true });
    await expect(composer).toBeEnabled();
    await composer.fill(text);
    await composer.press("Enter");
    await expect(alice.getByText(answer, { exact: true })).toBeVisible({ timeout: 120_000 });
    await expect(alice.locator(".chat-meta")).toContainText("Idle");
  }
  await message(`COMPACTION-SUCCESS-SOURCE ${"x".repeat(2000)}`, "Long source recorded.");
  await message("Use the previous long memory.", "Installed summary used.");
  await meter.locator("summary").click();
  const compaction = meter.getByRole("region", { name: "Memory compaction" });
  await expect(compaction.getByRole("heading", { name: "Memory compaction · installed" })).toBeVisible();
  await expect(compaction.getByText(/^Stored summary: [1-9]/)).toBeVisible();
  await expect(compaction.getByText(/No token reduction is inferred/)).toBeVisible();
  await check(alice, "live-data-compaction-installed");
  // Close the disclosure before typing, then inspect the final real outcome.
  await meter.locator("summary").click();
  await message(`COMPACTION-FAILURE-SOURCE ${"y".repeat(2000)}`, "Failure source recorded.");
  await message("Continue after the failed summaries.", "Fallback memory used.");
  await meter.locator("summary").click();
  await expect(compaction.getByRole("heading", { name: "Memory compaction · fallback" })).toBeVisible();
  await expect(compaction.getByText(/this is not a successful model summary/)).toBeVisible();
  await expect(compaction.getByRole("heading", { name: "Memory compaction · installed" })).toHaveCount(0);
  await check(alice, "live-data-compaction-fallback");
  await alice.reload();
  await meter.locator("summary").click();
  await expect(compaction.getByRole("heading", { name: "Memory compaction · fallback" })).toBeVisible();
  const memoryCalls = (await usage(alice)).calls.filter(c => c.thread === memory.id);
  expect(memoryCalls.filter(c => c.purpose === "turn" && c.outcome === "ok")).toHaveLength(5);
  expect(memoryCalls.filter(c => c.purpose === "compress" && c.outcome === "ok")).toHaveLength(1);
  expect(memoryCalls.filter(c => c.purpose === "compress" && c.outcome === "error")).toHaveLength(10);
  await context.close();
});
