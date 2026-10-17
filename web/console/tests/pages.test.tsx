import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useLocation, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { routes } from "../src/routes";
import type {
  AuditRow,
  Machine,
  MachineRole,
  Me,
  Member,
  Routine,
  SessionInfo,
  TeamRole,
  Thread,
  ThreadEvent,
} from "../src/types";

type Handler = (url: URL, body: unknown) => { status?: number; body?: unknown };
let requests: { method: string; url: string; body: unknown }[];

/** A fake control plane: `"GET /api/v1/me"` style keys, matched on path. */
function serve(handlers: Record<string, Handler>) {
  requests = [];
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    const url = new URL(input, "http://control.test");
    const body = init.body ? JSON.parse(init.body as string) : undefined;
    requests.push({ method, url: url.pathname + url.search, body });
    const handler = handlers[`${method} ${url.pathname}`];
    if (url.pathname === "/api/v1/csrf") return new Response(JSON.stringify({ csrf: "t" }), { status: 200 });
    if (!handler) return new Response(JSON.stringify({ error: `no fake for ${method} ${url.pathname}` }), { status: 404 });
    const r = handler(url, body);
    return new Response(r.body === undefined ? null : JSON.stringify(r.body), { status: r.status ?? 200 });
  });
}

const me = (role: TeamRole): Me => ({
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [{ slug: "acme", name: "Acme", role }],
});

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function show(path: string) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function App() {
    return (
      <>
        {useRoutes(routes)}
        <Where />
      </>
    );
  }
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[path]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => vi.unstubAllGlobals());
afterEach(cleanup);

const members: Member[] = [
  { email: "alice@example.test", display_name: "Alice", role: "admin", added_at_unix: 1 },
  { email: "olga@example.test", display_name: "Olga", role: "owner", added_at_unix: 1 },
  { email: "bob@example.test", display_name: null, role: "member", added_at_unix: 1 },
];

describe("team members", () => {
  it("lets an admin change members and admins but leaves owners alone", async () => {
    serve({ "GET /api/v1/me": () => ({ body: me("admin") }), "GET /api/v1/teams/acme/members": () => ({ body: members }) });
    show("/teams/acme");
    await screen.findByText("olga@example.test");
    expect(screen.queryByLabelText("Role for olga@example.test"), "only owners change owners").toBeNull();
    const bob = screen.getByLabelText("Role for bob@example.test") as HTMLSelectElement;
    expect([...bob.options].map((o) => o.value), "admins cannot make owners").toEqual(["member", "admin"]);
    const rows = screen.getAllByRole("row");
    const olgaRow = rows.find((r) => within(r).queryByText("olga@example.test"))!;
    expect(within(olgaRow).queryByRole("button"), "no remove for an owner").toBeNull();
    expect(screen.getByRole("heading", { name: "Add someone" })).toBeTruthy();
  });

  it("shows members read-only to a member", async () => {
    serve({ "GET /api/v1/me": () => ({ body: me("member") }), "GET /api/v1/teams/acme/members": () => ({ body: members }) });
    show("/teams/acme");
    await screen.findByText("olga@example.test");
    expect(screen.queryByLabelText("Role for bob@example.test")).toBeNull();
    expect(screen.queryByRole("button", { name: "Remove" })).toBeNull();
    expect(screen.queryByRole("heading", { name: "Add someone" })).toBeNull();
  });

  it("removes a member only after confirming, and shows the server's refusal", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("owner") }),
      "GET /api/v1/teams/acme/members": () => ({ body: members }),
      "DELETE /api/v1/teams/acme/members/olga%40example.test": () => ({
        status: 409,
        body: { error: "a team keeps at least one owner" },
      }),
    });
    const user = userEvent.setup();
    show("/teams/acme");
    await screen.findByText("olga@example.test");
    const olgaRow = screen.getAllByRole("row").find((r) => within(r).queryByText("olga@example.test"))!;
    await user.click(within(olgaRow).getByRole("button", { name: "Remove" }));
    expect(requests.some((r) => r.method === "DELETE"), "nothing removed before confirming").toBe(false);
    const dialog = screen.getByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Remove" }));
    expect(await within(dialog).findByText(/a team keeps at least one owner/)).toBeTruthy();
    expect(requests.filter((r) => r.method === "DELETE").map((r) => r.url)).toEqual([
      "/api/v1/teams/acme/members/olga%40example.test",
    ]);
  });
});

const row = (id: number, action: string): AuditRow => ({
  id,
  at_unix: 1_700_000_000,
  actor_kind: "user",
  actor_email: "alice@example.test",
  action,
  machine: "dev",
  outcome: "ok",
  detail: {},
});

describe("audit log", () => {
  it("puts filters in the address and pages back with next_before", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("admin") }),
      "GET /api/v1/teams/acme/machines": () => ({ body: [] }),
      "GET /api/v1/teams/acme/audit": (url) =>
        url.searchParams.get("before") === "41"
          ? { body: { rows: [row(40, "machine.create")] } }
          : { body: { rows: [row(42, "machine.stop"), row(41, "machine.start")], next_before: 41 } },
    });
    const user = userEvent.setup();
    show("/audit/acme");
    await screen.findByText("machine.stop");
    await user.click(screen.getByRole("button", { name: "Load older" }));
    await screen.findByText("machine.create");
    expect(screen.queryByRole("button", { name: "Load older" }), "the last page has no next_before").toBeNull();
    expect(screen.getByText("That's the beginning of the log.")).toBeTruthy();

    await user.selectOptions(screen.getByLabelText("Outcome"), "denied");
    await user.type(screen.getByLabelText("Machine"), "dev");
    await user.click(screen.getByRole("button", { name: "Filter" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/audit/acme?machine=dev&outcome=denied"));
    await waitFor(() =>
      expect(requests.map((r) => r.url)).toContain("/api/v1/teams/acme/audit?machine=dev&outcome=denied&limit=50"),
    );
  });
});

const sessions: SessionInfo[] = [
  { id: "s-web", kind: "web", created_at_unix: 1, expires_at_unix: 2, user_agent: "Mozilla/5.0 Firefox/140.0", current: true },
  { id: "s-cli", kind: "cli", created_at_unix: 1, expires_at_unix: 2, user_agent: "hearth/0.1.0", current: false },
];

describe("security", () => {
  it("signs out other sessions but offers no revoke for this browser's own", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/me/sessions": () => ({ body: sessions }),
      "DELETE /api/v1/me/sessions/s-cli": () => ({ status: 204 }),
      "DELETE /api/v1/me/sessions": () => ({ body: { revoked: 1 } }),
    });
    const user = userEvent.setup();
    show("/account/security");
    expect(await screen.findByText("https://idp.test")).toBeTruthy();
    const signOuts = await screen.findAllByRole("button", { name: /^Sign out Hearth CLI/ });
    expect(signOuts, "one per other session").toHaveLength(1);
    expect(screen.queryByRole("button", { name: /^Sign out Firefox/ }), "the current one is signed out from the header").toBeNull();
    await user.click(signOuts[0]);
    await user.click(screen.getByRole("button", { name: "Sign out everywhere else" }));
    expect(await screen.findByText("Signed out 1 other session.")).toBeTruthy();
    expect(requests.filter((r) => r.method === "DELETE").map((r) => r.url)).toEqual([
      "/api/v1/me/sessions/s-cli",
      "/api/v1/me/sessions",
    ]);
  });
});

describe("shell", () => {
  it("shows the Audit link only to team admins", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/members": () => ({ body: members }),
    });
    show("/teams/acme");
    const workspace = await screen.findByRole("navigation", { name: "Workspace" });
    expect(within(workspace).getAllByRole("link").map((l) => l.textContent)).toEqual([
      "Overview",
      "Machines",
      "Teams",
      "Papercuts",
    ]);
  });
});

describe("overview", () => {
  it("shows recent activity to team admins only", async () => {
    const handlers = {
      "GET /api/v1/teams/acme/machines": () => ({ body: [] }),
      "GET /api/v1/teams/acme/audit": () => ({ body: { rows: [row(1, "team.create")] } }),
    };
    serve({ ...handlers, "GET /api/v1/me": () => ({ body: me("owner") }) });
    show("/");
    expect(await screen.findByText("· you are an owner")).toBeTruthy();
    expect(await screen.findByText("team.create")).toBeTruthy();
    cleanup();

    serve({ ...handlers, "GET /api/v1/me": () => ({ body: me("member") }) });
    show("/");
    expect(await screen.findByText("· you are a member")).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Recent activity" })).toBeNull();
    expect(requests.some((r) => r.url.includes("/audit")), "members never ask for the audit log").toBe(false);
  });
});

/** EventSource for jsdom: the test pushes stored events into the stream. */
class FakeEventSource {
  static last: FakeEventSource | null = null;
  url: string;
  private handlers = new Map<string, ((m: MessageEvent<string>) => void)[]>();
  constructor(url: string) {
    this.url = url;
    FakeEventSource.last = this;
  }
  addEventListener(type: string, fn: (m: MessageEvent<string>) => void) {
    this.handlers.set(type, [...(this.handlers.get(type) ?? []), fn]);
  }
  emit(type: string, data: unknown) {
    for (const fn of this.handlers.get(type) ?? []) fn(new MessageEvent(type, { data: JSON.stringify(data) }));
  }
  close() {}
}

const thread = (state: Thread["state"]): Thread => ({
  id: "th1",
  team_id: "t",
  machine_id: "m",
  started_by: "u1",
  title: "ship it",
  model: "chat",
  mode: "auto",
  state,
  token_budget: null,
  tokens_used: 1200,
  created_at_unix: 1_800_000_000,
  updated_at_unix: 1_800_000_000,
  workdir: "/root",
  verify: null,
  last_seq: 4,
  team: "acme",
  machine: "dev",
  parent_thread_id: null,
  depth: 0,
  routine_id: null,
  routine_name: null,
});

const machineAs = (role: MachineRole) => ({ name: "dev", state: "running", my_role: role }) as unknown as Machine;

const journal: ThreadEvent[] = [
  { seq: 1, at_unix: 1, actor_kind: "user", actor_user: "u1", kind: "user.message", payload: { text: "ship it" } },
  {
    seq: 2,
    at_unix: 2,
    actor_kind: "system",
    actor_user: null,
    kind: "assistant.message",
    payload: { text: "", tool_calls: [{ id: "d1", name: "deploy", arguments: '{"env":"prod"}' }] },
  },
  { seq: 3, at_unix: 3, actor_kind: "system", actor_user: null, kind: "tool.pending", payload: { call_id: "d1" } },
];

describe("thread", () => {
  async function open(role: MachineRole) {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread("waiting_approval") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs(role) }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("waiting_approval")] }),
      "POST /api/v1/threads/th1/tool-calls/d1/approve": () => ({ status: 202 }),
    });
    show("/threads/th1");
    await screen.findByRole("heading", { name: "ship it" });
    await waitFor(() => expect(FakeEventSource.last?.url).toBe("/api/v1/threads/th1/events"));
    for (const e of journal) FakeEventSource.last?.emit("event", e);
  }

  it("lets an editor approve the call that waits", async () => {
    await open("editor");
    const call = await screen.findByText('deploy: {"env":"prod"}');
    expect(within(call.closest("li") as HTMLElement).getByText("waits for approval")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/tool-calls/d1/approve")).toBe(true),
    );
    // The journal says what happened next.
    FakeEventSource.last?.emit("event", { ...journal[2], seq: 4, kind: "tool.approved" });
    expect(await screen.findByText("approved")).toBeTruthy();
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveProperty("disabled", true);
  });

  it("shows a viewer the pending call without the buttons", async () => {
    await open("viewer");
    await screen.findByText('deploy: {"env":"prod"}');
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    expect(screen.getByText("Waits for an editor of this machine.")).toBeTruthy();
    expect(screen.queryByRole("textbox", { name: "Message" }), "viewers watch; they do not steer").toBeNull();
  });

  it("shows the model's text as it streams, and drops it once stored", async () => {
    await open("editor");
    FakeEventSource.last?.emit("delta", { text: "Deploying " });
    FakeEventSource.last?.emit("delta", { text: "now" });
    expect(await screen.findByText("Deploying now")).toBeTruthy();
    FakeEventSource.last?.emit("event", {
      seq: 4,
      at_unix: 4,
      actor_kind: "system",
      actor_user: null,
      kind: "assistant.message",
      payload: { text: "Deployed.", tool_calls: [] },
    });
    expect(await screen.findByText("Deployed.")).toBeTruthy();
    expect(screen.queryByText("Deploying now")).toBeNull();
  });
});


describe("changes and worktrees", () => {
  it("shows the latest snapshot of a thread's changes, with a refresh for editors", async () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread("idle") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("idle")] }),
      "POST /api/v1/threads/th1/changes": () => ({ status: 201, body: {} }),
    });
    show("/threads/th1");
    await screen.findByRole("heading", { name: "Changes" });
    expect(screen.getByText(/Nothing recorded yet/)).toBeTruthy();
    await waitFor(() => expect(FakeEventSource.last).not.toBeNull());
    FakeEventSource.last?.emit("event", {
      seq: 9,
      at_unix: 1_800_000_000,
      actor_kind: "system",
      actor_user: null,
      kind: "changes.snapshot",
      payload: {
        repo: true,
        branch: "hearth/agent-abc",
        head: "1234567890abcdef",
        base: "fedcba0987654321",
        commits: [{ sha: "1234567890abcdef", subject: "add y" }],
        status: [" M README.md"],
        diff: "diff --git a/README.md b/README.md\n@@ -1 +1,2 @@\n hello\n+y\n",
        truncated: false,
      },
    });
    const card = (await screen.findByRole("heading", { name: "Changes" })).closest("section") as HTMLElement;
    await within(card).findByText("hearth/agent-abc");
    expect(within(card).getByText("add y")).toBeTruthy();
    expect(within(card).getByText("+1")).toBeTruthy();
    expect(within(card).getByText("+y")).toBeTruthy();
    await userEvent.click(within(card).getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/changes")).toBe(true));
  });

  it("removes a worktree, and asks again before discarding uncommitted changes", async () => {
    let calls = 0;
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/tasks": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/worktrees": () => ({
        body: [
          {
            id: 7,
            thread: "c1",
            thread_title: "brancher",
            thread_state: "idle",
            repo: "/root/repo",
            path: "/root/.hearth/worktrees/abc",
            branch: "hearth/agent-abc",
            base: "fedcba0987654321",
            created_at_unix: 1_800_000_000,
            uncommitted: 1,
            commits: 1,
            checked_at_unix: 1_800_000_000,
          },
        ],
      }),
      "POST /api/v1/teams/acme/machines/dev/worktrees/7/remove": (_url, body) => {
        calls += 1;
        return (body as { force: boolean }).force
          ? { status: 204 }
          : { status: 409, body: { error: "hearth/agent-abc has uncommitted changes; confirm to discard them" } };
      },
    });
    show("/machines/acme/dev/threads");
    const list = (await screen.findByRole("heading", { name: "Worktrees" })).closest("section") as HTMLElement;
    expect(within(list).getByText(/1 commit, 1 file not committed/)).toBeTruthy();
    await userEvent.click(within(list).getByRole("button", { name: "Remove…" }));
    const dialog = await screen.findByRole("dialog", { name: "Remove hearth/agent-abc" });
    await userEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await within(dialog).findByText("It has uncommitted changes. Removing it now discards them.");
    await userEvent.click(within(dialog).getByRole("button", { name: "Discard changes and remove" }));
    await waitFor(() => expect(calls).toBe(2));
    const bodies = requests.filter((r) => r.url.endsWith("/worktrees/7/remove")).map((r) => r.body);
    expect(bodies).toEqual([{ force: false }, { force: true }]);
  });
});

const routine = (over: Partial<Routine> = {}): Routine => ({
  id: "r1",
  name: "nightly",
  schedule: "0 3 * * *",
  time_zone: "UTC",
  message: "check the build\nand say what broke",
  model: null,
  mode: "auto",
  workdir: "/root",
  verify: null,
  token_budget: 200_000,
  runs_as: "u1",
  runs_as_email: "alice@example.test",
  enabled: true,
  paused_reason: null,
  next_due_at_unix: Math.round(Date.now() / 1000) + 3 * 3600,
  created_at_unix: 1_800_000_000,
  updated_at_unix: 1_800_000_000,
  last: {
    id: 4,
    outcome: "started",
    due_at_unix: 1_800_000_000,
    fired_at_unix: 1_800_000_000,
    manual_by: null,
    detail: null,
    thread: { id: "th8", title: "nightly · 2027-01-15 03:00 UTC", state: "idle" },
  },
  ...over,
});

/** The machine's threads page with `routines`, as `role`. */
function machinePage(role: MachineRole, routines: Routine[], more: Record<string, Handler> = {}) {
  serve({
    "GET /api/v1/me": () => ({ body: me("member") }),
    "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs(role) }),
    "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
    "GET /api/v1/teams/acme/machines/dev/tasks": () => ({ body: [] }),
    "GET /api/v1/teams/acme/machines/dev/worktrees": () => ({ body: [] }),
    "GET /api/v1/teams/acme/machines/dev/routines": () => ({ body: routines }),
    ...more,
  });
  show("/machines/acme/dev/threads");
}

async function routinesCard() {
  return (await screen.findByRole("heading", { name: "Routines" })).closest("section") as HTMLElement;
}

describe("routines", () => {
  it("shows a routine's schedule, runner and last thread; an editor pauses and runs it", async () => {
    machinePage("editor", [routine()], {
      "PATCH /api/v1/routines/r1": (_url, body) => ({ body: routine({ ...(body as object), next_due_at_unix: null }) }),
      "POST /api/v1/routines/r1/run": () => ({ status: 201, body: { thread: "th9" } }),
    });
    const card = await routinesCard();
    await within(card).findByText("nightly");
    expect(within(card).getByText("0 3 * * *")).toBeTruthy();
    expect(within(card).getByText("next in 3 hours")).toBeTruthy();
    expect(within(card).getByText("check the build"), "the task's first line").toBeTruthy();
    expect(within(card).getByText(/Runs as alice@example.test/)).toBeTruthy();
    expect(within(card).getByRole("link", { name: "nightly · 2027-01-15 03:00 UTC" }).getAttribute("href")).toBe(
      "/threads/th8",
    );
    await userEvent.click(within(card).getByRole("button", { name: "Pause" }));
    await waitFor(() =>
      expect(requests.find((r) => r.method === "PATCH")?.body, "pausing sends only that").toEqual({ enabled: false }),
    );
    await userEvent.click(within(card).getByRole("button", { name: "Run now" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/th9"));
  });

  it("shows a viewer routines without the buttons, and why Hearth paused one", async () => {
    machinePage("viewer", [
      routine({
        enabled: false,
        next_due_at_unix: null,
        paused_reason: "not allowed to thread.create",
        last: { ...routine().last!, outcome: "skipped_access", thread: null, detail: "not allowed to thread.create" },
      }),
    ]);
    const card = await routinesCard();
    await within(card).findByText("nightly");
    expect(within(card).getByText("paused")).toBeTruthy();
    expect(within(card).getByText("Paused by Hearth: not allowed to thread.create")).toBeTruthy();
    expect(within(card).getByText(/last: skipped: no access/)).toBeTruthy();
    expect(within(card).queryByRole("button"), "viewers change nothing").toBeNull();
  });

  it("hides the card from a viewer when there are no routines", async () => {
    machinePage("viewer", []);
    await screen.findByRole("heading", { name: "Threads on this machine" });
    await waitFor(() => expect(requests.some((r) => r.url.endsWith("/routines"))).toBe(true));
    expect(screen.queryByRole("heading", { name: "Routines" })).toBeNull();
  });

  it("adds a routine, showing the server's reason for refusing a schedule", async () => {
    let posts = 0;
    machinePage("editor", [], {
      "POST /api/v1/teams/acme/machines/dev/routines": (_url, body) => {
        posts += 1;
        return (body as { schedule: string }).schedule === "* * * * *"
          ? { status: 400, body: { error: '"* * * * *" fires 1 min apart; routines fire at most every 5 min' } }
          : { status: 201, body: routine() };
      },
    });
    const card = await routinesCard();
    await within(card).findByText("No routines yet.");
    await userEvent.click(within(card).getByRole("button", { name: "New routine" }));
    const form = within(card).getByRole("form", { name: "New routine" });
    await userEvent.click(within(form).getByRole("button", { name: "Add routine" }));
    expect(within(form).getByText("Name it."), "checked before sending").toBeTruthy();
    expect(posts).toBe(0);
    await userEvent.type(within(form).getByLabelText("Name"), "nightly");
    const schedule = within(form).getByLabelText("Schedule");
    await userEvent.clear(schedule);
    await userEvent.type(schedule, "* * * * *");
    const zone = within(form).getByLabelText("Time zone");
    await userEvent.clear(zone);
    await userEvent.type(zone, "Europe/Paris");
    await userEvent.type(within(form).getByLabelText("Task"), "check the build");
    await userEvent.click(within(form).getByRole("button", { name: "Add routine" }));
    await within(form).findByText(/routines fire at most every 5 min/);
    await userEvent.clear(schedule);
    await userEvent.type(schedule, "0 3 * * *");
    await userEvent.click(within(form).getByRole("button", { name: "Add routine" }));
    await waitFor(() => expect(within(card).queryByRole("form")).toBeNull());
    expect(requests.filter((r) => r.method === "POST").at(-1)?.body).toEqual({
      name: "nightly",
      schedule: "0 3 * * *",
      time_zone: "Europe/Paris",
      message: "check the build",
      mode: "auto",
      workdir: "/root",
      verify: "",
      token_budget: 200000,
    });
  });

  it("edits only what changed, and removes after confirming", async () => {
    let removed = false;
    machinePage("editor", [routine()], {
      "PATCH /api/v1/routines/r1": () => ({ body: routine() }),
      "DELETE /api/v1/routines/r1": () => {
        removed = true;
        return { status: 204 };
      },
    });
    const card = await routinesCard();
    await userEvent.click(await within(card).findByRole("button", { name: "Edit…" }));
    const form = within(card).getByRole("form", { name: "Edit nightly" });
    expect(within(form).getByText("Saving a change to what it does makes it run as you.")).toBeTruthy();
    const schedule = within(form).getByLabelText("Schedule");
    await userEvent.clear(schedule);
    await userEvent.type(schedule, "30 2 * * *");
    await userEvent.click(within(form).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(requests.find((r) => r.method === "PATCH")?.body).toEqual({ schedule: "30 2 * * *" }));
    await userEvent.click(within(card).getByRole("button", { name: "Remove…" }));
    const dialog = await screen.findByRole("dialog", { name: "Remove nightly" });
    expect(within(dialog).getByText(/threads it started, and its record of firings, stay/)).toBeTruthy();
    await userEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(removed).toBe(true));
  });

  it("says on a thread which routine started it", async () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: { ...thread("idle"), routine_id: "r1", routine_name: "nightly" } }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("viewer") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
    });
    show("/threads/th1");
    const link = await screen.findByRole("link", { name: "nightly" });
    expect(link.getAttribute("href")).toBe("/machines/acme/dev/threads#routines");
    expect(link.closest("p")?.textContent).toBe("Started by the routine nightly.");
  });
});
