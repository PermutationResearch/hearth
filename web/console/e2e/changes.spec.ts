import { expect, test } from "@playwright/test";
import { ALICE, PASSWORD, check, newContext, signIn } from "./support";

// The Threads plan's piece 7 in a real browser, against the stack that
// scripts/smoke-changes.sh starts: a NixOS machine with git, where a subagent
// committed on its own worktree branch and left a change uncommitted. Alice
// reads what it changed, then removes the worktree, confirming that the
// uncommitted change goes.

const CHILD = process.env.HEARTH_E2E_CHILD ?? "";
test.skip(!PASSWORD || !CHILD, "run through scripts/smoke-changes.sh");

test("what a subagent changed on its branch", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await alice.goto(`/threads/${CHILD}`);
  // The turn's changed files are in the timeline; the panel opens from it.
  await alice.getByRole("button", { name: "View changes" }).click();
  await expect(alice.getByRole("button", { name: "Changes", exact: true })).toHaveAttribute("aria-expanded", "true");
  const card = alice.locator("section", { has: alice.getByRole("heading", { name: "Changes" }) });
  await expect(card.getByText(/^hearth\/agent-/)).toBeVisible();
  await expect(card.getByText("add y")).toBeVisible();
  await expect(card.getByText("README.md").first()).toBeVisible();
  await expect(card.locator(".dl-add", { hasText: "+y" })).toBeVisible();
  await expect(card.locator(".dl-add", { hasText: "+z" })).toBeVisible();
  await check(alice, "changes");
  await alice.getByRole("button", { name: "Close the changes" }).click();
  // Finished tool calls are folded into one line.
  await expect(alice.getByText(/^1 tool call: bash/)).toBeVisible();
  await alice.goto("/machines/acme/dev/threads");
  await expect(alice.getByRole("heading", { name: "Worktrees" })).toBeVisible();
  await check(alice, "worktrees");
  await context.close();
});

test("removing a worktree asks before discarding changes", async ({ browser }) => {
  test.skip(test.info().project.name !== "desktop", "one removal per run");
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await alice.goto("/machines/acme/dev/threads");
  const trees = alice.locator("section", { has: alice.getByRole("heading", { name: "Worktrees" }) });
  await expect(trees.getByText(/1 commit, 1 file not committed/)).toBeVisible();
  await trees.getByRole("button", { name: "Remove…" }).click();
  const dialog = alice.getByRole("dialog");
  await dialog.getByRole("button", { name: "Remove", exact: true }).click();
  await expect(dialog.getByText("It has uncommitted changes. Removing it now discards them.")).toBeVisible({
    timeout: 60_000,
  });
  await check(alice, "remove-worktree");
  await dialog.getByRole("button", { name: "Discard changes and remove" }).click();
  await expect(alice.getByRole("heading", { name: "Worktrees" }), "no worktree left").toHaveCount(0, {
    timeout: 60_000,
  });
  await context.close();
});
