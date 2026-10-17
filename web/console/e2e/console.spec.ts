import AxeBuilder from "@axe-core/playwright";
import { type Browser, type BrowserContext, type Page, expect, test } from "@playwright/test";
import { mkdirSync } from "node:fs";

// The console plan's "done means" flow, against the real stack that
// scripts/smoke-console.sh starts: alice (team owner) and bob (member) sign
// in through Dex; alice creates, starts and shares a machine; bob starts it;
// alice revokes and bob's page loses it; the audit log has it all; signing
// out ends the session. Every page gets an axe scan, a no-sideways-scroll
// check and a screenshot. The phone project runs the same flow at 375 px.

const PASSWORD = process.env.HEARTH_E2E_PASSWORD ?? "";
const OUT = process.env.HEARTH_E2E_OUT ?? "e2e-out";
const ALICE = "alice@example.test";
const BOB = "bob@example.test";
const BOOT = 120_000;

test.skip(!PASSWORD, "run through scripts/smoke-console.sh");

async function signIn(context: BrowserContext, email: string): Promise<Page> {
  const page = await context.newPage();
  await page.goto("/");
  // Signed out, the console sends the browser to the identity provider.
  await page.locator('input[name="login"]').fill(email);
  await page.locator('input[name="password"]').fill(PASSWORD);
  await page.locator('button[type="submit"]').click();
  await expect(page.getByRole("heading", { name: "Overview" })).toBeVisible();
  return page;
}

/** Accessibility scan, sideways-scroll check and a screenshot of what is on screen. */
async function check(page: Page, name: string) {
  const project = test.info().project.name;
  await page.waitForLoadState("networkidle");
  const scan = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]).analyze();
  const problems = scan.violations.map(
    (v) => `${v.id} (${v.impact}): ${v.help}\n    ${v.nodes.map((n) => n.target.join(" ")).join("\n    ")}`,
  );
  expect(problems, `axe on ${name}`).toEqual([]);
  const width = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth]);
  expect(width[0], `${name} scrolls sideways (${width[0]} > ${width[1]})`).toBeLessThanOrEqual(width[1]);
  mkdirSync(`${OUT}/screens/${project}`, { recursive: true });
  await page.screenshot({ path: `${OUT}/screens/${project}/${name}.png`, fullPage: true });
}

async function newContext(browser: Browser): Promise<BrowserContext> {
  const project = test.info().project.use;
  return browser.newContext({
    baseURL: project.baseURL,
    viewport: project.viewport,
    deviceScaleFactor: project.deviceScaleFactor,
    isMobile: project.isMobile,
    hasTouch: project.hasTouch,
    colorScheme: project.colorScheme,
  });
}

const row = (page: Page, name: string) => page.getByRole("row").filter({ has: page.getByRole("link", { name, exact: true }) });

test("the done-means flow", async ({ browser, playwright }) => {
  const machine = `dev-${test.info().project.name}`;
  const machineUrl = `/machines/acme/${machine}`;

  // --- alice signs in, creates a machine and starts it ---------------------
  const aliceContext = await newContext(browser);
  const alice = await signIn(aliceContext, ALICE);
  await check(alice, "overview");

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
  await expect(alice.locator(".facts").getByText("Running")).toBeVisible({ timeout: BOOT });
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
  await expect(alice.locator(".facts").getByText("Stopped")).toBeVisible({ timeout: BOOT });

  // --- bob, in his own browser, sees it and starts it ----------------------
  const bobContext = await newContext(browser);
  const bob = await signIn(bobContext, BOB);
  await expect(bob.getByRole("link", { name: machine, exact: true })).toBeVisible();
  await bob.getByRole("link", { name: machine, exact: true }).click();
  await expect(bob.locator(".facts").getByText("editor")).toBeVisible();
  await expect(bob.getByRole("button", { name: "Share" }), "an editor cannot share").toHaveCount(0);
  await bob.getByRole("button", { name: "Start", exact: true }).click();
  await expect(bob.locator(".facts").getByText("Running")).toBeVisible({ timeout: BOOT });
  await check(bob, "bob-machine-detail");
  await bob.goto("/machines/acme");
  await expect(row(bob, machine)).toBeVisible();

  // --- alice revokes; bob's open page loses it without a reload -------------
  await alice.reload();
  await alice.getByRole("button", { name: "Share" }).click();
  await alice.getByRole("dialog", { name: `Share ${machine}` }).getByRole("button", { name: `Revoke ${BOB}` }).click();
  await expect(alice.getByRole("dialog").getByText(BOB)).toHaveCount(0);
  await alice.getByRole("dialog").getByRole("button", { name: "Done" }).click();
  await expect(row(bob, machine), "the list polls and drops the machine").toHaveCount(0, { timeout: 30_000 });
  await check(bob, "bob-machines-after-revoke");
  await bobContext.close();

  // --- the audit log shows what happened ------------------------------------
  await alice.goto(`/audit/acme?machine=${machine}`);
  const log = alice.getByRole("table");
  for (const [who, action] of [
    [ALICE, "machine.create"],
    [ALICE, "machine.start"],
    [ALICE, "machine.share"],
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
  await alice.goto(machineUrl);
  await alice.getByRole("button", { name: "Delete…" }).click();
  const remove = alice.getByRole("dialog", { name: `Delete ${machine}` });
  await remove.getByLabel(`Type ${machine} to confirm`).fill(machine);
  await expect(remove.getByText(`Stop ${machine} before deleting it.`)).toBeVisible();
  await expect(remove.getByRole("button", { name: "Delete machine" })).toBeDisabled();
  await remove.getByRole("button", { name: "Cancel" }).click();
  await alice.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(alice.locator(".facts").getByText("Stopped")).toBeVisible({ timeout: BOOT });
  await alice.getByRole("button", { name: "Delete…" }).click();
  await remove.getByLabel(`Type ${machine} to confirm`).fill(machine);
  await check(alice, "delete-dialog");
  await remove.getByRole("button", { name: "Delete machine" }).click();
  await expect(alice).toHaveURL("/machines/acme", { timeout: BOOT });

  // --- signing out ends the session ------------------------------------------
  const cookie = (await aliceContext.cookies()).find((c) => c.name === "hearth_session");
  expect(cookie, "the browser holds a session cookie").toBeDefined();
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
// browser, sees it, approves it, and watches it run. The scripted model
// (scripts/smoke-console.sh) answers each project's run the same way.
test("a thread from the browser, approved by someone else", async ({ browser }) => {
  const machine = `agent-${test.info().project.name}`;
  const aliceContext = await newContext(browser);
  const alice = await signIn(aliceContext, ALICE);
  await api(alice, "POST", "/api/v1/teams/acme/machines", { name: machine, image: "ubuntu", mem_mib: 512 });
  await api(alice, "PUT", `/api/v1/teams/acme/machines/${machine}/grants/${BOB}`, { role: "editor" });

  await alice.goto(`/machines/acme/${machine}`);
  await alice.getByRole("link", { name: "Threads" }).click();
  await expect(alice.getByRole("heading", { name: "Threads", exact: true })).toBeVisible();
  await check(alice, "machine-threads");
  await alice.getByRole("textbox", { name: "Task", exact: true }).fill("say hello from the machine");
  await alice.getByRole("combobox", { name: "Mode", exact: true }).selectOption("ask");
  await alice.getByRole("button", { name: "Start", exact: true }).click();
  await expect(alice).toHaveURL(/\/threads\/[0-9a-f-]{36}$/);
  const threadUrl = new URL(alice.url()).pathname;
  const call = alice.getByRole("listitem").filter({ hasText: "bash: echo hello-from-the-agent" });
  await expect(call.getByText("waits for approval")).toBeVisible({ timeout: 30_000 });
  await check(alice, "thread-waiting");

  // Bob approves from his own browser.
  const bobContext = await newContext(browser);
  const bob = await signIn(bobContext, BOB);
  await bob.goto(threadUrl);
  const bobCall = bob.getByRole("listitem").filter({ hasText: "bash: echo hello-from-the-agent" });
  await expect(bobCall.getByRole("button", { name: "Approve" })).toBeVisible();
  await bobCall.getByRole("button", { name: "Approve" }).click();
  // The first call wakes the machine; then the answer and the end of the turn.
  await expect(bob.getByText("said hello from the machine")).toBeVisible({ timeout: BOOT });
  await expect(bob.getByText("Turn done")).toBeVisible();
  await bobCall.getByText("Output").click();
  await expect(bobCall.getByText("hello-from-the-agent", { exact: false }).last()).toBeVisible();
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
