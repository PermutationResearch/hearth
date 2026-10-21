import { expect, test } from "@playwright/test";
import { ALICE, BOB, PASSWORD, check, newContext, openSidebar, signIn } from "./support";

// docs/plans/historical-redaction.md (slice 5) in a real browser, against the
// stack scripts/smoke-redaction.sh starts: alice is an instance admin, bob a
// member of acme. The control plane's own redaction workers do the run.

test.skip(!PASSWORD || !process.env.HEARTH_E2E_REDACTION, "run through scripts/smoke-redaction.sh");

test("an instance admin publishes a profile and its run finishes", async ({ browser }) => {
  const desktop = test.info().project.name === "desktop";
  const context = await newContext(browser);
  const page = await signIn(context, ALICE);
  await openSidebar(page);
  await page.getByRole("navigation", { name: "Workspace" }).getByRole("link", { name: "Redaction" }).click();
  await expect(page.getByRole("heading", { name: "Redaction", level: 1 })).toBeVisible();
  if (desktop) {
    // One change per stack: the desktop pass publishes, the phone pass reads.
    await expect(page.getByText("No runs yet. Publishing a profile starts one.")).toBeVisible();
    await check(page, "redaction-empty");
    await page.getByRole("button", { name: "Create the default profile" }).click();
    const profiles = page.getByRole("region", { name: "Profiles" });
    await profiles.getByRole("button", { name: "Publish" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toContainText("starts a run over everything stored, in every team");
    await check(page, "redaction-publish");
    await dialog.getByRole("button", { name: "Publish and run" }).click();
  }
  const runs = page.getByRole("list", { name: "Run list" });
  await expect(runs.getByText("Completed")).toBeVisible({ timeout: 60_000 });
  await check(page, "redaction");

  await page.getByRole("button", { name: "Choose rules…" }).click();
  await expect(page.getByRole("group", { name: "Rules" }).getByRole("checkbox").first()).toBeVisible();
  await check(page, "redaction-choose-rules");
  await page.getByRole("button", { name: "Back" }).click();

  await runs.getByRole("link", { name: "default" }).click();
  await expect(page.getByRole("heading", { name: "Run of default" })).toBeVisible();
  await expect(page.getByRole("region", { name: "Shard list" })).toBeVisible();
  await expect(page.getByText(/This run finished .* with the WAL at/)).toBeVisible();
  await check(page, "redaction-run");
  await context.close();
});

test("a person who is not an instance admin sees no Redaction", async ({ browser }) => {
  const context = await newContext(browser);
  const page = await signIn(context, BOB);
  await openSidebar(page);
  await expect(page.getByRole("navigation", { name: "Workspace" }).getByRole("link", { name: "Redaction" })).toHaveCount(0);
  await page.goto("/redaction");
  await expect(page.getByRole("alert")).toContainText("You don't have access to redaction");
  await check(page, "redaction-refused");
  await context.close();
});
