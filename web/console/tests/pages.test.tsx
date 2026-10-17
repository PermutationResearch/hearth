import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useLocation, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { routes } from "../src/routes";
import type { AuditRow, Me, Member, SessionInfo, TeamRole } from "../src/types";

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
    expect(within(workspace).getAllByRole("link").map((l) => l.textContent)).toEqual(["Overview", "Machines", "Teams"]);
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
