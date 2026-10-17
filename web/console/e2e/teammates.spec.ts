import { expect, test } from "@playwright/test";
import { ALICE, PASSWORD, check, newContext, openSidebar, signIn } from "./support";

// docs/plans/teammates.md in a real browser, against the stack that
// scripts/smoke-teammates.sh starts: @scribe lives on acme/dev and has done
// two asks, alice's and bob's.

test.skip(!PASSWORD || !process.env.HEARTH_E2E_TEAMMATES, "run through scripts/smoke-teammates.sh");

test("a teammate, its inbox and its work", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await openSidebar(alice);
  await alice.getByRole("navigation", { name: "Workspace" }).getByRole("link", { name: "Teammates" }).click();
  await expect(alice.getByRole("heading", { name: "Teammates" })).toBeVisible();
  const card = alice.getByRole("listitem").filter({ has: alice.getByRole("link", { name: "@scribe" }) });
  await expect(card.getByText("Idle")).toBeVisible();
  await expect(card.getByText(/^You keep \/root\/notes.txt/)).toBeVisible();
  await check(alice, "teammates");
  await card.getByRole("link", { name: "@scribe" }).click();
  await expect(alice.getByRole("heading", { name: "@scribe" })).toBeVisible();
  const work = alice.locator("section", { has: alice.getByRole("heading", { name: "Recent work" }) });
  await expect(work.getByRole("link", { name: "note first" })).toBeVisible();
  await expect(work.getByText(/for bob@example.test/)).toBeVisible();
  await check(alice, "teammate");
  await context.close();
});

test("asking from the browser starts a thread that says whose work it is", async ({ browser }) => {
  test.skip(test.info().project.name !== "desktop", "one ask per run");
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await alice.goto("/teammates/acme/scribe");
  const ask = alice.locator("section", { has: alice.getByRole("heading", { name: "Ask @scribe" }) });
  await ask.getByLabel("What should it do?").fill("from the browser: say hello");
  await ask.getByRole("button", { name: "Ask" }).click();
  await ask.getByRole("link", { name: /^from the browser/ }).click();
  await expect(alice.getByText("Work for")).toBeVisible();
  await expect(alice.getByText("hello from the browser ask")).toBeVisible({ timeout: 60_000 });
  await alice.getByText("What @scribe was told as it started").click();
  await expect(alice.getByText(/"note second" \(idle\): noted second/)).toBeVisible();
  await check(alice, "teammate-thread");
  await context.close();
});
