import { machineFixture } from "./contractFixtures";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useLocation, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { routes } from "../src/routes";
import { BUNDLED_PROFILES } from "../src/harness/profile";
import type { UsageSnapshot } from "../src/telemetry";
import { STARTING_PROMPT } from "../src/loops";
import type {
  AuditRow,
  HearthNotification,
  Inbox,
  Loop,
  Machine,
  Teammate,
  TeammateDetail,
  MachineRole,
  Me,
  Member,
  Routine,
  SessionInfo,
  TeamRole,
  Thread,
  ThreadEvent,
} from "../src/types";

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
    requests.push({ method, url: url.pathname + url.search, body });
    const handler = handlers[`${method} ${url.pathname}`];
    if (url.pathname === "/api/v1/csrf") return new Response(JSON.stringify({ csrf: "t" }), { status: 200 });
    if (!handler && method === "GET" && /^\/api\/v1\/teams\/[^/]+\/machines\/[^/]+\/providers$/.test(url.pathname)) {
      return new Response(JSON.stringify([{ id: "builtin", display_name: "Built-in", availability: { state: "available" } }]));
    }
    if (!handler) return new Response(JSON.stringify({ error: `no fake for ${method} ${url.pathname}` }), { status: 404 });
    const r = await handler(url, body);
    return new Response(r.body === undefined ? null : JSON.stringify(r.body), { status: r.status ?? 200 });
  });
}

const me = (role: TeamRole): Me => ({
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [{ slug: "acme", name: "Acme", role }],
  login: "alice",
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

beforeEach(() => {
  vi.unstubAllGlobals();
  // jsdom has no layout observer; the real-browser checks cover menu placement.
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  localStorage.removeItem("hearth.ui-profile.v1.u1");
});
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

  it("offers the team's only owner no role change and no removal, as the server refuses both", async () => {
    serve({ "GET /api/v1/me": () => ({ body: me("owner") }), "GET /api/v1/teams/acme/members": () => ({ body: members }) });
    show("/teams/acme");
    await screen.findByText("olga@example.test");
    expect(screen.queryByLabelText("Role for olga@example.test"), "no role picker for the last owner").toBeNull();
    const olgaRow = screen.getAllByRole("row").find((r) => within(r).queryByText("olga@example.test"))!;
    expect(within(olgaRow).queryByRole("button"), "no remove for the last owner").toBeNull();
    expect(within(olgaRow).getByText("The team's only owner: make another owner first")).toBeTruthy();
    expect(screen.getByLabelText("Role for bob@example.test"), "other members stay changeable").toBeTruthy();
  });

  it("removes a member only after confirming, and shows the server's refusal", async () => {
    // Two owners, so Olga's removal is offered; the server can still refuse it
    // (another owner left in the meantime).
    const twoOwners: Member[] = [...members, { email: "pat@example.test", display_name: "Pat", role: "owner", added_at_unix: 1 }];
    serve({
      "GET /api/v1/me": () => ({ body: me("owner") }),
      "GET /api/v1/teams/acme/members": () => ({ body: twoOwners }),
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
  it("leaves the authenticated shell after logout clears its session cache", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/me/sessions": () => ({ body: sessions }),
      "POST /auth/web/logout": () => ({ status: 204 }),
    });
    show("/account/security");
    await screen.findByText("https://idp.test");
    await userEvent.click(screen.getByRole("button", { name: "Sign out" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/signed-out"));
    expect(screen.queryByRole("navigation", { name: "Workspace" })).toBeNull();
    expect(screen.queryByText("https://idp.test")).toBeNull();
  });

  it("shows the Audit link only to team admins", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/members": () => ({ body: members }),
    });
    show("/teams/acme");
    const workspace = await screen.findByRole("navigation", { name: "Workspace" });
    expect(within(workspace).queryByRole("link", { name: /^Audit$/ })).toBeNull();
  });

  it("gives every sidebar link its own icon", async () => {
    const admin = me("owner");
    serve({
      "GET /api/v1/me": () => ({ body: { ...admin, user: { ...admin.user, instance_admin: true } } }),
      "GET /api/v1/teams/acme/members": () => ({ body: members }),
    });
    show("/teams/acme");
    const workspace = await screen.findByRole("navigation", { name: "Workspace" });
    const account = screen.getByRole("navigation", { name: "Account" });
    const links = [...within(workspace).getAllByRole("link"), ...within(account).getAllByRole("link")];
    const icons = links.map((link) => ({
      label: link.textContent,
      icon: [...(link.querySelector("svg")?.classList ?? [])].find((c) => c.startsWith("lucide-")),
    }));
    expect(icons.map((i) => i.label)).toEqual(expect.arrayContaining(["Tasks", "Notes", "Skills", "Your notes", "Redaction"]));
    const shared = icons.filter((i) => !i.icon || icons.some((o) => o !== i && o.icon === i.icon));
    expect(
      shared.map((i) => `${i.label}: ${i.icon ?? "none"}`),
      "sidebar links that share an icon",
    ).toEqual([]);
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
  requires_workspace_migration: false,
  requires_verify_review: false,
  team: "acme",
  machine: "dev",
  parent_thread_id: null,
  depth: 0,
  routine_id: null,
  routine_name: null,
  teammate_id: null,
  teammate_handle: null,
  preamble: null,
});

const machineAs = (role: MachineRole): Machine => machineFixture({ my_role: role, can_share: role === "owner" });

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
  async function open(role: MachineRole, events: ThreadEvent[] = journal) {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread("waiting_approval") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs(role) }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("waiting_approval")] }),
      "POST /api/v1/threads/th1/tool-calls/d1/approve": () => ({ status: 202 }),
      "POST /api/v1/threads/th1/tool-calls/q1/answer": () => ({ status: 202 }),
      "POST /api/v1/threads/th1/tool-calls/q1/deny": () => ({ status: 202 }),
    });
    show("/threads/th1");
    await screen.findByRole("heading", { name: "ship it" });
    await waitFor(() => expect(FakeEventSource.last?.url).toBe("/api/v1/threads/th1/events"));
    for (const e of events) FakeEventSource.last?.emit("event", e);
  }

  it("says which messages another thread's agent wrote", async () => {
    await open("owner", [
      journal[0],
      {
        seq: 2,
        at_unix: 2,
        actor_kind: "agent",
        actor_user: "u1",
        kind: "user.message",
        payload: { text: "count again", by_thread: "parent-1" },
      },
    ]);
    await screen.findByText(/count again/);
    const links = screen.getAllByRole("link", { name: "another thread's agent" });
    expect(links.map((link) => link.getAttribute("href"))).toEqual(["/threads/parent-1"]);
  });

  /** The agent asks instead of running something. */
  const asked: ThreadEvent[] = [
    journal[0],
    {
      ...journal[1],
      payload: { text: "", tool_calls: [{ id: "q1", name: "ask", arguments: JSON.stringify({ questions: [{
        id: "sudo", header: "Privilege boundary", question: "How should I close the remaining human-sudo boundary?",
        options: [
          { label: "Remove guest sudo", description: "Fail closed; human sudo stops working.", recommended: true },
          { label: "Preserve sudo", description: "Keep the capability; keep the gate blocked." },
        ] }] }) }] },
    },
    { ...journal[2], payload: { call_id: "q1" } },
  ];

  it("lets an editor answer the agent's question where the composer was", async () => {
    await open("editor", asked);
    await screen.findByRole("group", { name: /How should I close the remaining human-sudo boundary\?/ });
    expect(screen.queryByRole("button", { name: "Approve" }), "a question is answered, not approved").toBeNull();
    await userEvent.click(screen.getByRole("radio", { name: /Remove guest sudo/ }));
    await userEvent.click(screen.getByRole("button", { name: "Submit" }));
    await waitFor(() =>
      expect(requests.find((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/tool-calls/q1/answer")?.body).toEqual({
        answers: [{ id: "sudo", choices: ["Remove guest sudo"], other: null }],
      }),
    );
  });

  it("lets an editor decline the agent's question", async () => {
    await open("editor", asked);
    await userEvent.click(await screen.findByRole("button", { name: "Decline" }));
    await waitFor(() =>
      expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/tool-calls/q1/deny")).toBe(true),
    );
  });

  it("lets an editor approve the call that waits", async () => {
    await open("editor");
    const call = await screen.findByText('{"env":"prod"}');
    expect(within(call.closest("li") as HTMLElement).getByText("deploy")).toBeTruthy();
    expect(within(call.closest("li") as HTMLElement).getByText("waits for approval")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/tool-calls/d1/approve")).toBe(true),
    );
    // The journal says what happened next.
    FakeEventSource.last?.emit("event", { ...journal[2], seq: 4, kind: "tool.approved" });
    expect(await screen.findByText("approved")).toBeTruthy();
    // While the agent waits, only a message addressed to a teammate can go.
    const send = screen.getByRole("button", { name: "Send" });
    await userEvent.type(screen.getByRole("textbox", { name: "Message" }), "more please");
    expect(send).toHaveProperty("disabled", true);
    await userEvent.clear(screen.getByRole("textbox", { name: "Message" }));
    await userEvent.type(screen.getByRole("textbox", { name: "Message" }), "@reviewer have a look");
    expect(send).toHaveProperty("disabled", false);
  });

  it("shows a viewer the pending call without the buttons", async () => {
    await open("viewer");
    await screen.findByText('{"env":"prod"}');
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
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


describe("the chat", () => {
  const mates: Teammate[] = [
    { id: "m1", handle: "reviewer", name: "Reviewer", machine: "dev", brief: "", status: "idle", current: null, waiting: 0 },
    { id: "m2", handle: "scribe", name: "Scribe", machine: "dev", brief: "", status: "idle", current: null, waiting: 0 },
  ];
  async function chat(state: Thread["state"], role: MachineRole = "editor", extra: Record<string, Handler> = {}) {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread(state) }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs(role) }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread(state)] }),
      "GET /api/v1/teams/acme/teammates": () => ({ body: mates }),
      "POST /api/v1/threads/th1/messages": () => ({ status: 202 }),
      "POST /api/v1/threads/th1/cancel": () => ({ status: 202 }),
      "POST /api/v1/threads/th1/tool-calls/d1/deny": () => ({ status: 202 }),
      ...extra,
    });
    show("/threads/th1");
    await screen.findByRole("heading", { name: "ship it" });
    await waitFor(() => expect(FakeEventSource.last?.url).toBe("/api/v1/threads/th1/events"));
  }
  const sent = () => requests.filter((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/messages");

  it("copies sent and received messages", async () => {
    await chat("idle", "editor", {
      "GET /api/v1/threads/th1": () => ({ body: { ...thread("idle"), provider: "builtin" } }),
    });
    FakeEventSource.last?.emit("event", journal[0]);
    FakeEventSource.last?.emit("event", { seq: 2, at_unix: 2, actor_kind: "assistant", actor_user: null, kind: "assistant.message", payload: { text: "The reply", tool_calls: [] } });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Copy this message" }));
    expect(await navigator.clipboard.readText()).toBe("ship it");
    await user.click(screen.getByRole("button", { name: "Copy this reply" }));
    expect(await navigator.clipboard.readText()).toBe("The reply");
  });

  it("forks from an edited prompt", async () => {
    await chat("idle", "editor", {
      "GET /api/v1/threads/th1": () => ({ body: { ...thread("idle"), provider: "builtin" } }),
      "POST /api/v1/threads/th1/revert": () => ({ status: 201, body: { ...thread("idle"), id: "th2" } }),
      "GET /api/v1/threads/th2": () => ({ body: { ...thread("idle"), id: "th2", provider: "builtin" } }),
    });
    FakeEventSource.last?.emit("event", journal[0]);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Revert" }));
    const editor = screen.getByRole("textbox", { name: "Revert and edit this message" });
    await user.clear(editor);
    await user.type(editor, "ship safely");
    await user.click(screen.getByRole("button", { name: "Start new thread" }));
    await waitFor(() => expect(requests.find(r => r.url === "/api/v1/threads/th1/revert")?.body).toEqual({ before_seq: 1, message: "ship safely" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/th2"));
  });

  it("projects the immutable provider without exposing native binding details", async () => {
    await chat("idle", "editor", {
      "GET /api/v1/threads/th1": () => ({ body: { ...thread("idle"), provider: "codex", provider_binding: {
        digest: "binding-digest-internal", snapshot: { native_session_id: "native-secret-session", token: "secret-provider-token" },
      } } }),
    });
    await userEvent.click(await screen.findByRole("button", { name: "Session details" }));
    expect(screen.getByRole("region", { name: "Session details" }).textContent).toContain("Codex");
    expect(screen.queryByRole("combobox", { name: "Provider" })).toBeNull();
    expect(document.body.textContent).not.toContain("native-secret-session");
    expect(document.body.textContent).not.toContain("secret-provider-token");
    expect(document.body.textContent).not.toContain("binding-digest-internal");
  });

  it("changes the harness layout mid-stream without changing its session or draft", async () => {
    await chat("running");
    await screen.findByText("Appearance is local to this browser. Server profile storage is unavailable.");
    const source = FakeEventSource.last!;
    source.emit("delta", { text: "A live answer" });
    const message = screen.getByRole("textbox", { name: "Message" });
    await userEvent.type(message, "@reviewer unsent draft");
    await userEvent.click(screen.getByRole("button", { name: "Appearance" }));
    await userEvent.selectOptions(screen.getByRole("combobox", { name: "Interface" }), "workbench");
    expect(FakeEventSource.last).toBe(source);
    expect(screen.getByRole("textbox", { name: "Message" })).toBe(message);
    expect(message).toHaveProperty("value", "@reviewer unsent draft");
    expect(screen.getByText("A live answer")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Stop session" })).toBeTruthy();
  });

  it("keeps an outstanding approval outside the customizable layout", async () => {
    await chat("waiting_approval");
    for (const event of journal) FakeEventSource.last?.emit("event", event);
    await screen.findByRole("button", { name: "Approve" });
    await screen.findByText("Appearance is local to this browser. Server profile storage is unavailable.");
    await userEvent.click(screen.getByRole("button", { name: "Appearance" }));
    await userEvent.selectOptions(screen.getByRole("combobox", { name: "Interface" }), "claude-style");
    const approvals = screen.getByRole("region", { name: "Thread approvals" });
    expect(within(approvals).getByRole("button", { name: "Approve" })).toBeTruthy();
    expect(within(approvals).getByRole("button", { name: "Deny" })).toBeTruthy();
    expect(screen.getByRole("region", { name: "Hearth session controls" })).toBeTruthy();
  });

  it("keeps generated reports inline when a custom panel profile has no artifacts slot", async () => {
    localStorage.setItem("hearth.ui-profile.v1.u1", JSON.stringify({ ...BUNDLED_PROFILES[0], renderers: { ...BUNDLED_PROFILES[0].renderers, artifact: "panel" } }));
    await chat("idle");
    FakeEventSource.last?.emit("event", { seq: 5, at_unix: 5, kind: "render.shown", payload: { render: 9, title: "Fallback report", height: 300 } });
    const frame = await screen.findByTitle("Fallback report");
    expect(frame.closest("[hidden]")).toBeNull();
    expect(frame.getAttribute("src")).toBe("/api/v1/renders/9?policy=inert-v1");
  });

  it("keeps drafts with their thread while swapping a read-only comparison", async () => {
    const other = { ...thread("idle"), id: "th2", title: "Bob's review", started_by: "u2", parent_thread_id: "th1" };
    await chat("idle", "editor", {
      "GET /api/v1/threads/th2": () => ({ body: other }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("idle"), other] }),
    });
    await userEvent.type(screen.getByRole("textbox", { name: "Message" }), "Alice's unsent work");
    await userEvent.click(screen.getByRole("button", { name: "Open Agents" }));
    await userEvent.click(await screen.findByRole("button", { name: "Compare Bob's review" }));
    const side = await screen.findByRole("region", { name: "Bob's review" });
    expect(within(side).queryByRole("textbox", { name: "Message" })).toBeNull();
    const tabs = screen.getByRole("navigation", { name: "Open threads" });
    await userEvent.click(within(tabs).getByRole("button", { name: /^Bob's review/ }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/th2?compare=th1"));
    const alice = screen.getByRole("region", { name: "ship it" });
    expect((within(alice).getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement).value).toBe("Alice's unsent work");
    expect(within(screen.getByRole("region", { name: "Bob's review" })).queryByRole("button", { name: "Send" })).toBeNull();
    await userEvent.click(within(tabs).getByRole("button", { name: /^ship it/ }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/th1?compare=th2"));
    expect((screen.getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement).value).toBe("Alice's unsent work");
  });

  it("keeps cached thread journals, approvals and drafts bound to their action target", async () => {
    const other = { ...thread("idle"), id: "th2", title: "Second task", parent_thread_id: "th1" };
    await chat("idle", "editor", {
      "GET /api/v1/threads/th2": () => ({ body: other }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("idle"), other] }),
      "POST /api/v1/threads/th1/tool-calls/d1/approve": () => ({ status: 202 }),
    });
    const firstSource = FakeEventSource.last!;
    await userEvent.type(screen.getByRole("textbox", { name: "Message" }), "First draft");
    for (const e of journal) firstSource.emit("event", { ...e, seq: e.seq + 40 });
    await screen.findByRole("region", { name: "Use deploy?" });
    await userEvent.click(screen.getByRole("button", { name: "Open Agents" }));
    await userEvent.click(await screen.findByRole("button", { name: "Compare Second task" }));
    await screen.findByRole("region", { name: "Second task" });
    const secondSource = FakeEventSource.last!;
    secondSource.emit("event", { seq: 1, kind: "user.message", payload: { text: "Second journal" }, at_unix: 1, actor_kind: "user", actor_user: "u1" });
    const second = screen.getByRole("region", { name: "Second task" });
    await within(second).findByText("Second journal");
    await userEvent.type(within(second).getByRole("textbox", { name: "Message" }), "Second draft");
    const tabs = screen.getByRole("navigation", { name: "Open threads" });
    await userEvent.click(within(tabs).getByRole("button", { name: /^Second task/ }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/th2?compare=th1"));
    expect(within(second).queryByRole("button", { name: "Approve" })).toBeNull();
    expect(within(within(second).getByRole("list", { name: "Thread" })).queryByText("ship it")).toBeNull();
    expect((within(second).getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement).value).toBe("Second draft");
    await userEvent.click(within(tabs).getByRole("button", { name: /^ship it/ }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/th1?compare=th2"));
    const first = screen.getByRole("region", { name: "ship it" });
    await userEvent.click(within(first).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(requests.filter(r => r.url.endsWith("/approve")).map(r => r.url)).toEqual(["/api/v1/threads/th1/tool-calls/d1/approve"]));
    firstSource.emit("event", { seq: 44, kind: "tool.approved", payload: { call_id: "d1" }, at_unix: 44, actor_kind: "user", actor_user: "u1" });
    const composer = await within(first).findByRole("textbox", { name: "Message" });
    expect((composer as HTMLTextAreaElement).value).toBe("First draft");
    expect(within(first).queryByText("Second journal")).toBeNull();
  });

  it.each([
    ["write_file", "Write a file on dev?", { path: "/workspace/config", content: "first\r\nlast\n\n" }],
    ["edit_file", "Edit a file on dev?", { path: "/workspace/config", old: "keep\tthis\r\n", new: "delete\n" }],
  ])("discloses every exact %s argument before approval", async (tool, question, args) => {
    await chat("waiting_approval", "editor", {
      "POST /api/v1/threads/th1/tool-calls/file-change/approve": () => ({ status: 202 }),
    });
    FakeEventSource.last?.emit("event", { seq: 1, kind: "assistant.message", payload: { text: "", tool_calls: [{ id: "file-change", name: tool, arguments: JSON.stringify(args) }] }, at_unix: 1, actor_kind: "system", actor_user: null });
    FakeEventSource.last?.emit("event", { seq: 2, kind: "tool.pending", payload: { call_id: "file-change" }, at_unix: 2, actor_kind: "system", actor_user: null });
    const panel = await screen.findByRole("region", { name: question });
    const disclosed = within(panel).getByLabelText("What it would run").textContent!;
    expect(JSON.parse(disclosed)).toEqual(args);
    await userEvent.click(within(panel).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(requests.some(r => r.method === "POST" && r.url === "/api/v1/threads/th1/tool-calls/file-change/approve")).toBe(true));
  });

  it("puts a waiting call in the composer's place: what it would run, Deny or Approve", async () => {
    await chat("waiting_approval");
    for (const e of journal) FakeEventSource.last?.emit("event", e);
    const panel = await screen.findByRole("region", { name: "Use deploy?" });
    expect(within(panel).getByLabelText("What it would run").textContent).toBe('{\n  "env": "prod"\n}');
    expect(screen.queryByRole("textbox", { name: "Message" }), "no message while it waits").toBeNull();
    await userEvent.click(within(panel).getByRole("button", { name: "Deny" }));
    await waitFor(() =>
      expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/tool-calls/d1/deny")).toBe(true),
    );
    FakeEventSource.last?.emit("event", { ...journal[2], seq: 4, kind: "tool.denied" });
    expect(await screen.findByRole("textbox", { name: "Message" }), "the composer is back").toBeTruthy();
    expect(screen.queryByRole("region", { name: "Use deploy?" })).toBeNull();
  });

  it("asks in words, says when a call reaches outside the machine, and keeps the context behind Details", async () => {
    await chat("waiting_approval");
    FakeEventSource.last?.emit("event", journal[0]);
    FakeEventSource.last?.emit("event", journal[1]);
    FakeEventSource.last?.emit("event", { ...journal[2], payload: { call_id: "d1", tool: "deploy", class: "outside" } });
    const panel = await screen.findByRole("region", { name: "Use deploy?" });
    expect(within(panel).getByText("This reaches outside dev; restoring a checkpoint would not undo it.")).toBeTruthy();
    const details = within(panel).getByText("Details").closest("details")!;
    expect(details.open, "the execution context waits behind Details").toBe(false);
    expect(within(details).getByRole("group", { name: "Execution context" }).textContent).toContain("Machine dev");
  });

  it("does not say an inside call reaches outside", async () => {
    await chat("waiting_approval");
    FakeEventSource.last?.emit("event", journal[0]);
    FakeEventSource.last?.emit("event", journal[1]);
    FakeEventSource.last?.emit("event", { ...journal[2], payload: { call_id: "d1", tool: "deploy", class: "inside" } });
    const panel = await screen.findByRole("region", { name: "Use deploy?" });
    expect(within(panel).queryByText(/reaches outside/)).toBeNull();
  });

  it("names the team's rule that holds a call, with its reason and a link to the rules", async () => {
    await chat("waiting_approval");
    const rule = { id: 7, decision: "ask", tool: "deploy", command: null, reason: "deploys need a second look" };
    FakeEventSource.last?.emit("event", journal[0]);
    FakeEventSource.last?.emit("event", journal[1]);
    FakeEventSource.last?.emit("event", { ...journal[2], payload: { call_id: "d1", rule } });
    const panel = await screen.findByRole("region", { name: "Use deploy?" });
    const line = within(panel).getByText(/Held by the team's/);
    expect(line.textContent).toBe("Held by the team's rule #7 (ask before every deploy call): deploys need a second look");
    expect(within(line).getByRole("link", { name: "rule #7" }).getAttribute("href")).toBe("/rules/acme");
  });

  it("names the team's rule that refused a call", async () => {
    await chat("idle");
    const rule = { id: 9, decision: "deny", tool: "bash", command: ["rm", "-rf"], reason: "never delete the tree" };
    FakeEventSource.last?.emit("event", {
      seq: 1, kind: "assistant.message", at_unix: 1, actor_kind: "system", actor_user: null,
      payload: { text: "", tool_calls: [{ id: "r1", name: "bash", arguments: '{"command":"rm -rf build"}' }] },
    });
    FakeEventSource.last?.emit("event", { seq: 2, kind: "tool.denied", payload: { call_id: "r1", tool: "bash", rule }, at_unix: 2, actor_kind: "system", actor_user: null });
    FakeEventSource.last?.emit("event", { seq: 3, kind: "tool.result", payload: { call_id: "r1", tool: "bash", is_error: true, denied: true, rule: 9, output: "Denied by the team's rule #9: never delete the tree. It did not run." }, at_unix: 3, actor_kind: "system", actor_user: null });
    const line = await screen.findByText(/Refused by the team's/);
    expect(line.textContent).toBe("Refused by the team's rule #9 (deny rm -rf): never delete the tree");
  });

  it("lets an owner watch and cancel another starter's thread without steering it", async () => {
    await chat("waiting_approval", "owner", {
      "GET /api/v1/threads/th1": () => ({ body: { ...thread("waiting_approval"), started_by: "u2" } }),
    });
    for (const e of journal) FakeEventSource.last?.emit("event", e);
    await screen.findByText('{"env":"prod"}');
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Deny" })).toBeNull();
    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Change mode" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(requests.some((r) => r.url === "/api/v1/threads/th1/cancel")).toBe(true));
    expect(sent()).toEqual([]);
  });

  it("blocks continuation of an unreviewed legacy verification command", async () => {
    await chat("waiting_approval", "owner", {
      "GET /api/v1/threads/th1": () => ({ body: { ...thread("waiting_approval"), requires_verify_review: true } }),
    });
    for (const e of journal) FakeEventSource.last?.emit("event", e);
    await screen.findByText(/unreviewed teammate verification command/);
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
    expect(screen.getByRole("button", { name: "Stop" })).toBeTruthy();
  });

  it("keeps legacy history readable and cancellation available without offering continuation", async () => {
    await chat("waiting_approval", "editor", {
      "GET /api/v1/threads/th1": () => ({ body: { ...thread("waiting_approval"), requires_workspace_migration: true } }),
    });
    for (const e of journal) FakeEventSource.last?.emit("event", e);
    expect(await screen.findByText(/An operator must migrate/)).toBeTruthy();
    expect(screen.getByText(/create a new thread there/)).toBeTruthy();
    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    expect(await within(screen.getByRole("list", { name: "Thread" })).findByText("ship it")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/cancel")).toBe(true));
    expect(sent()).toEqual([]);
  });

  it("sends on Enter and makes a new line on Shift+Enter", async () => {
    await chat("idle");
    const box = await screen.findByRole("textbox", { name: "Message" });
    await userEvent.type(box, "first line{Shift>}{Enter}{/Shift}second");
    expect((box as HTMLTextAreaElement).value).toBe("first line\nsecond");
    expect(sent()).toEqual([]);
    await userEvent.type(box, "{Enter}");
    await waitFor(() => expect(sent().map((r) => r.body)).toEqual([{ text: "first line\nsecond" }]));
    await waitFor(() => expect((box as HTMLTextAreaElement).value).toBe(""));
  });

  it("suggests teammates as an @ is typed, and Enter takes the first", async () => {
    await chat("running");
    const box = await screen.findByRole("textbox", { name: "Message" });
    await userEvent.type(box, "@");
    const group = await screen.findByRole("group", { name: "Teammates" });
    expect(within(group).getAllByRole("button").map((b) => b.textContent)).toEqual(["@reviewer", "@scribe"]);
    await userEvent.type(box, "re");
    expect(within(screen.getByRole("group", { name: "Teammates" })).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "@reviewer",
    ]);
    await userEvent.type(box, "{Enter}");
    expect((box as HTMLTextAreaElement).value, "completed, not sent").toBe("@reviewer ");
    expect(screen.queryByRole("group", { name: "Teammates" })).toBeNull();
    await userEvent.type(box, "have a look, and ask @sc");
    expect(
      within(screen.getByRole("group", { name: "Teammates" })).getAllByRole("button").map((b) => b.textContent),
      "in passing too",
    ).toEqual(["@scribe"]);
    await userEvent.click(screen.getByRole("button", { name: "@scribe" }));
    expect((box as HTMLTextAreaElement).value).toBe("@reviewer have a look, and ask @scribe ");
    await userEvent.type(box, "{Enter}");
    await waitFor(() => expect(sent().map((r) => r.body)).toEqual([{ text: "@reviewer have a look, and ask @scribe " }]));
  });

  it("stops a working turn", async () => {
    await chat("running");
    await userEvent.click(await screen.findByRole("button", { name: "Stop" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/cancel")).toBe(true));
  });

  it("shows a viewer no composer at all", async () => {
    await chat("idle", "viewer");
    expect(await screen.findByText(/You can watch this thread/)).toBeTruthy();
    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
  });

  it("shows historical HTML source inertly, and a turn's changed files that open the panel", async () => {
    await chat("idle");
    FakeEventSource.last?.emit("event", {
      seq: 5,
      at_unix: 5,
      actor_kind: "system",
      actor_user: null,
      kind: "render.shown",
      payload: { render: 3, title: "Build times", height: 300 },
    });
    FakeEventSource.last?.emit("event", {
      seq: 6,
      at_unix: 6,
      actor_kind: "system",
      actor_user: null,
      kind: "changes.snapshot",
      payload: { repo: true, branch: "main", head: "abc", status: [" M a.rs", "?? b.rs"], diff: "", commits: [] },
    });
    const frame = (await screen.findByTitle("Build times")) as HTMLIFrameElement;
    expect(frame.getAttribute("src")).toBe("/api/v1/renders/3?policy=inert-v1");
    expect(frame.getAttribute("sandbox")).toBe("");
    expect(screen.getByText("2 uncommitted files")).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "View changes" }));
    expect(await screen.findByRole("heading", { name: "Changes" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Side panel" }).getAttribute("aria-expanded")).toBe("true");
    await userEvent.click(screen.getByRole("button", { name: "Close the side panel" }));
    expect(screen.queryByRole("heading", { name: "Changes" })).toBeNull();
  });
});

describe("the sidebar", () => {
  it("lists the team's threads by machine, with what needs a person", async () => {
    const t = (id: string, title: string, machine: string, state: Thread["state"]) => ({
      ...thread(state),
      id,
      title,
      machine,
    });
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/machines": () => ({ body: [] }),
      "GET /api/v1/teams/acme/threads": () => ({
        body: [
          t("a", "fix the build", "dev", "waiting_approval"),
          t("b", "nightly report", "ci", "running"),
          t("c", "tidy docs", "dev", "idle"),
        ],
      }),
    });
    show("/");
    const threads = await screen.findByRole("navigation", { name: "Threads" });
    await within(threads).findByText("fix the build");
    expect(within(threads).getAllByRole("heading").map((h) => h.textContent), "by latest activity").toEqual(["dev", "ci"]);
    const link = (name: string) => within(threads).getByText(name).closest("a") as HTMLElement;
    expect(within(link("fix the build")).getByText("Waits for you")).toBeTruthy();
    expect(within(link("nightly report")).getByText("Working")).toBeTruthy();
    expect(link("tidy docs").querySelector(".pill"), "at rest: no pill").toBeNull();
    await userEvent.click(link("tidy docs"));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/c"));
  });
});

describe("home", () => {
  it("sends the managed model route alongside the advertised provider", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/threads": () => ({ body: [] }),
      "GET /api/v1/models": () => ({ body: { models: ["chat", "small"], default: "chat" } }),
      "GET /api/v1/teams/acme/audit": () => ({ body: { rows: [] } }),
      "GET /api/v1/teams/acme/machines": () => ({ body: [machineAs("editor")] }),
      "GET /api/v1/teams/acme/machines/dev/providers": () => ({ body: [
        { id: "builtin", display_name: "Built-in", availability: { state: "available" } },
        { id: "codex", display_name: "Codex", availability: { state: "available" } },
      ] }),
      "POST /api/v1/teams/acme/machines/dev/threads": () => ({ status: 201, body: { ...thread("running"), id: "new-provider", provider: "codex" } }),
    });
    show("/");
    await userEvent.click(await screen.findByRole("button", { name: "Model: chat" }));
    await userEvent.click(screen.getByRole("option", { name: "small" }));
    await userEvent.click(screen.getByRole("button", { name: "Provider: Built-in" }));
    await userEvent.click(await screen.findByRole("option", { name: "Codex" }));
    expect(screen.getByRole("button", { name: "Model: small" })).toBeTruthy();
    await userEvent.type(screen.getByRole("textbox", { name: "Task" }), "run with codex{Enter}");
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/new-provider"));
    expect(requests.find((r) => r.method === "POST")?.body).toEqual({ message: "run with codex", mode: "ask", workdir: "~", provider: "codex", model: "small" });
  });

  it("admits one pending start and preserves a failed task for retry", async () => {
    let complete!: (response: Served) => void;
    const response = new Promise<Served>(resolve => { complete = resolve; });
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/threads": () => ({ body: [] }),
      "GET /api/v1/models": () => ({ body: { models: ["chat"], default: "chat" } }),
      "GET /api/v1/teams/acme/machines": () => ({ body: [{ ...machineAs("editor"), id: "m", name: "dev" }] }),
      "POST /api/v1/teams/acme/machines/dev/threads": () => response,
    });
    show("/");
    const task = await screen.findByRole("textbox", { name: "Task" });
    await screen.findByRole("button", { name: "Machine: dev" });
    let count = 0;
    try {
      await userEvent.type(task, "do this once{Enter}{Enter}");
      await waitFor(() => expect(requests.some(r => r.method === "POST")).toBe(true));
      count = requests.filter(r => r.method === "POST").length;
    } finally {
      complete({ status: 503, body: { error: "Please retry this task" } });
    }
    await screen.findByText(/Please retry this task/);
    expect(count, "Enter cannot enqueue another start while the first response is pending").toBe(1);
    expect((task as HTMLTextAreaElement).value).toBe("do this once");
    await userEvent.click(screen.getByRole("button", { name: "Start" }));
    await waitFor(() => expect(requests.filter(r => r.method === "POST")).toHaveLength(2));
  });

  it("starts a thread on the chosen machine, and opens it", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/threads": () => ({ body: [] }),
      "GET /api/v1/models": () => ({ body: { models: ["chat", "small"], default: "chat" } }),
      "GET /api/v1/teams/acme/audit": () => ({ body: { rows: [] } }),
      "GET /api/v1/teams/acme/machines": () => ({
        body: [
          { ...machineAs("viewer"), id: "1", name: "watched" },
          { ...machineAs("editor"), id: "2", name: "dev" },
          { ...machineAs("editor"), id: "3", name: "ci" },
        ],
      }),
      "POST /api/v1/teams/acme/machines/ci/threads": () => ({ status: 201, body: { ...thread("running"), id: "new1" } }),
    });
    show("/");
    expect(await screen.findByRole("heading", { name: "What should your agents work on?" })).toBeTruthy();
    await userEvent.click(await screen.findByRole("button", { name: "Machine: dev" }));
    expect(screen.queryByRole("option", { name: /^watched\b/ }), "only machines you steer").toBeNull();
    await userEvent.click(screen.getByRole("option", { name: /^ci\b/ }));
    await userEvent.click(screen.getByRole("button", { name: "Model: chat" }));
    await userEvent.click(screen.getByRole("option", { name: "small" }));
    await userEvent.type(screen.getByRole("textbox", { name: "Task" }), "run the nightly report{Enter}");
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/new1"));
    expect(requests.find((r) => r.method === "POST")?.body).toEqual({
      message: "run the nightly report",
      mode: "ask",
      workdir: "~",
      model: "small",
    });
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
    // The panel opens from the header on Files, and says so in the address.
    const toggle = await screen.findByRole("button", { name: "Side panel" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByRole("heading", { name: "Changes" })).toBeNull();
    await userEvent.click(toggle);
    await screen.findByRole("heading", { name: "Changes" });
    expect(screen.getByTestId("where").textContent).toBe("/threads/th1?changes=1");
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
        commits_truncated: true,
        status: [" M README.md"],
        status_truncated: true,
        diff: "diff --git a/README.md b/README.md\n@@ -1 +1,2 @@\n hello\n+y\n",
        truncated: false,
      },
    });
    const card = (await screen.findByRole("heading", { name: "Changes" })).closest("section") as HTMLElement;
    await within(card).findByText("hearth/agent-abc");
    expect(within(card).getByText("add y")).toBeTruthy();
    expect(within(card).getByText(/Showing the first 50 commits/)).toBeTruthy();
    expect(within(card).getByText(/Showing the first 500 status entries/)).toBeTruthy();
    expect(await within(card).findByText("+y")).toBeTruthy();
    await userEvent.click(within(card).getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url === "/api/v1/threads/th1/changes")).toBe(true));
  });

  it("labels capped worktree counts as lower bounds", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/tasks": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/worktrees": () => ({ body: [{
        id: 7, thread: "c1", thread_title: "brancher", thread_state: "idle",
        repo: "/repo", path: "/worktree", branch: "branch", base: "abc", created_at_unix: 1,
        uncommitted: 500, commits: 50, status_truncated: true, commits_truncated: true,
        checked_at_unix: 1,
      }] }),
    });
    show("/machines/acme/dev/threads");
    expect(await screen.findByText(/at least 50 commits, at least 500 files not committed/)).toBeTruthy();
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

  it("lands a worktree only with a check the person confirmed", async () => {
    let landed = 0;
    const tree = {
      id: 7,
      thread: "c1",
      thread_title: "brancher",
      thread_state: "idle",
      repo: "/root/repo",
      path: "/root/.hearth/worktrees/abc",
      branch: "hearth/agent-abc",
      base: "fedcba0987654321",
      created_at_unix: 1_800_000_000,
      uncommitted: 0,
      commits: 1,
      checked_at_unix: 1_800_000_000,
      target_ref: "refs/heads/main",
      root_check: "cargo test",
      landing: null,
    };
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/tasks": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/worktrees": () => ({ body: [tree] }),
      "POST /api/v1/teams/acme/machines/dev/worktrees/7/land": () => {
        landed += 1;
        return { body: { state: "published", commit: "abc" } };
      },
    });
    show("/machines/acme/dev/threads");
    const list = (await screen.findByRole("heading", { name: "Worktrees" })).closest("section") as HTMLElement;
    await userEvent.click(within(list).getByRole("button", { name: "Land…" }));
    const dialog = await screen.findByRole("dialog", { name: "Land hearth/agent-abc" });
    const check = within(dialog).getByRole("textbox", { name: "Check to run first" }) as HTMLTextAreaElement;
    expect(check.value, "the root thread's check is offered").toBe("cargo test");
    await userEvent.clear(check);
    expect((within(dialog).getByRole("button", { name: "Land" }) as HTMLButtonElement).disabled, "no check, no landing").toBe(true);
    expect(landed).toBe(0);
    await userEvent.type(check, "make check");
    await userEvent.click(within(dialog).getByRole("button", { name: "Land" }));
    await waitFor(() => expect(landed).toBe(1));
    const bodies = requests.filter((r) => r.url.endsWith("/worktrees/7/land")).map((r) => r.body);
    expect(bodies).toEqual([{ check: "make check" }]);
  });

  it("offers no landing for a worktree with no recorded branch", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/tasks": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/worktrees": () => ({
        body: [{ id: 7, thread: "c1", thread_title: "old", thread_state: "idle", repo: "/r", path: "/w/a", branch: "hearth/agent-a", base: "fedcba", created_at_unix: 1, uncommitted: null, commits: null, checked_at_unix: null, target_ref: null }],
      }),
    });
    show("/machines/acme/dev/threads");
    const list = (await screen.findByRole("heading", { name: "Worktrees" })).closest("section") as HTMLElement;
    expect(within(list).queryByRole("button", { name: "Land…" })).toBeNull();
    expect(within(list).getByRole("button", { name: "Remove…" })).toBeTruthy();
  });

  it("starts a thread from the machine page in ask mode unless auto is chosen", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/tasks": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines/dev/worktrees": () => ({ body: [] }),
      "POST /api/v1/teams/acme/machines/dev/threads": () => ({ status: 201, body: { ...thread("running"), id: "from-machine" } }),
    });
    show("/machines/acme/dev/threads");
    await userEvent.click(await screen.findByRole("button", { name: "New thread" }));
    const form = (await screen.findByRole("heading", { name: "Start a thread" })).closest("section") as HTMLElement;
    expect((within(form).getByRole("combobox", { name: "Mode" }) as HTMLSelectElement).value, "a new thread asks first").toBe("ask");
    await userEvent.type(within(form).getByRole("textbox", { name: "Task" }), "tidy the logs");
    await userEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/from-machine"));
    expect(requests.find((r) => r.method === "POST")?.body).toEqual({ message: "tidy the logs", mode: "ask", workdir: "~" });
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
  requires_verify_review: false,
  runs_as_email: "alice@example.test",
  enabled: true,
  paused_reason: null,
  next_due_at_unix: Math.round(Date.now() / 1000) + 3 * 3600,
  created_at_unix: 1_800_000_000,
  updated_at_unix: 1_800_000_000,
  teammate: null,
  wake_check: null,
  last: {
    id: 4,
    outcome: "started",
    due_at_unix: 1_800_000_000,
    fired_at_unix: 1_800_000_000,
    manual_by: null,
    detail: null,
    wake_seen: null,
    thread: { id: "th8", title: "nightly · 2027-01-15 03:00 UTC", state: "idle" },
  },
  quiet: null,
  last_started: null,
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
    "GET /api/v1/teams/acme/machines/dev/loops": () => ({ body: [] }),
    ...more,
  });
  show("/machines/acme/dev/threads");
}

async function routinesCard() {
  return (await screen.findByRole("heading", { name: "Routines" })).closest("section") as HTMLElement;
}

describe("routines", () => {
  it("changes the provider default for future routine threads explicitly", async () => {
    machinePage("editor", [routine({ provider: "codex" })], {
      "PATCH /api/v1/routines/r1": () => ({ body: routine({ provider: "builtin" }) }),
    });
    const card = await routinesCard();
    await userEvent.click(await within(card).findByRole("button", { name: "Edit…" }));
    const form = within(card).getByRole("form", { name: "Edit nightly" });
    await userEvent.selectOptions(within(form).getByRole("combobox", { name: "Provider" }), "builtin");
    await userEvent.click(within(form).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(requests.find((r) => r.method === "PATCH")?.body).toEqual({ provider: "builtin" }));
  });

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
      workdir: "~",
      verify: "",
      token_budget: 200000,
      teammate: "",
      wake_check: "",
    });
  });

  it("folds quiet skips into one line, keeps the last run in view, and sets a wake check", async () => {
    const ran = routine().last!;
    const now = Math.round(Date.now() / 1000);
    machinePage("editor", [
      routine({
        wake_check: "ready_tasks",
        last: {
          ...ran,
          id: 9,
          outcome: "skipped_quiet",
          detail: "no ready tasks on the machine",
          fired_at_unix: now - 600,
          thread: null,
        },
        quiet: { count: 14, since_unix: now - 7200 },
        last_started: ran,
      }),
    ], {
      "PATCH /api/v1/routines/r1": (_url, body) => ({ body: routine(body as Partial<Routine>) }),
    });
    const card = await routinesCard();
    await within(card).findByText("nightly");
    expect(within(card).getByText("wakes on ready tasks")).toBeTruthy();
    expect(within(card).getByText(/quiet ×14 since 2 hours ago \(no ready tasks on the machine\)/)).toBeTruthy();
    expect(
      within(card).getByRole("link", { name: "nightly · 2027-01-15 03:00 UTC" }).getAttribute("href"),
      "the last firing that ran stays in view",
    ).toBe("/threads/th8");
    await userEvent.click(within(card).getByRole("button", { name: "Edit…" }));
    const form = within(card).getByRole("form", { name: "Edit nightly" });
    await userEvent.selectOptions(within(form).getByRole("combobox", { name: /Wake check/ }), "machine_activity");
    await userEvent.click(within(form).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(requests.find((r) => r.method === "PATCH")?.body, "only the check changed").toEqual({
        wake_check: "machine_activity",
      }),
    );
  });

  it("says why a firing was skipped for the budget", async () => {
    machinePage("viewer", [
      routine({
        last: {
          ...routine().last!,
          outcome: "skipped_budget",
          detail: "the person's budget for 2026-11 is spent ($5.00 of $5.00)",
          thread: null,
        },
      }),
    ]);
    const card = await routinesCard();
    await within(card).findByText("nightly");
    expect(
      within(card).getByText(/last: skipped: budget spent \(the person's budget for 2026-11 is spent \(\$5.00 of \$5.00\)\)/),
    ).toBeTruthy();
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

const loop = (over: Partial<Loop> = {}): Loop => ({
  id: "l1",
  workdir: "~/app",
  prompt: "Work from PLAN.md.\nOne item each time.",
  exit: "cargo test",
  verify: null,
  max_iterations: 10,
  token_budget: 100_000,
  tokens_used: 42_000,
  no_progress_after: 3,
  carry_exit_output: true,
  mode: "auto",
  model: null,
  state: "running",
  reason: null,
  created_at_unix: Math.floor(Date.now() / 1000) - 3600,
  ended_at_unix: null,
  started_by: "Alice",
  started_by_id: "u1",
  current: { thread: "t3", number: 3, state: "running" },
  ...over,
});

async function loopsCard() {
  return (await screen.findByRole("heading", { name: "Loops" })).closest("section") as HTMLElement;
}

describe("loops", () => {
  it("shows each loop's check, tokens and budget left, and its iterations with what the check said", async () => {
    const ended = Math.floor(Date.now() / 1000) - 120;
    machinePage("editor", [], {
      "GET /api/v1/teams/acme/machines/dev/loops": () => ({
        body: [loop(), loop({ id: "l2", state: "passed", reason: "the exit check passed", current: null })],
      }),
      "GET /api/v1/teams/acme/machines/dev/loops/l1": () => ({
        body: loop({
          iterations: [
            { number: 1, thread: "t1", outcome: "idle", exit_status: 1, output: "2 tests failed", tokens: 20_000, digest: "a", started_at_unix: ended - 60, ended_at_unix: ended },
            { number: 2, thread: "t2", outcome: "failed", exit_status: null, output: "", tokens: 22_000, digest: "b", started_at_unix: ended - 30, ended_at_unix: ended },
          ],
        }),
      }),
    });
    const card = await loopsCard();
    const [first, second] = await within(card).findAllByRole("listitem");
    expect(within(first).getByText("Running")).toBeTruthy();
    expect(within(first).getByText("Work from PLAN.md."), "the prompt's first line").toBeTruthy();
    expect(within(first).getByText("cargo test")).toBeTruthy();
    const tokenUsage = `${(42000).toLocaleString()} of ${(100000).toLocaleString()} tokens, ${(58000).toLocaleString()} left`;
    const loopSummary = `3 of 10 iterations · ${tokenUsage} · started by Alice`.replace(/\s+/g, " ");
    expect(within(first).getByText(loopSummary, { exact: false })).toBeTruthy();
    expect(within(first).getByRole("link", { name: "its thread" }).getAttribute("href")).toBe("/threads/t3");
    expect(within(second).getByText("Passed")).toBeTruthy();
    expect(within(second).getByText("Why: the exit check passed")).toBeTruthy();
    expect(within(second).queryByRole("link", { name: "its thread" }), "an ended loop has no current iteration").toBeNull();

    await userEvent.click(within(first).getByRole("button", { name: "Iterations" }));
    const table = await within(first).findByRole("table");
    const rows = within(table).getAllByRole("row").slice(1);
    expect(rows.map((r) => within(r).getAllByRole("cell")[0].textContent)).toEqual(["Iteration 1", "Iteration 2"]);
    expect(within(rows[0]).getByRole("link", { name: "Iteration 1" }).getAttribute("href")).toBe("/threads/t1");
    expect(within(rows[0]).getByText("exit 1")).toBeTruthy();
    expect(within(rows[0]).getByText("2 tests failed")).toBeTruthy();
    expect(within(rows[0]).getByText((20_000).toLocaleString().replace(/\s+/g, " "))).toBeTruthy();
    expect(within(rows[1]).getByText("did not finish")).toBeTruthy();
    expect(within(rows[1]).getByText("Failed"), "how the thread ended").toBeTruthy();
    expect(within(rows[1]).queryByText("Output"), "no output, no disclosure").toBeNull();
  });

  it("a viewer sees the loops and their iterations but cannot start, pause or stop one", async () => {
    machinePage("viewer", [], {
      "GET /api/v1/teams/acme/machines/dev/loops": () => ({ body: [loop()] }),
    });
    const card = await loopsCard();
    await within(card).findByText("Running");
    expect(within(card).getByRole("button", { name: "Iterations" })).toBeTruthy();
    for (const name of ["New loop", "Pause", "Resume", "Stop…"]) {
      expect(within(card).queryByRole("button", { name }), name).toBeNull();
    }
  });

  it("an editor pauses and stops a loop; only its starter is offered Resume", async () => {
    machinePage("editor", [], {
      "GET /api/v1/teams/acme/machines/dev/loops": () => ({
        body: [
          loop(),
          loop({ id: "l2", state: "paused", reason: "paused by a person" }),
          loop({ id: "l3", state: "paused", started_by: "Bob", started_by_id: "u2" }),
        ],
      }),
      "POST /api/v1/teams/acme/machines/dev/loops/l1/pause": () => ({ body: loop({ state: "paused" }) }),
      "POST /api/v1/teams/acme/machines/dev/loops/l2/resume": () => ({ body: loop({ id: "l2" }) }),
      "POST /api/v1/teams/acme/machines/dev/loops/l1/stop": () => ({ body: loop({ state: "stopping" }) }),
    });
    const card = await loopsCard();
    const [running, mine, theirs] = await within(card).findAllByRole("listitem");
    expect(within(mine).getByText("Paused: paused by a person")).toBeTruthy();
    expect(within(theirs).queryByRole("button", { name: "Resume" }), "Bob's loop acts as Bob").toBeNull();
    expect(within(theirs).getByRole("button", { name: "Stop…" })).toBeTruthy();

    await userEvent.click(within(running).getByRole("button", { name: "Pause" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url.endsWith("/loops/l1/pause"))).toBe(true));
    await userEvent.click(within(mine).getByRole("button", { name: "Resume" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url.endsWith("/loops/l2/resume"))).toBe(true));

    await userEvent.click(within(running).getByRole("button", { name: "Stop…" }));
    const dialog = await screen.findByRole("dialog", { name: "Stop the loop" });
    expect(requests.some((r) => r.url.endsWith("/stop")), "nothing stops before the confirmation").toBe(false);
    await userEvent.click(within(dialog).getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url.endsWith("/loops/l1/stop"))).toBe(true));
  });

  it("a new loop starts from the starting prompt and sends what was asked", async () => {
    machinePage("editor", [], {
      "POST /api/v1/teams/acme/machines/dev/loops": () => ({ status: 201, body: loop() }),
    });
    const card = await loopsCard();
    expect(await within(card).findByText("No loops yet.")).toBeTruthy();
    await userEvent.click(within(card).getByRole("button", { name: "New loop" }));
    const form = within(card).getByRole("form", { name: "New loop" });
    const prompt = within(form).getByRole("textbox", { name: /Prompt/ }) as HTMLTextAreaElement;
    expect(prompt.value).toBe(STARTING_PROMPT);

    await userEvent.click(within(form).getByRole("button", { name: "Start loop" }));
    expect(await within(form).findByText("The command that ends the loop when it exits 0.")).toBeTruthy();
    expect(requests.some((r) => r.method === "POST"), "nothing is sent without an exit check").toBe(false);

    await userEvent.type(within(form).getByRole("textbox", { name: /Exit check/ }), "cargo test");
    const most = within(form).getByRole("textbox", { name: /Most iterations/ });
    await userEvent.clear(most);
    await userEvent.type(most, "5");
    await userEvent.click(within(form).getByRole("checkbox", { name: /how the last check went/ }));
    await userEvent.click(within(form).getByRole("button", { name: "Start loop" }));
    await waitFor(() =>
      expect(requests.find((r) => r.method === "POST" && r.url.endsWith("/loops"))?.body).toEqual({
        prompt: STARTING_PROMPT,
        exit: "cargo test",
        max_iterations: 5,
        token_budget: 1_000_000,
        no_progress_after: 3,
        carry_exit_output: false,
        mode: "auto",
        workdir: "~",
      }),
    );
  });
});

const mate = (over: Partial<Teammate> = {}): Teammate => ({
  id: "m1",
  handle: "reviewer",
  name: "Reviewer",
  machine: "dev",
  brief: "Review payments changes.\nBe strict.",
  status: "waiting",
  current: { id: "th5", title: "review the refund change", state: "waiting_approval" },
  waiting: 1,
  ...over,
});

const mateDetail = (over: Partial<TeammateDetail> = {}): TeammateDetail => ({
  ...mate(),
  model: null,
  mode: "auto",
  workdir: "/root",
  verify: null,
  token_budget: 200_000,
  created_by: "alice@example.test",
  requires_verify_review: false,
  created_at_unix: 1_800_000_000,
  updated_at_unix: 1_800_000_000,
  asks: [
    {
      id: 9,
      message: "check the fix",
      title: null,
      state: "queued",
      detail: null,
      asked_by: "bob@example.test",
      created_at_unix: 1_800_000_000,
      started_at_unix: null,
      thread: null,
    },
    {
      id: 8,
      message: "old job",
      title: null,
      state: "failed",
      detail: "denied: not allowed to thread.create",
      asked_by: "bob@example.test",
      created_at_unix: 1_800_000_000,
      started_at_unix: 1_800_000_000,
      thread: null,
    },
  ],
  work: [
    { id: "th5", title: "review the refund change", state: "waiting_approval", created_at_unix: 1_800_000_000, for: "alice@example.test", routine: null },
    { id: "th4", title: "nightly · 2027-01-15 03:00 UTC", state: "idle", created_at_unix: 1_800_000_000, for: "alice@example.test", routine: "nightly" },
  ],
  ...over,
});

describe("teammates", () => {
  it("changes a teammate provider default without rewriting its history", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/teammates/reviewer": () => ({ body: mateDetail({ provider: "codex" }) }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "PATCH /api/v1/teams/acme/teammates/reviewer": () => ({ body: mateDetail({ provider: "builtin" }) }),
    });
    show("/teammates/acme/reviewer");
    await userEvent.click(await screen.findByRole("button", { name: "Edit…" }));
    const form = screen.getByRole("form", { name: "Edit @reviewer" });
    await userEvent.selectOptions(within(form).getByRole("combobox", { name: "Provider" }), "builtin");
    await userEvent.click(within(form).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(requests.find((r) => r.method === "PATCH")?.body).toEqual({ provider: "builtin" }));
    expect(requests.some(r => r.method === "POST" && r.url.includes("/threads/"))).toBe(false);
  });

  it("lists teammates with what they are on, and adds one on a free machine", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/teammates": () => ({ body: [mate()] }),
      "GET /api/v1/teams/acme/machines": () => ({
        body: [machineAs("editor"), { ...machineAs("editor"), name: "box" }, { ...machineAs("viewer"), name: "ro" }],
      }),
      "POST /api/v1/teams/acme/teammates": () => ({ status: 201, body: mateDetail({ handle: "builder", machine: "box" }) }),
      "GET /api/v1/teams/acme/teammates/builder": () => ({ body: mateDetail({ handle: "builder", machine: "box" }) }),
      "GET /api/v1/teams/acme/machines/box": () => ({ body: { ...machineAs("editor"), name: "box" } }),
    });
    show("/teammates/acme");
    const card = (await screen.findByRole("link", { name: "@reviewer" })).closest("li") as HTMLElement;
    expect(within(card).getByText("Waits for you")).toBeTruthy();
    expect(within(card).getByText("Review payments changes."), "the brief's first line").toBeTruthy();
    expect(within(card).getByRole("link", { name: "review the refund change" }).getAttribute("href")).toBe("/threads/th5");
    expect(within(card).getByText(/1 waiting/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "New teammate" }));
    const form = screen.getByRole("form", { name: "New teammate" });
    const homes = [...(within(form).getByLabelText("Home machine") as HTMLSelectElement).options].map((o) => o.value);
    expect(homes, "machines you edit that are nobody's home").toEqual(["box"]);
    await userEvent.type(within(form).getByLabelText("Handle"), "Builder");
    await userEvent.type(within(form).getByLabelText("Brief"), "Keep the build green.");
    await userEvent.click(within(form).getByRole("button", { name: "Add teammate" }));
    expect(within(form).getByText("a-z, 0-9 and '-', starting with a letter.")).toBeTruthy();
    await userEvent.clear(within(form).getByLabelText("Handle"));
    await userEvent.type(within(form).getByLabelText("Handle"), "builder");
    await userEvent.click(within(form).getByRole("button", { name: "Add teammate" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/teammates/acme/builder"));
    expect(requests.find((r) => r.method === "POST")?.body).toEqual({
      handle: "builder",
      name: "builder",
      machine: "box",
      brief: "Keep the build green.",
      mode: "auto",
      workdir: "~",
      verify: "",
      token_budget: 200000,
    });
  });

  it("asks an editor's teammate for work and shows its inbox", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/teammates/reviewer": () => ({ body: mateDetail() }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "POST /api/v1/teams/acme/teammates/reviewer/asks": (_url, body) => ({
        status: 201,
        body: { ...mateDetail().asks[0], id: 10, message: (body as { message: string }).message },
      }),
      "POST /api/v1/teams/acme/teammates/reviewer/asks/9/cancel": () => ({ body: { ...mateDetail().asks[0], state: "cancelled" } }),
    });
    show("/teammates/acme/reviewer");
    // The Ask box appears once the home machine says this person edits it.
    const askCard = (await screen.findByRole("heading", { name: "Ask @reviewer" })).closest("section") as HTMLElement;
    expect(within(askCard).getByText("it takes this after its current work, acting as you")).toBeTruthy();
    await userEvent.type(within(askCard).getByLabelText("What should it do?"), "look at the logs");
    await userEvent.click(within(askCard).getByRole("button", { name: "Ask" }));
    await within(askCard).findByText("Waiting in its inbox.");
    expect(requests.find((r) => r.url.endsWith("/asks"))?.body).toEqual({ message: "look at the logs" });
    const inbox = screen.getByRole("heading", { name: "Inbox" }).closest("section") as HTMLElement;
    expect(within(inbox).getByText(/asked by bob@example.test/)).toBeTruthy();
    expect(within(inbox).getByText(/denied: not allowed to thread.create/), "what did not start, and why").toBeTruthy();
    await userEvent.click(within(inbox).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(requests.some((r) => r.url.endsWith("/asks/9/cancel"))).toBe(true));
    const work = screen.getByRole("heading", { name: "Recent work" }).closest("section") as HTMLElement;
    expect(within(work).getByText(/routine nightly/)).toBeTruthy();
  });

  it("shows an uncertain teammate ask for reconciliation", async () => {
    const m = mateDetail();
    const uncertain = { ...m.asks[0], state: "uncertain", detail: "start outcome is uncertain; reconciliation required" };
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/teammates/reviewer": () => ({ body: { ...m, asks: [uncertain] } }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
    });
    show("/teammates/acme/reviewer");
    expect(await screen.findByText(/start outcome is uncertain; reconciliation required/)).toBeTruthy();
  });

  it.each(["editor", "owner"] as const)("limits shared verification editing and revalidation as %s", async (role) => {
    const m = mateDetail({ verify: "cargo test", requires_verify_review: true });
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/teammates/reviewer": () => ({ body: m }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs(role) }),
      "PATCH /api/v1/teams/acme/teammates/reviewer": () => ({ body: m }),
    });
    show("/teammates/acme/reviewer");
    await userEvent.click(await screen.findByRole("button", { name: "Edit…" }));
    const form = screen.getByRole("form", { name: "Edit @reviewer" });
    const command = within(form).getByLabelText("Check when done (optional)") as HTMLInputElement;
    expect(command.readOnly).toBe(role === "editor");
    expect(screen.queryByRole("heading", { name: "Ask @reviewer" })).toBeNull();
    if (role === "editor") await userEvent.type(within(form).getByLabelText("Brief"), " amended");
    await userEvent.click(within(form).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(requests.some((r) => r.method === "PATCH")).toBe(true));
    const change = requests.find((r) => r.method === "PATCH")!.body as Record<string, unknown>;
    if (role === "owner") expect(change.verify).toBe("cargo test");
    else expect(change).not.toHaveProperty("verify");
  });

  it("shows a viewer the teammate without ways to change it", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/teammates/reviewer": () => ({ body: mateDetail() }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("viewer") }),
    });
    show("/teammates/acme/reviewer");
    await screen.findByRole("heading", { name: "Inbox" });
    expect(screen.queryByRole("heading", { name: "Ask @reviewer" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit…" })).toBeNull();
  });

  it("edits only what changed, and removes after confirming", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/teams/acme/teammates/reviewer": () => ({ body: mateDetail() }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "PATCH /api/v1/teams/acme/teammates/reviewer": () => ({ body: mateDetail() }),
      "DELETE /api/v1/teams/acme/teammates/reviewer": () => ({ status: 204 }),
      "GET /api/v1/teams/acme/teammates": () => ({ body: [] }),
      "GET /api/v1/teams/acme/machines": () => ({ body: [] }),
    });
    show("/teammates/acme/reviewer");
    await userEvent.click(await screen.findByRole("button", { name: "Edit…" }));
    const form = screen.getByRole("form", { name: "Edit @reviewer" });
    expect(within(form).queryByLabelText("Handle"), "the handle and home stay").toBeNull();
    await userEvent.selectOptions(within(form).getByLabelText("Mode"), "ask");
    await userEvent.click(within(form).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(requests.find((r) => r.method === "PATCH")?.body).toEqual({ mode: "ask" }));
    await userEvent.click(screen.getByRole("button", { name: "Remove…" }));
    const dialog = await screen.findByRole("dialog", { name: "Remove @reviewer" });
    await userEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/teammates/acme"));
  });

  it("says on a thread whose work it is, with what it was told folded away", async () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({
        body: { ...thread("idle"), teammate_id: "m1", teammate_handle: "reviewer", preamble: "You are @reviewer (Reviewer)." },
      }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("viewer") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
    });
    show("/threads/th1");
    const link = await screen.findByRole("link", { name: "@reviewer" });
    expect(link.getAttribute("href")).toBe("/teammates/acme/reviewer");
    const told = screen.getByText("What @reviewer was told as it started").closest("details") as HTMLDetailsElement;
    expect(told.open, "folded").toBe(false);
    expect(within(told).getByText("You are @reviewer (Reviewer).")).toBeTruthy();
  });

  it("lets a routine be the work of the teammate living on its machine", async () => {
    machinePage("editor", [], {
      "GET /api/v1/teams/acme/teammates": () => ({ body: [mate()] }),
      "POST /api/v1/teams/acme/machines/dev/routines": () => ({ status: 201, body: routine({ teammate: "reviewer" }) }),
    });
    const card = await routinesCard();
    await userEvent.click(within(card).getByRole("button", { name: "New routine" }));
    const form = within(card).getByRole("form", { name: "New routine" });
    await userEvent.type(within(form).getByLabelText("Name"), "nightly");
    await userEvent.type(within(form).getByLabelText("Task"), "review today's merges");
    await userEvent.click(within(form).getByRole("checkbox", { name: /As @reviewer's work/ }));
    await userEvent.click(within(form).getByRole("button", { name: "Add routine" }));
    await waitFor(() =>
      expect((requests.find((r) => r.method === "POST")?.body as { teammate: string }).teammate).toBe("reviewer"),
    );
  });
});

const note = (over: Partial<HearthNotification>): HearthNotification => ({
  id: 1,
  kind: "approval",
  title: '"deploy" waits for your decision',
  body: 'deploy: {"env":"prod"}',
  thread: "th1",
  teammate: null,
  routine: null,
  team: "acme",
  routine_machine: null,
  created_at_unix: 1_800_000_000,
  read_at_unix: null,
  ...over,
});

describe("inbox", () => {
  const items = [
    note({ id: 3, kind: "routine_paused", title: 'Routine "nightly" paused', thread: null, routine: "r1", routine_machine: "dev", body: "denied: not allowed to thread.create" }),
    note({ id: 2, kind: "ask_failed", title: "@reviewer could not start your ask", thread: null, teammate: "reviewer" }),
    note({ id: 1 }),
  ];

  it("shows the unread count and leads each notification to what it is about", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 3, items } satisfies Inbox }),
      "POST /api/v1/me/notifications/read": () => ({ body: { read: 1 } }),
    });
    show("/inbox");
    const account = await screen.findByRole("navigation", { name: "Account" });
    expect(await within(account).findByRole("link", { name: "Inbox, 3 unread" })).toBeTruthy();
    const link = (name: string) => screen.getByRole("link", { name }).getAttribute("href");
    expect(await screen.findByText("routine paused")).toBeTruthy();
    expect(link('Routine "nightly" paused')).toBe("/machines/acme/dev/threads#routines");
    expect(link("@reviewer could not start your ask")).toBe("/teammates/acme/reviewer");
    expect(link('"deploy" waits for your decision')).toBe("/threads/th1");
    await userEvent.click(screen.getByRole("link", { name: '"deploy" waits for your decision' }));
    await waitFor(() => expect(requests.find((r) => r.method === "POST")?.body).toEqual({ ids: [1] }));
  });

  it("marks everything read at once", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 3, items } }),
      "POST /api/v1/me/notifications/read": () => ({ body: { read: 3 } }),
    });
    show("/inbox");
    await userEvent.click(await screen.findByRole("button", { name: "Mark all read" }));
    await waitFor(() => expect(requests.find((r) => r.method === "POST")?.body).toEqual({}));
  });

  it("shows browser notifications only once opted in, and only for new ones", async () => {
    const shown: string[] = [];
    class FakeNotification {
      static permission = "default";
      static requestPermission = async () => {
        FakeNotification.permission = "granted";
        return "granted";
      };
      onclick: (() => void) | null = null;
      constructor(title: string) {
        shown.push(title);
      }
    }
    vi.stubGlobal("Notification", FakeNotification);
    localStorage.removeItem("hearth.alerts");
    let current: HearthNotification[] = [note({ id: 1 })];
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: current.length, items: current } }),
      "POST /api/v1/me/notifications/read": () => ({ body: { read: 0 } }),
    });
    show("/inbox");
    await screen.findByRole("link", { name: '"deploy" waits for your decision' });
    expect(shown, "what was there before is not announced").toEqual([]);
    await userEvent.click(screen.getByRole("checkbox", { name: /browser notifications/ }));
    expect(localStorage.getItem("hearth.alerts")).toBe("on");
    current = [note({ id: 4, kind: "done", title: "@reviewer finished \"logs\"", thread: "th4" }), note({ id: 1 })];
    await userEvent.click(screen.getByRole("button", { name: "Mark all read" }));
    await waitFor(() => expect(shown).toEqual(['@reviewer finished "logs"']));
  });
});

describe("mentions in a thread", () => {
  it("shows an addressed message and what became of each mention", async () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread("idle") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
    });
    show("/threads/th1");
    await screen.findByRole("heading", { name: "ship it" });
    await waitFor(() => expect(FakeEventSource.last?.url).toBe("/api/v1/threads/th1/events"));
    const ev = (seq: number, kind: string, payload: Record<string, unknown>) =>
      FakeEventSource.last?.emit("event", { seq, at_unix: seq, actor_kind: "user", actor_user: "u1", kind, payload });
    ev(1, "user.note", { text: "@reviewer @builder look at this", to: ["reviewer", "builder"] });
    ev(2, "mention.sent", { handle: "reviewer", ask: 7, state: "started", thread: "th9" });
    ev(3, "mention.refused", { handle: "builder", reason: "denied: not allowed to teammate.ask" });
    expect(await screen.findByText(/To @reviewer, @builder/)).toBeTruthy();
    const sent = screen.getByText(/^Asked/).closest("li") as HTMLElement;
    expect(within(sent).getByRole("link", { name: "@reviewer" }).getAttribute("href")).toBe("/teammates/acme/reviewer");
    expect(within(sent).getByRole("link", { name: "its thread" }).getAttribute("href")).toBe("/threads/th9");
    expect(screen.getByText(/Could not ask/).closest("li")?.textContent).toBe(
      "Could not ask @builder: denied: not allowed to teammate.ask",
    );
  });
});


describe("usage purposes", () => {
  it("labels gateway accounting as Native gateway in activity and call details", async () => {
    const snapshot: UsageSnapshot = {
      scope: "me", team: "acme", since_unix: 1_700_000_000, as_of_unix: 1_700_000_100,
      groups: [{ day: "2026-10-18", model: "native-model", purpose: "gateway", requests: 1,
        unsettled: 0, usage_unknown: 0, cost_unknown: 0, input_tokens: 10, output_tokens: 2,
        cache_read_tokens: 0, cache_write_tokens: 0, known_cost_micros: 0 }],
      calls: [{ id: 7, thread: "th1", model: "native-model", purpose: "gateway", outcome: "ok",
        input_tokens: 10, output_tokens: 2, cache_read_tokens: 0, cache_write_tokens: 0,
        cost_micros: 0, started_at_unix: 1_700_000_001 }],
      next_before: null, budgets: [], budgets_truncated: false, quota: null, team_budget: null,
      cost_basis: "Configured ledger pricing; not a provider invoice.",
    };
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
      "GET /api/v1/usage": () => ({ body: snapshot }),
    });
    show("/usage?team=acme");
    const activity = await screen.findByRole("region", { name: "Usage activity" });
    expect(within(activity).getByRole("cell", { name: "Native gateway" })).toBeTruthy();
    await userEvent.click(screen.getByText("Call details · newest first"));
    const call = screen.getByRole("link", { name: "Call 7 · native-model" }).closest("li");
    expect(call?.textContent).toContain("Native gateway");
    expect(call?.textContent).not.toContain("· Turn ·");
  });
});


describe("native approvals and lifecycle", () => {
  const scope = { session: "native-session", run: "native-run", epoch: 1 };
  const pending = () => ({ permission_id: "permission-uuid", ...scope,
    request: { request_id: 5, call_id: "vendor-call", title: "Write native report", tool_kind: "write",
      tool_input: { path: "/home/alice/report", content: "exact\n" },
      options: [{ option_id: "allow-opaque", name: "Allow once", kind: "allow_once" }, { option_id: "deny-opaque", name: "Deny", kind: "reject_once" }],
      deadline_unix: Math.floor(Date.now() / 1000) + 600 },
    decision: null as string | null, option_id: null as string | null, decided_by: null as string | null,
    delivery_intended: false, invalidated_reason: null, actionable: true });
  async function openNative(permission: ReturnType<typeof pending>, role: MachineRole = "editor") {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: { ...thread("running"), provider: "codex" } }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs(role) }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [] }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
      "GET /api/v1/threads/th1/provider-permissions": () => ({ body: [permission] }),
      "POST /api/v1/threads/th1/provider-permissions/permission-uuid/approve": () => {
        permission.decision = "allow"; permission.option_id = "allow-opaque"; permission.decided_by = "u1"; permission.actionable = false;
        return { status: 202 };
      },
    });
    show("/threads/th1");
    await screen.findByRole("heading", { name: "ship it" });
    await waitFor(() => expect(FakeEventSource.last?.url).toBe("/api/v1/threads/th1/events"));
    const emit = (seq: number, kind: string, payload: Record<string, unknown>) => FakeEventSource.last?.emit("event", {
      seq, kind, payload, at_unix: seq, actor_kind: "system", actor_user: null,
    });
    emit(1, "provider.session.started", { scope });
    // Reach the thread's captured journal watermark, so stale history never authorizes a decision.
    emit(4, "thread.mode", { mode: "auto" });
    return emit;
  }

  it("reloads a durable native approval and posts only the dedicated permission decision", async () => {
    await openNative(pending());
    const panel = await screen.findByRole("region", { name: "Native approval needed" });
    expect(within(panel).getByText("Write native report")).toBeTruthy();
    expect(within(panel).getByLabelText("Native request details").textContent).toContain('"content": "exact\\n"');
    await userEvent.click(within(panel).getByRole("button", { name: "Allow once" }));
    await waitFor(() => expect(requests.filter(r => r.method === "POST").map(r => [r.url, r.body])).toEqual([
      ["/api/v1/threads/th1/provider-permissions/permission-uuid/approve", undefined],
    ]));
    expect(await screen.findByText("Allow recorded; native delivery is not confirmed.")).toBeTruthy();
    expect(requests.some(r => r.url.includes("/tool-calls/"))).toBe(false);
  });

  it("disables a stale native permission after a newer session epoch is replayed", async () => {
    const emit = await openNative(pending());
    const panel = await screen.findByRole("region", { name: "Native approval needed" });
    emit(5, "provider.session.started", { scope: { session: "new-session", run: "new-run", epoch: 2 } });
    await waitFor(() => expect(within(panel).getByRole("button", { name: "Allow once" })).toHaveProperty("disabled", true));
    await userEvent.click(within(panel).getByRole("button", { name: "Allow once" }));
    expect(requests.some(r => r.method === "POST")).toBe(false);
  });

  it("shows native reported completion and cleanup without claiming Hearth verification", async () => {
    const permission = pending(); permission.actionable = false;
    const emit = await openNative(permission, "viewer");
    emit(5, "provider.tool.update", { call_id: "vendor-call", title: "Check native workspace", reported_status: "completed", verification: "not_verified", provider_event: { id: "tool-event", ...scope } });
    emit(6, "provider.attempt.ended", { reason: "end_turn", reported: true, provider_event: { id: "attempt-event", ...scope } });
    emit(7, "provider.session.interrupted", { ...scope, reason: "connection lost", cleanup: "uncertain" });
    emit(8, "provider.session.stopped", { ...scope, cleanup: "verified", receipt_digest: "receipt", boot_id: "boot" });
    expect(await screen.findByText("Reported completed · not verified by Hearth")).toBeTruthy();
    expect(screen.getByText("Native attempt ended: end_turn. Awaiting Hearth verification.")).toBeTruthy();
    expect(screen.getByText("Native session interrupted: connection lost. Cleanup is uncertain.")).toBeTruthy();
    expect(screen.getByText("Native session stopped; cleanup verified.")).toBeTruthy();
    expect(screen.queryByText("Turn done")).toBeNull();
    expect(screen.queryByRole("button", { name: "Allow once" })).toBeNull();
  });
});

describe("sheets on a small screen (A20)", () => {
  /** Every max-width query matches: a phone. */
  function phone() {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: /max-width/.test(query),
      media: query,
      addEventListener() {},
      removeEventListener() {},
    }));
  }

  it("makes the drawer modal: focus moves in, the page is inert, Escape closes, focus returns", async () => {
    phone();
    serve({ "GET /api/v1/me": () => ({ body: me("member") }), "GET /api/v1/teams/acme/members": () => ({ body: members }) });
    const { container } = show("/teams/acme");
    await screen.findByText("olga@example.test");
    const menu = screen.getByRole("button", { name: /^Menu/ });
    await userEvent.click(menu);
    const sidebar = document.getElementById("sidebar")!;
    const page = container.querySelector(".main-col")!;
    await waitFor(() => expect(page.hasAttribute("inert"), "the page behind is inert").toBe(true));
    expect(sidebar.contains(document.activeElement), "focus moved into the drawer").toBe(true);
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(menu.getAttribute("aria-expanded")).toBe("false"));
    expect(page.hasAttribute("inert")).toBe(false);
    expect(document.activeElement, "focus is back on the menu button").toBe(menu);
  });

  it("makes the changes panel modal where it covers the thread", async () => {
    phone();
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread("idle") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("idle")] }),
    });
    const { container } = show("/threads/th1");
    const toggle = await screen.findByRole("button", { name: "Side panel" });
    await userEvent.click(toggle);
    await screen.findByRole("heading", { name: "Changes" });
    const conversation = container.querySelector(".chat-main")!;
    await waitFor(() => expect(conversation.hasAttribute("inert"), "the thread behind is inert").toBe(true));
    expect(document.activeElement, "focus starts on the open tab").toBe(
      screen.getByRole("tab", { name: /^Files/ }),
    );
    await userEvent.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Changes" })).toBeNull());
    expect(conversation.hasAttribute("inert")).toBe(false);
    expect(document.activeElement, "focus is back on the toggle").toBe(screen.getByRole("button", { name: "Side panel" }));
  });

  it("counts a subagent that waits on the person and says so in Agents", async () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const child = { ...thread("waiting_approval"), id: "th2", title: "Check the console tests", parent_thread_id: "th1" };
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread("idle") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("owner") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("idle"), child] }),
    });
    show("/threads/th1");
    const agents = await screen.findByRole("button", { name: "Open Agents" });
    await waitFor(() => expect(agents.textContent, "the rail counts what waits on you").toBe("1"));
    expect(screen.getByLabelText("Thread status").textContent).toContain("1 waits on you");
    await userEvent.click(agents);
    const row = (await screen.findByRole("link", { name: "Check the console tests" })).closest("li") as HTMLElement;
    expect(within(row).getByText("waits on you")).toBeTruthy();
  });

  it("offers the Desktop tab only to a thread that has the desktop tools", async () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    const desktop = { ...thread("idle"), configuration: { tools: ["bash", "desktop_look", "desktop_act", "desktop_wait"] } };
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: desktop }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("owner") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [desktop] }),
    });
    show("/threads/th1");
    expect(await screen.findByRole("button", { name: "Open Desktop" })).toBeTruthy();
    cleanup();
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread("idle") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("owner") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("idle")] }),
    });
    show("/threads/th1");
    await screen.findByRole("button", { name: "Open Files" });
    expect(screen.queryByRole("button", { name: "Open Desktop" })).toBeNull();
  });

  it("leaves a wide screen alone: the panel sits beside the thread", async () => {
    vi.stubGlobal("EventSource", FakeEventSource);
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/threads/th1": () => ({ body: thread("idle") }),
      "GET /api/v1/teams/acme/machines/dev": () => ({ body: machineAs("editor") }),
      "GET /api/v1/teams/acme/machines/dev/threads": () => ({ body: [thread("idle")] }),
    });
    const { container } = show("/threads/th1");
    await userEvent.click(await screen.findByRole("button", { name: "Side panel" }));
    await screen.findByRole("heading", { name: "Changes" });
    expect(container.querySelector(".chat-main")!.hasAttribute("inert")).toBe(false);
  });
});
