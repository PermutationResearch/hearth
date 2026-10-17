import { expect, test } from "@playwright/test";
import { ALICE, PASSWORD, check, newContext, openSidebar, signIn } from "./support";

// Teammates phase 2 in a real browser, against the stack that
// scripts/smoke-groups.sh starts: alice addressed @reviewer in a thread, and
// an agent asked @reviewer once she allowed it.

test.skip(!PASSWORD || !process.env.HEARTH_E2E_GROUPS, "run through scripts/smoke-groups.sh");
const THREAD = process.env.HEARTH_E2E_THREAD ?? "";

test("the inbox and a thread's mentions", async ({ browser }) => {
  const context = await newContext(browser);
  const alice = await signIn(context, ALICE);
  await openSidebar(alice);
  const inboxLink = alice.getByRole("navigation", { name: "Account" }).getByRole("link", { name: /^Inbox/ });
  await expect(inboxLink).toHaveAccessibleName(/^Inbox, \d+ unread$/);
  await inboxLink.click();
  await expect(alice.getByRole("heading", { name: "Inbox" })).toBeVisible();
  await expect(alice.getByRole("link", { name: '@reviewer finished "@reviewer please look at this"' })).toBeVisible();
  await expect(alice.getByRole("link", { name: '"get a second opinion" waits for your decision' })).toBeVisible();
  await check(alice, "inbox");

  await alice.goto(`/threads/${THREAD}`);
  await expect(alice.getByText(/^To @reviewer/)).toBeVisible();
  const sent = alice.getByRole("listitem").filter({ hasText: /^Asked @reviewer/ });
  await sent.getByRole("link", { name: "its thread" }).click();
  await expect(alice.getByText("Work for")).toBeVisible();
  await alice.getByText("What @reviewer was told as it started").click();
  await expect(alice.getByText(/This ask came from a person in the thread "check the logs"/)).toBeVisible();
  await check(alice, "mention-thread");
  await context.close();
});

test("a browser notification for work finished while Hearth is open", async ({ browser }) => {
  test.skip(test.info().project.name !== "desktop", "one ask per run");
  const context = await newContext(browser);
  await context.grantPermissions(["notifications"]);
  // Record what would be shown, in place of the system's notifications.
  await context.addInitScript(() => {
    const shown: string[] = [];
    (window as unknown as { shownNotifications: string[] }).shownNotifications = shown;
    class Recorded {
      static permission = "granted";
      static requestPermission = async () => "granted";
      onclick: (() => void) | null = null;
      constructor(title: string) {
        shown.push(title);
      }
    }
    (window as unknown as { Notification: unknown }).Notification = Recorded;
  });
  const alice = await signIn(context, ALICE);
  await alice.goto("/inbox");
  await alice.getByRole("checkbox", { name: /browser notifications/ }).check();
  await alice.getByRole("button", { name: "Mark all read" }).click();
  await expect(alice.getByText("Nothing needs you.")).toBeVisible();

  await alice.goto("/teammates/acme/reviewer");
  const ask = alice.locator("section", { has: alice.getByRole("heading", { name: "Ask @reviewer" }) });
  await ask.getByLabel("What should it do?").fill("from the browser: look again");
  await ask.getByRole("button", { name: "Ask" }).click();
  await expect(ask.getByText(/^Started:/)).toBeVisible();
  // The inbox is polled every 20 s; the notification follows once the
  // reviewer has finished.
  await expect
    .poll(() => alice.evaluate(() => (window as unknown as { shownNotifications: string[] }).shownNotifications), {
      timeout: 60_000,
    })
    .toEqual(['@reviewer finished "from the browser: look again"']);
  await expect(
    alice.getByRole("navigation", { name: "Account" }).getByRole("link", { name: "Inbox, 1 unread" }),
  ).toBeVisible();
  await context.close();
});
