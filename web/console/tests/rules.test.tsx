import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { newRule } from "../src/pages/Rules";
import { routes } from "../src/routes";
import { commandWords, heldRule, reasonProblem, ruleSummary } from "../src/rules";
import { timeline } from "../src/threads";
import type { ApprovalRule, Me, RulesListing, TeamRole, ThreadEvent } from "../src/types";

// Team approval rules (docs/plans/approval-rules.md, phase 2): the team's
// rules page, and the rule a held or refused call names.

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

const me = (role: TeamRole): Me => ({
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [{ slug: "acme", name: "Acme", role }],
  login: "alice",
});

const rule = (id: number, extra: Partial<ApprovalRule> = {}): ApprovalRule => ({
  id,
  decision: "ask",
  tool: "bash",
  command: ["git", "push"],
  reason: "pushes go to review",
  summary: "ask before `git push`",
  created_at_unix: Math.floor(Date.now() / 1000) - 60,
  created_by: "Carol",
  ...extra,
});

const listing = (rules: ApprovalRule[], cap = 200): RulesListing => ({ cap, used: rules.length, rules });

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

function team(role: TeamRole, rules: RulesListing, extra: Record<string, Handler> = {}) {
  serve({
    "GET /api/v1/me": () => ({ body: me(role) }),
    "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
    "GET /api/v1/teams/acme/threads": () => ({ body: [] }),
    "GET /api/v1/teams/acme/approval-rules": () => ({ body: rules }),
    ...extra,
  });
}

beforeEach(() => vi.unstubAllGlobals());
afterEach(cleanup);

describe("a rule's words", () => {
  it("reads as the server words it", () => {
    expect(ruleSummary({ decision: "ask", tool: "bash", command: ["git", "push"] })).toBe("ask before `git push`");
    expect(ruleSummary({ decision: "deny", tool: "debug", command: null })).toBe("deny every `debug` call");
  });

  it("takes a command as plain words only", () => {
    expect(commandWords("  git   push ")).toEqual({ words: ["git", "push"] });
    expect(commandWords("make check:all --jobs=4")).toEqual({ words: ["make", "check:all", "--jobs=4"] });
    for (const bad of ["git push && rm", "'git' push", "rm *", "$CMD", "echo `x`", "a > b"]) {
      expect("problem" in commandWords(bad), bad).toBe(true);
    }
    expect("problem" in commandWords(Array(17).fill("w").join(" "))).toBe(true);
    expect("problem" in commandWords("x".repeat(101))).toBe(true);
    expect("problem" in commandWords("   ")).toBe(true);
  });

  it("keeps a reason to one line of 300 characters", () => {
    expect(reasonProblem("pushes go to review")).toBeNull();
    expect(reasonProblem("a\nb")).toMatch(/one line/);
    expect(reasonProblem("y".repeat(301))).toMatch(/At most 300/);
  });

  it("builds the rule the form describes", () => {
    expect(newRule("deny", " bash ", "rm -rf", " no deleting ")).toEqual({
      rule: { decision: "deny", tool: "bash", command: ["rm", "-rf"], reason: "no deleting" },
    });
    expect(newRule("ask", "spawn_agent", "", "check subagents")).toEqual({
      rule: { decision: "ask", tool: "spawn_agent", reason: "check subagents" },
    });
    expect(newRule("ask", "write_file", "x", "r")).toHaveProperty("problem");
    expect(newRule("ask", "bash", "git push;", "r")).toHaveProperty("problem");
    expect(newRule("ask", "", "", "r")).toBeNull();
    expect(newRule("ask", "bash", "", "")).toBeNull();
  });

  it("reads the rule an event names, and nothing else", () => {
    expect(heldRule({ id: 7, decision: "deny", tool: "bash", command: ["rm", "-rf"], reason: "no" })).toEqual({
      id: 7,
      decision: "deny",
      tool: "bash",
      command: ["rm", "-rf"],
      reason: "no",
    });
    expect(heldRule(undefined)).toBeUndefined();
    expect(heldRule({ id: "7", decision: "deny" })).toBeUndefined();
    expect(heldRule({ id: 7, decision: "maybe" })).toBeUndefined();
  });
});

describe("a call's rule in the timeline", () => {
  let seq = 0;
  const ev = (kind: string, payload: Record<string, unknown> = {}): ThreadEvent => ({
    seq: ++seq,
    at_unix: 1_800_000_000 + seq,
    actor_kind: "system",
    actor_user: null,
    kind,
    payload,
  });
  const asked = ev("assistant.message", {
    text: "",
    tool_calls: [{ id: "c1", name: "bash", arguments: '{"command":"git push"}' }],
  });
  const held = { id: 7, decision: "ask", tool: "bash", command: ["git", "push"], reason: "pushes go to review" };

  it("keeps the rule that held a call, through a person's denial", () => {
    const items = timeline([asked, ev("tool.pending", { call_id: "c1", rule: held }), ev("tool.denied", { call_id: "c1" })]);
    const call = items.find((i) => i.kind === "call");
    expect(call).toMatchObject({ status: "denied", rule: { id: 7, decision: "ask" } });
  });

  it("names the rule that refused a call", () => {
    const refusing = { id: 9, decision: "deny", tool: "bash", command: ["git", "push"], reason: "never push" };
    const items = timeline([asked, ev("tool.denied", { call_id: "c1", rule: refusing })]);
    expect(items.find((i) => i.kind === "call")).toMatchObject({ status: "denied", rule: { id: 9, decision: "deny" } });
  });

  it("names no rule when the mode held a call", () => {
    const items = timeline([asked, ev("tool.pending", { call_id: "c1" })]);
    expect(items.find((i) => i.kind === "call")).not.toHaveProperty("rule");
  });

  it("shows which rule holds a subagent's call in its parent", () => {
    const items = timeline([
      ev("agent.waiting", { agent: "t2", title: "pusher", call_id: "c1", tool: "bash", arguments: {}, rule: held }),
    ]);
    expect(items[0]).toMatchObject({ kind: "waiting", rule: { id: 7 } });
  });
});

describe("the team's rules page", () => {
  it("shows a member every rule and why, with nothing to change", async () => {
    team("member", listing([rule(3), rule(4, { decision: "deny", command: ["rm", "-rf"], reason: "never" })]));
    show("/rules/acme");
    const table = await screen.findByRole("table");
    const rows = within(table).getAllByRole("row").slice(1);
    expect(rows.map((r) => r.textContent)).toEqual([
      expect.stringContaining("#3 ask"),
      expect.stringContaining("#4 deny"),
    ]);
    expect(within(rows[0]).getByText("git push")).toBeTruthy();
    expect(within(rows[1]).getByText("never")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Remove rule/ })).toBeNull();
    expect(screen.queryByRole("heading", { name: "Add a rule" })).toBeNull();
    expect(screen.getByText(/Team admins manage these rules/)).toBeTruthy();
  });

  it("says when the team keeps no rules", async () => {
    team("member", listing([]));
    show("/rules/acme");
    expect(await screen.findByText(/No rules: each thread's mode decides its calls/)).toBeTruthy();
  });

  it("lets a team admin add a bash rule with its words", async () => {
    team("admin", listing([]), {
      "POST /api/v1/teams/acme/approval-rules": (_, body) => ({
        status: 201,
        body: listing([rule(1, { ...(body as Partial<ApprovalRule>), summary: "deny `rm -rf`" })]),
      }),
    });
    show("/rules/acme");
    await screen.findByRole("heading", { name: "Add a rule" });
    expect(screen.getByText(/not a security boundary/)).toBeTruthy();
    await userEvent.selectOptions(screen.getByLabelText("Decision"), "deny");
    await userEvent.type(screen.getByLabelText("Command"), "rm -rf");
    await userEvent.type(screen.getByLabelText("Reason"), "never delete the tree");
    await userEvent.click(screen.getByRole("button", { name: "Add rule" }));
    await waitFor(() =>
      expect(requests.find((r) => r.method === "POST" && r.url === "/api/v1/teams/acme/approval-rules")?.body).toEqual({
        decision: "deny",
        tool: "bash",
        command: ["rm", "-rf"],
        reason: "never delete the tree",
      }),
    );
  });

  it("asks for plain words before it sends a command", async () => {
    team("owner", listing([]));
    show("/rules/acme");
    await screen.findByRole("heading", { name: "Add a rule" });
    await userEvent.type(screen.getByLabelText("Command"), "git push && rm -rf x");
    await userEvent.type(screen.getByLabelText("Reason"), "r");
    expect(screen.getByText(/is not a plain word/)).toBeTruthy();
    expect((screen.getByRole("button", { name: "Add rule" }) as HTMLButtonElement).disabled).toBe(true);
    expect(requests.some((r) => r.method === "POST")).toBe(false);
  });

  it("sends no command for a rule on another tool", async () => {
    team("admin", listing([]), {
      "POST /api/v1/teams/acme/approval-rules": () => ({ status: 201, body: listing([rule(1)]) }),
    });
    show("/rules/acme");
    await screen.findByRole("heading", { name: "Add a rule" });
    await userEvent.type(screen.getByLabelText("Command"), "git push");
    const tool = screen.getByLabelText("Tool");
    await userEvent.clear(tool);
    await userEvent.type(tool, "spawn_agent");
    expect(screen.queryByLabelText("Command"), "only bash rules name a command").toBeNull();
    await userEvent.type(screen.getByLabelText("Reason"), "check subagents");
    await userEvent.click(screen.getByRole("button", { name: "Add rule" }));
    await waitFor(() =>
      expect(requests.find((r) => r.method === "POST")?.body).toEqual({
        decision: "ask",
        tool: "spawn_agent",
        reason: "check subagents",
      }),
    );
  });

  it("lets a team admin remove a rule", async () => {
    team("admin", listing([rule(5)]), {
      "DELETE /api/v1/teams/acme/approval-rules/5": () => ({ status: 204 }),
    });
    show("/rules/acme");
    await userEvent.click(await screen.findByRole("button", { name: "Remove rule #5: ask before `git push`" }));
    await waitFor(() =>
      expect(requests.some((r) => r.method === "DELETE" && r.url === "/api/v1/teams/acme/approval-rules/5")).toBe(true),
    );
  });

  it("refuses a rule past the cap before it is sent", async () => {
    team("admin", listing([rule(1)], 1));
    show("/rules/acme");
    await screen.findByRole("heading", { name: "Add a rule" });
    await userEvent.type(screen.getByLabelText("Reason"), "one more");
    expect(screen.getByText(/keeps at most 1 rules: remove one first/)).toBeTruthy();
    expect((screen.getByRole("button", { name: "Add rule" }) as HTMLButtonElement).disabled).toBe(true);
  });
});
