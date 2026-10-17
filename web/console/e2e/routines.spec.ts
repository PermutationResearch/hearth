import { expect, test } from "@playwright/test";
import { ALICE, PASSWORD, check, newContext, signIn } from "./support";

// The Threads plan's piece 8 in a real browser, against the stack that
// scripts/smoke-routines.sh starts: the routine `logger` fired on its minute,
// was paused, and was run by hand.

test.skip(!PASSWORD || !process.env.HEARTH_E2E_ROUTINES, "run through scripts/smoke-routines.sh");

const card = (page: import("@playwright/test").Page) =>
  page.locator("section", { has: page.getByRole("heading", { name: "Routines" }) });

test("a routine and the thread it started", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await alice.goto("/machines/acme/dev/threads");
  const routines = card(alice);
  await expect(routines.getByText("logger", { exact: true })).toBeVisible();
  await expect(routines.getByText("paused", { exact: true })).toBeVisible();
  await expect(routines.getByText(/Runs as alice@example.test/)).toBeVisible();
  await expect(routines.getByText(/by alice@example.test/), "the last firing was run by hand").toBeVisible();
  await check(alice, "routines");
  await routines.getByRole("link", { name: /^logger · / }).click();
  await expect(alice.getByText("Started by the routine")).toBeVisible();
  await check(alice, "routine-thread");
  await context.close();
});

test("an editor adds, pauses, resumes and removes a routine", async ({ browser }) => {
  test.skip(test.info().project.name !== "desktop", "one change per run");
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await alice.goto("/machines/acme/dev/threads");
  const routines = card(alice);
  await routines.getByRole("button", { name: "New routine" }).click();
  const form = routines.getByRole("form", { name: "New routine" });
  await form.getByLabel("Name").fill("weekly");
  await form.getByLabel("Schedule").fill("0 9 * * 1");
  await form.getByLabel("Time zone").fill("Europe/Paris");
  await form.getByLabel("Task").fill("summarise the week");
  await check(alice, "routine-form");
  await form.getByRole("button", { name: "Add routine" }).click();
  const row = routines.getByRole("listitem").filter({ hasText: "weekly" });
  await expect(row.getByText(/^next in/)).toBeVisible();
  await expect(row.getByText("(Europe/Paris)")).toBeVisible();
  await row.getByRole("button", { name: "Pause" }).click();
  await expect(row.getByText("paused", { exact: true })).toBeVisible();
  await row.getByRole("button", { name: "Resume" }).click();
  await expect(row.getByText(/^next in/)).toBeVisible();
  await row.getByRole("button", { name: "Remove…" }).click();
  const dialog = alice.getByRole("dialog", { name: "Remove weekly" });
  await check(alice, "remove-routine");
  await dialog.getByRole("button", { name: "Remove", exact: true }).click();
  await expect(routines.getByText("weekly", { exact: true })).toHaveCount(0);
  await context.close();
});
