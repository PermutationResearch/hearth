import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { routes } from "../src/routes";
import type { Me, RedactionCounts, RedactionOverview, RedactionRun, RedactionRunDetail } from "../src/types";

// The Redaction page (docs/plans/historical-redaction.md, slice 5): instance
// admins only. Counts and rule ids only: no secret-shaped text.

type Served = { status?: number; body?: unknown };
type Handler = (url: URL, body: unknown) => Served | Promise<Served>;
let requests: { method: string; url: string; body: unknown }[];

/** A fake control plane: `"GET /api/v1/me"` style keys, matched on path. */
function serve(handlers: Record<string, Handler>) {
  requests = [];
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    const url = new URL(input, "http://control.test");
    const body = init.body ? JSON.parse(init.body as string) : undefined;
    requests.push({ method, url: url.pathname, body });
    if (url.pathname === "/api/v1/csrf") return new Response(JSON.stringify({ csrf: "t" }), { status: 200 });
    const handler = handlers[`${method} ${url.pathname}`];
    if (!handler) return new Response(JSON.stringify({ error: `no fake for ${method} ${url.pathname}` }), { status: 404 });
    const r = await handler(url, body);
    return new Response(r.body === undefined ? null : JSON.stringify(r.body), { status: r.status ?? 200 });
  });
}

const me = (admin: boolean): Me => ({
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: admin, issuer: "https://idp.test" },
  teams: [],
  login: "alice",
});

function show(path: string) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function App() {
    return <>{useRoutes(routes)}</>;
  }
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[path]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const counts = (redacted: number): RedactionCounts => ({
  tables: { thread_events: { scanned: 40, skipped: 2, redacted }, threads: { scanned: 4, skipped: 0, redacted: 1 } },
  findings: { "aws-access-token": redacted, "github-pat": 1 },
  receipts: 30,
  cut: 0,
  memory_unmatched: 0,
  memory_only: {},
  summaries_redigested: 0,
  stale: 0,
  deferred: 0,
  refused: {},
  fenced: false,
});

const run = (state: RedactionRun["state"], extra: Partial<RedactionRun> = {}): RedactionRun => ({
  id: "r1",
  profile_id: "p2",
  profile_name: "default",
  state,
  pass: 1,
  generation: 1,
  counts: counts(11),
  error: null,
  requested_by: null,
  created_at_unix: Math.floor(Date.now() / 1000) - 120,
  started_at_unix: Math.floor(Date.now() / 1000) - 110,
  finished_at_unix: null,
  finished_lsn: null,
  shards: { total: 5, queued: 1, running: 1, completed: 3, failed: 0, cancelled: 0 },
  deferred: 1,
  ...extra,
});

const overview = (runs: RedactionRun[]): RedactionOverview => ({
  revision: "a".repeat(64),
  rules: [
    { id: "aws-access-token", source: "gitleaks", description: "AWS", unsupported: null, default: true },
    { id: "generic-api-key", source: "gitleaks", description: "Generic", unsupported: null, default: false },
    { id: "pkcs12-file", source: "gitleaks", description: "Files", unsupported: "matches file paths only", default: false },
  ],
  profiles: [
    {
      id: "p1",
      name: "keys",
      status: "draft",
      revision: "a".repeat(64),
      rules: ["aws-access-token"],
      created_at_unix: Math.floor(Date.now() / 1000) - 60,
      published_at_unix: null,
      retired_at_unix: null,
    },
    {
      id: "p2",
      name: "default",
      status: "published",
      revision: "a".repeat(64),
      rules: ["aws-access-token"],
      created_at_unix: Math.floor(Date.now() / 1000) - 600,
      published_at_unix: Math.floor(Date.now() / 1000) - 500,
      retired_at_unix: null,
    },
  ],
  runs,
});

function admin(extra: Record<string, Handler> = {}, runs = [run("running")]) {
  serve({
    "GET /api/v1/me": () => ({ body: me(true) }),
    "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
    "GET /api/v1/redaction": () => ({ body: overview(runs) }),
    ...extra,
  });
}

beforeEach(() => vi.unstubAllGlobals());
afterEach(cleanup);

describe("navigation", () => {
  it("lists Redaction for an instance admin only", async () => {
    admin();
    show("/");
    expect(await screen.findByRole("link", { name: /^Redaction$/ })).toBeTruthy();
    cleanup();
    serve({
      "GET /api/v1/me": () => ({ body: me(false) }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
    });
    show("/");
    await screen.findByRole("link", { name: /^Overview$/ });
    expect(screen.queryByRole("link", { name: /^Redaction$/ })).toBeNull();
  });

  it("says why when the server refuses", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me(false) }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
      "GET /api/v1/redaction": () => ({
        status: 403,
        body: { error: "only an instance admin may manage redaction profiles" },
      }),
    });
    show("/redaction");
    expect((await screen.findByRole("alert")).textContent).toContain("You don't have access to redaction");
  });
});

describe("the Redaction page", () => {
  it("shows runs with their progress, the profiles and what is not reached", async () => {
    admin();
    show("/redaction");
    const list = await screen.findByRole("list", { name: "Run list" });
    expect(within(list).getByRole("link", { name: "default" }).getAttribute("href")).toBe("/redaction/runs/r1");
    expect(within(list).getByText("Running")).toBeTruthy();
    expect(within(list).getByText("3 of 5 shards · first pass")).toBeTruthy();
    expect(within(list).getByText(/12 items redacted · 1 thread left for later/)).toBeTruthy();
    const profiles = screen.getByRole("region", { name: "Profiles" });
    expect(within(profiles).getByText("keys")).toBeTruthy();
    expect(within(profiles).getByText("Draft")).toBeTruthy();
    expect(within(profiles).getByText("Published")).toBeTruthy();
    // The published profile has a run that has not finished: no "Run again".
    expect(within(profiles).queryByRole("button", { name: "Run again" })).toBeNull();
    await userEvent.click(screen.getByText("Scope and limitations"));
    expect(screen.getByRole("heading", { name: "Not reached" })).toBeTruthy();
    expect(screen.getByText(/base backups and WAL archives/)).toBeTruthy();
  });

  it("publishes a draft only once asked twice", async () => {
    let published = false;
    admin({
      "POST /api/v1/redaction/profiles/p1/publish": () => {
        published = true;
        return { body: overview([]).profiles[0] };
      },
    });
    show("/redaction");
    const profiles = await screen.findByRole("region", { name: "Profiles" });
    await userEvent.click(within(profiles).getByRole("button", { name: "Publish" }));
    expect(published).toBe(false);
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toContain("starts a run over everything stored, in every team");
    await userEvent.click(within(dialog).getByRole("button", { name: "Publish and run" }));
    await waitFor(() => expect(published).toBe(true));
    expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/redaction/profiles/p1/publish")).toBe(true);
  });

  it("offers only the moves a run's state allows, and asks before cancelling", async () => {
    admin({
      "POST /api/v1/redaction/runs/r1/pause": () => ({ body: run("paused") }),
      "POST /api/v1/redaction/runs/r1/cancel": () => ({ body: run("cancelling") }),
    });
    show("/redaction");
    const list = await screen.findByRole("list", { name: "Run list" });
    expect(within(list).queryByRole("button", { name: "Resume" })).toBeNull();
    await userEvent.click(within(list).getByRole("button", { name: "Pause" }));
    await waitFor(() =>
      expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/redaction/runs/r1/pause")).toBe(true),
    );
    await userEvent.click(within(list).getByRole("button", { name: "Cancel" }));
    expect(requests.some((r) => r.url.endsWith("/cancel"))).toBe(false);
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Cancel run" }));
    await waitFor(() =>
      expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/redaction/runs/r1/cancel")).toBe(true),
    );
  });

  it("shows no move for a finished run", async () => {
    admin({}, [run("completed", { finished_at_unix: Math.floor(Date.now() / 1000) - 5 })]);
    show("/redaction");
    const list = await screen.findByRole("list", { name: "Run list" });
    expect(within(list).getByText("Completed")).toBeTruthy();
    for (const name of ["Pause", "Resume", "Cancel"]) {
      expect(within(list).queryByRole("button", { name })).toBeNull();
    }
  });

  it("creates the default profile, or one of chosen rules", async () => {
    const created: unknown[] = [];
    admin({
      "POST /api/v1/redaction/profiles": (_, body) => {
        created.push(body);
        return { status: 201, body: overview([]).profiles[0] };
      },
    });
    show("/redaction");
    await userEvent.click(await screen.findByRole("button", { name: "Create the default profile" }));
    await waitFor(() => expect(created).toEqual([{}]));

    await userEvent.click(screen.getByRole("button", { name: "Choose rules…" }));
    const rules = screen.getByRole("group", { name: "Rules" });
    // A rule that cannot apply is never offered; the default's are chosen.
    expect(within(rules).queryByText("pkcs12-file")).toBeNull();
    expect((within(rules).getByRole("checkbox", { name: "aws-access-token" }) as HTMLInputElement).checked).toBe(true);
    await userEvent.click(within(rules).getByRole("checkbox", { name: "generic-api-key" }));
    await userEvent.type(screen.getByLabelText("Name"), "wide");
    await userEvent.click(screen.getByRole("button", { name: "Create draft" }));
    await waitFor(() =>
      expect(created[1]).toEqual({ name: "wide", rules: ["aws-access-token", "generic-api-key"] }),
    );
  });
});

describe("a run's page", () => {
  it("shows a deferred sweep whose outcome needs reconciliation", async () => {
    const detail = {
      ...run("completed"),
      shard_list: [],
      deferred_threads: [{ thread_id: "t1", deferred_at_unix: 1, swept_at_unix: null, state: "uncertain" }],
    };
    serve({
      "GET /api/v1/me": () => ({ body: me(true) }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
      "GET /api/v1/redaction/runs/r1": () => ({ body: detail }),
    });
    show("/redaction/runs/r1");
    expect(await screen.findByText("sweep uncertain; reconciliation required")).toBeTruthy();
  });

  it("shows what it found, the threads left for later, its shards and where the WAL stood", async () => {
    const finished = Math.floor(Date.now() / 1000) - 30;
    const detail: RedactionRunDetail = {
      ...run("completed", { pass: 2, finished_at_unix: finished, finished_lsn: "0/1A2B3C" }),
      shard_list: [
        { pass: 1, idx: 0, kind: "threads", table_name: null, state: "completed", failures: 0, error: null, counts: counts(11) },
        { pass: 1, idx: 1, kind: "store", table_name: "threads", state: "completed", failures: 1, error: null, counts: counts(0) },
      ],
      deferred_threads: [{ thread_id: "t1", deferred_at_unix: finished - 60, swept_at_unix: null }],
    };
    serve({
      "GET /api/v1/me": () => ({ body: me(true) }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
      "GET /api/v1/redaction/runs/r1": () => ({ body: detail }),
    });
    show("/redaction/runs/r1");
    expect(await screen.findByRole("heading", { name: "Run of default" })).toBeTruthy();
    const found = screen.getByRole("region", { name: "Findings per rule" });
    expect(within(found).getByText("aws-access-token")).toBeTruthy();
    expect(within(found).getByText("11")).toBeTruthy();
    const thread = screen.getByRole("link", { name: "t1" });
    expect(thread.getAttribute("href")).toBe("/threads/t1");
    expect(thread.parentElement?.textContent).toContain("waiting");
    const shards = screen.getByRole("region", { name: "Shard list" });
    expect(within(shards).getByText("thread chains 1")).toBeTruthy();
    expect(within(shards).getByText(/1 failed batch/)).toBeTruthy();
    expect(screen.getByText("0/1A2B3C")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });
});
