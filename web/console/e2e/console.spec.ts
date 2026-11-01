import { type Page, expect, test } from "@playwright/test";
import { ALICE, BOB, BOOT, PASSWORD, check, newContext, openSidebar, signIn } from "./support";

// The console plan's "done means" flow, against the real stack that
// scripts/smoke-console.sh starts: alice (team owner) and bob (member) sign
// in through Dex; alice creates, starts and shares a machine; bob starts it;
// alice revokes and bob's page loses it; the audit log has it all; signing
// out ends the session. Every page gets an axe scan, a no-sideways-scroll
// check and a screenshot. The phone project runs the same flow at 375 px.

test.skip(!PASSWORD, "run through scripts/smoke-console.sh");



test("the done-means flow", async ({ browser, playwright }) => {
  const machine = `dev-${test.info().project.name}`;
  const machineUrl = `/machines/acme/${machine}`;

  // --- alice signs in, creates a machine and starts it ---------------------
  const aliceContext = await newContext(browser);
  const alice = await signIn(aliceContext, ALICE);
  await check(alice, "overview");

  await openSidebar(alice);
  await check(alice, "sidebar");
  await alice.getByRole("navigation", { name: "Workspace" }).getByRole("link", { name: "Machines" }).click();
  await expect(alice.getByRole("heading", { name: "Machines" })).toBeVisible();
  await check(alice, "machines");

  await alice.getByRole("button", { name: "New machine" }).click();
  const create = alice.getByRole("dialog", { name: "New machine" });
  await expect(create.getByLabel("Image")).toHaveValue("ubuntu");
  await check(alice, "create-dialog");
  await create.getByLabel("Name").fill(machine);
  await create.getByLabel("Memory (MiB)").fill("512");
  await create.getByRole("button", { name: "Create" }).click();
  await expect(alice).toHaveURL(machineUrl);

  await alice.getByRole("button", { name: "Start", exact: true }).click();
  await expect(alice.getByRole("status", { name: "Machine state" }).getByText("Running")).toBeVisible({ timeout: BOOT });

  // --- she logs in as herself; only an owner may re-provision and start -----
  // Each machine section is a tab of its own.
  const sections = alice.getByRole("navigation", { name: "Machine sections" });
  await sections.getByRole("link", { name: "Connect" }).click();
  const connect = alice.getByRole("region", { name: "Connect" });
  await expect(connect.locator("code", { hasText: /^alice$/ }), "the login is hers, not root").toBeVisible();
  await expect(connect.getByRole("link", { name: "Open in VS Code" })).toHaveAttribute("href", /\/home\/alice$/);
  await sections.getByRole("link", { name: "Accounts" }).click();
  const aliceRow = alice.getByRole("region", { name: "Accounts" }).getByRole("row").filter({ hasText: "alice" });
  await expect(aliceRow).toContainText("active");
  await expect(aliceRow.getByRole("checkbox"), "guest accounts have no privilege grant control").toHaveCount(0);
  const reprovision = alice.getByRole("button", { name: "Re-provision accounts and start" });
  await expect(reprovision, "re-provisioning must never stop a running guest").toBeDisabled();
  await alice.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(alice.getByRole("status", { name: "Machine state" }).getByText("Stopped")).toBeVisible({ timeout: BOOT });
  await expect(reprovision).toBeEnabled();
  const reconfigured = alice.waitForResponse((r) => r.url().endsWith(`/machines/${machine}/accounts/reprovision`) && r.request().method() === "POST");
  await reprovision.click();
  const response = await reconfigured;
  expect(response.ok()).toBe(true);
  expect(response.request().postData(), "the explicit action has no request body").toBeNull();
  await expect(alice.getByRole("status", { name: "Machine state" }).getByText("Running")).toBeVisible({ timeout: BOOT });
  await expect(aliceRow).toContainText("active");
  await expect(reprovision).toBeDisabled();
  await check(alice, "machine-detail");

  // --- alice shares it with bob, then stops it so bob can start it ---------
  await alice.getByRole("button", { name: "Share" }).click();
  const share = alice.getByRole("dialog", { name: `Share ${machine}` });
  await share.getByLabel("Email", { exact: true }).fill(BOB);
  await share.getByLabel("Role", { exact: true }).selectOption("editor");
  await share.getByRole("button", { name: "Share", exact: true }).click();
  await expect(share.getByLabel(`Role for ${BOB}`)).toHaveValue("editor");
  await check(alice, "share-dialog");
  await share.getByRole("button", { name: "Done" }).click();

  await alice.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(alice.getByRole("status", { name: "Machine state" }).getByText("Stopped")).toBeVisible({ timeout: BOOT });

  // --- bob, in his own browser, sees it and starts it ----------------------
  const bobContext = await newContext(browser);
  const bob = await signIn(bobContext, BOB);
  await expect(bob.getByRole("link", { name: machine, exact: true })).toBeVisible();
  await bob.getByRole("link", { name: machine, exact: true }).click();
  await expect(bob.locator(".facts").getByText("editor")).toBeVisible();
  await expect(bob.getByRole("button", { name: "Share" }), "an editor cannot share").toHaveCount(0);
  await bob.getByRole("button", { name: "Start", exact: true }).click();
  await expect(bob.getByRole("status", { name: "Machine state" }).getByText("Running")).toBeVisible({ timeout: BOOT });
  await bob.getByRole("navigation", { name: "Machine sections" }).getByRole("link", { name: "Accounts" }).click();
  const accounts = bob.getByRole("region", { name: "Accounts" });
  await expect(accounts.getByRole("row").filter({ hasText: "bob" }), "bob's account was written at his start").toContainText("active");
  await expect(accounts.getByRole("row").filter({ hasText: "alice" })).toContainText("active");
  await expect(accounts.getByRole("checkbox"), "no guest privilege grants exist").toHaveCount(0);
  await expect(accounts.getByRole("button", { name: "Re-provision accounts and start" }), "an editor cannot re-provision").toHaveCount(0);
  await check(bob, "bob-machine-detail");
  await bob.goto("/machines/acme");
  await expect(bob.getByRole("article", { name: machine, exact: true })).toBeVisible();

  // --- alice revokes; bob's open page loses it without a reload -------------
  await alice.reload();
  await alice.getByRole("button", { name: "Share" }).click();
  await alice.getByRole("dialog", { name: `Share ${machine}` }).getByRole("button", { name: `Revoke ${BOB}` }).click();
  await expect(alice.getByRole("dialog").getByText(BOB)).toHaveCount(0);
  await alice.getByRole("dialog").getByRole("button", { name: "Done" }).click();
  await expect(bob.getByRole("article", { name: machine, exact: true }), "the list polls and drops the machine").toHaveCount(0, { timeout: 30_000 });
  await check(bob, "bob-machines-after-revoke");
  await bobContext.close();

  // --- the audit log shows what happened ------------------------------------
  await alice.goto(`/audit/acme?machine=${machine}`);
  const log = alice.getByRole("table");
  for (const [who, action] of [
    [ALICE, "machine.create"],
    [ALICE, "machine.start"],
    [ALICE, "machine.share"],
    [ALICE, "machine.configure"],
    [ALICE, "machine.stop"],
    [BOB, "machine.start"],
  ]) {
    await expect(log.getByRole("row").filter({ hasText: who }).filter({ hasText: action }).first(), `${who} ${action}`).toBeVisible();
  }
  await expect(log.getByRole("row").filter({ hasText: "revoked: true" }), "the revoke is recorded").toHaveCount(1);
  await check(alice, "audit");

  // --- the rest of the pages -------------------------------------------------
  for (const [path, heading, name] of [
    ["/teams/acme", "Members", "members"],
    ["/account/security", "Security", "security"],
    ["/account/ssh-keys", "SSH keys", "ssh-keys"],
  ]) {
    await alice.goto(path);
    await expect(alice.getByRole("heading", { name: heading, exact: true })).toBeVisible();
    await check(alice, name);
  }

  // --- delete it: refused while running (bob left it on), then done ---------
  await alice.goto(`${machineUrl}#manage`);
  await alice.getByRole("button", { name: "Delete…" }).click();
  const remove = alice.getByRole("dialog", { name: `Delete ${machine}` });
  await remove.getByLabel(`Type ${machine} to confirm`).fill(machine);
  await expect(remove.getByText(`Stop ${machine} before deleting it.`)).toBeVisible();
  await expect(remove.getByRole("button", { name: "Delete machine" })).toBeDisabled();
  await remove.getByRole("button", { name: "Cancel" }).click();
  await alice.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(alice.getByRole("status", { name: "Machine state" }).getByText("Stopped")).toBeVisible({ timeout: BOOT });
  await alice.getByRole("button", { name: "Delete…" }).click();
  await remove.getByLabel(`Type ${machine} to confirm`).fill(machine);
  await check(alice, "delete-dialog");
  await remove.getByRole("button", { name: "Delete machine" }).click();
  await expect(alice).toHaveURL("/machines/acme", { timeout: BOOT });

  // --- signing out ends the session ------------------------------------------
  const cookie = (await aliceContext.cookies()).find((c) => c.name === "hearth_session");
  expect(cookie, "the browser holds a session cookie").toBeDefined();
  await openSidebar(alice);
  await alice.getByRole("button", { name: "Sign out", exact: true }).click();
  await expect(alice.getByRole("heading", { name: "Signed out" })).toBeVisible();
  await check(alice, "signed-out");
  const me = await alice.request.get("/api/v1/me");
  expect(me.status(), "the browser is signed out").toBe(401);
  // Clearing the cookie is not enough: a copy of it must be dead on the server too.
  const replay = await playwright.request.newContext({
    baseURL: test.info().project.use.baseURL,
    extraHTTPHeaders: { cookie: `hearth_session=${cookie!.value}` },
  });
  expect((await replay.get("/api/v1/me")).status(), "the old session cookie is revoked").toBe(401);
  await replay.dispose();
  await aliceContext.close();
});

/** A JSON call made from inside the page, as the console makes it: the
 * browser sends the session cookie and the Origin, the page adds the CSRF
 * token. */
async function api(page: Page, method: "GET" | "POST" | "PUT", path: string, body?: unknown) {
  const result = await page.evaluate(
    async ({ method, path, body }) => {
      const csrf = (await (await fetch("/api/v1/csrf")).json()).csrf as string;
      const res = await fetch(path, {
        method,
        headers: { "x-hearth-csrf": csrf, "content-type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      return { ok: res.ok, status: res.status, text: await res.text() };
    },
    { method, path, body },
  );
  expect(result.ok, `${method} ${path}: ${result.status} ${result.text}`).toBe(true);
  return result.text ? JSON.parse(result.text) : undefined;
}

// The Threads plan's browser step: alice starts a thread from the console;
// in `ask` mode the agent's command waits; bob, an editor in his own
// browser, watches it but cannot steer. Alice approves. The scripted model
// (scripts/smoke-console.sh) answers each project's run the same way.
test("only the starter approves a thread while other editors watch", async ({ browser }) => {
  const machine = `agent-${test.info().project.name}`;
  const aliceContext = await newContext(browser);
  const alice = await signIn(aliceContext, ALICE);
  await api(alice, "POST", "/api/v1/teams/acme/machines", { name: machine, image: "ubuntu", mem_mib: 512 });
  await api(alice, "PUT", `/api/v1/teams/acme/machines/${machine}/grants/${BOB}`, { role: "editor" });

  await alice.goto(`/machines/acme/${machine}`);
  await alice.getByRole("link", { name: "Threads" }).click();
  await expect(alice.getByRole("heading", { name: "Threads", exact: true })).toBeVisible();
  await check(alice, "machine-threads");
  await alice.getByRole("button", { name: "New thread" }).click();
  await alice.getByRole("textbox", { name: "Task", exact: true }).fill("say hello from the machine");
  await alice.getByRole("combobox", { name: "Mode", exact: true }).selectOption("ask");
  await alice.getByRole("button", { name: "Start", exact: true }).click();
  await expect(alice).toHaveURL(/\/threads\/[0-9a-f-]{36}$/);
  const threadUrl = new URL(alice.url()).pathname;
  const call = alice.getByRole("listitem").filter({ hasText: "echo hello-from-the-agent | tee hello.txt" });
  await expect(call.getByText("waits for approval")).toBeVisible({ timeout: 30_000 });
  await check(alice, "thread-waiting");

  // The call takes the composer's place: what it would run, Deny or Approve.
  const asks = alice.getByRole("region", { name: /^Run a command on / });
  await expect(asks.getByLabel("What it would run")).toHaveText("echo hello-from-the-agent | tee hello.txt");
  await expect(alice.getByRole("textbox", { name: "Message" })).toHaveCount(0);

  // Bob can watch and cancel, but cannot authorize work as Alice.
  const bobContext = await newContext(browser);
  const bob = await signIn(bobContext, BOB);
  await bob.goto(threadUrl);
  const bobCall = bob.getByRole("listitem").filter({ hasText: "echo hello-from-the-agent | tee hello.txt" });
  await expect(bobCall.getByText("waits for approval")).toBeVisible();
  await expect(bob.getByRole("button", { name: "Approve", exact: true })).toHaveCount(0);
  await expect(bob.getByRole("button", { name: "Deny", exact: true })).toHaveCount(0);
  await expect(bob.getByRole("textbox", { name: "Message" })).toHaveCount(0);
  await expect(bob.getByRole("button", { name: "Stop", exact: true })).toBeEnabled();
  await asks.getByRole("button", { name: "Approve", exact: true }).click();
  // The first call wakes the machine; then the answer and the end of the turn.
  await expect(bob.getByText("said hello from the machine")).toBeVisible({ timeout: BOOT });
  await expect(bob.locator(".chat-meta")).toContainText("Idle");
  // Once it ran, the call folds into the work summary; open it, then the row.
  await bob.getByText("Ran 1 command").click();
  await bob.locator("summary.work-row", { hasText: "echo hello-from-the-agent | tee hello.txt" }).click();
  await expect(bob.getByLabel("Output of Run echo hello-from-the-agent | tee hello.txt")).toContainText("hello-from-the-agent");
  await check(bob, "thread-done");

  // Alice's open page followed along, live.
  await expect(alice.getByText("said hello from the machine")).toBeVisible();
  await expect(alice.getByRole("textbox", { name: "Message" })).toBeEnabled();

  await alice.goto("/papercuts/acme");
  await expect(alice.getByRole("heading", { name: "Papercuts" })).toBeVisible();
  await check(alice, "papercuts");
  await bobContext.close();
  await aliceContext.close();
});
