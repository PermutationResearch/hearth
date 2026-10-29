import { machineFixture } from "./contractFixtures";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useLocation, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { routes, teamSwitchTarget } from "../src/routes";
import type { MachineRole, Me, Task, TaskDetail, TaskState } from "../src/types";

// A team's Tasks page (docs/plans/tasks-surface.md TS-D6): the board and list
// across the machines a person holds a role on, a machine filter, and actions
// that follow the person's role on each task's machine.

let requests: { method: string; url: string; body: unknown }[];
const NOW = Math.floor(Date.now() / 1000);

const task = (id: number, machine: string, state: TaskState, extra: Partial<Task> = {}): Task => ({
  id,
  machine_id: `m-${machine}`,
  machine,
  title: `task ${id}`,
  detail: "",
  parent: null,
  status: state === "done" || state === "dropped" ? state : "open",
  state,
  ready: state === "ready",
  claimed_by: state === "claimed" || state === "stale" ? `th${id}` : null,
  claim_stale: state === "stale",
  open_blockers: [],
  unblocks: 0,
  note: null,
  created_at_unix: NOW - 3600 + id,
  closed_at_unix: state === "done" || state === "dropped" ? NOW - 60 : null,
  ...extra,
});

const me: Me = {
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [{ slug: "acme", name: "Acme", role: "member" }],
  login: "alice",
};

function serve(tasks: Task[], roles: Record<string, MachineRole | null>, truncated = false, detail?: TaskDetail) {
  requests = [];
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    const parsed = new URL(input, "http://control.test");
    const url = parsed.pathname + parsed.search;
    const body = init.body ? JSON.parse(init.body as string) : undefined;
    requests.push({ method, url, body });
    const ok = (b: unknown, status = 200) => new Response(JSON.stringify(b), { status });
    if (url === "/api/v1/csrf") return ok({ csrf: "t" });
    if (url === "/api/v1/me") return ok(me);
    if (url === "/api/v1/teams/acme/machines")
      return ok(Object.entries(roles).map(([name, my_role]) => machineFixture({ id: name, name, my_role, can_share: my_role === "owner" })));
    if (parsed.pathname === "/api/v1/teams/acme/tasks") {
      const only = parsed.searchParams.get("machine");
      return ok({ tasks: tasks.filter((t) => !only || t.machine === only), truncated });
    }
    if (detail && parsed.pathname === `/api/v1/teams/acme/machines/${detail.machine}/tasks/${detail.id}`)
      return ok(detail);
    if (url.endsWith("/start")) return ok({ id: "th9" }, 201);
    if (url.endsWith("/close") || url.endsWith("/release")) return new Response(null, { status: 204 });
    return ok({ error: `no fake for ${method} ${url}` }, 404);
  });
}

function Where() {
  const l = useLocation();
  return <p data-testid="where">{l.pathname}</p>;
}

function show(path = "/tasks/acme") {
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

describe("the team's Tasks page", () => {
  it("shows every machine's tasks on one board, each card naming its machine", async () => {
    serve([task(1, "dev", "ready"), task(2, "ci", "blocked", { open_blockers: [5] })], { dev: "editor", ci: "viewer" });
    show();
    const ready = await screen.findByRole("region", { name: /^Ready/ });
    const card = within(ready).getByRole("button", { name: "#1 task 1" }).closest("li") as HTMLElement;
    expect(within(card).getByText("dev")).toBeTruthy();
    const blocked = screen.getByRole("region", { name: /^Blocked/ });
    const other = within(blocked).getByRole("button", { name: "#2 task 2" }).closest("li") as HTMLElement;
    expect(within(other).getByText("ci")).toBeTruthy();
  });

  it("offers actions only on machines where the person is an editor", async () => {
    serve([task(1, "dev", "ready"), task(2, "ci", "ready")], { dev: "editor", ci: "viewer" });
    show();
    expect(await screen.findByRole("button", { name: "Start a thread on task #1" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Start a thread on task #2" }), "a viewer on ci").toBeNull();
    expect(screen.queryByRole("button", { name: "Close task #2" })).toBeNull();
  });

  it("starts a thread on a task through that task's machine", async () => {
    serve([task(1, "ci", "ready"), task(2, "dev", "ready")], { dev: "viewer", ci: "editor" });
    show();
    await userEvent.click(await screen.findByRole("button", { name: "Start a thread on task #1" }));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Start thread" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/th9"));
    expect(requests.find((r) => r.method === "POST")?.url).toBe("/api/v1/teams/acme/machines/ci/tasks/1/start");
  });

  it("filters by machine, asking the server for that machine only", async () => {
    serve([task(1, "dev", "ready"), task(2, "ci", "ready")], { dev: "editor", ci: "editor" });
    show();
    await screen.findByRole("button", { name: "#2 task 2" });
    await userEvent.selectOptions(screen.getByRole("combobox", { name: /Machine/ }), "dev");
    await waitFor(() =>
      expect(
        requests.some((r) => r.url === "/api/v1/teams/acme/tasks?machine=dev"),
        "the filter asks the server for one machine",
      ).toBe(true),
    );
    await waitFor(() => expect(screen.queryByRole("button", { name: "#2 task 2" })).toBeNull());
    expect(screen.getByRole("link", { name: "Open dev's Tasks page" }).getAttribute("href")).toBe(
      "/machines/acme/dev/tasks",
    );
  });

  it("opens a task from its own machine, and says when the list was cut", async () => {
    const one = task(7, "ci", "ready", { detail: "rotate the key" });
    serve([one], { ci: "viewer" }, true, {
      ...one,
      blocked_by: [],
      events: [{ kind: "created", at_unix: NOW - 60, thread: null, user: "u2", user_name: "Bob", detail: {} }],
    });
    show();
    expect(await screen.findByText(/Only the first 1 tasks are shown/)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "#7 task 7" }));
    const dialog = await screen.findByRole("dialog", { name: "#7 task 7" });
    expect(within(dialog).getByText("rotate the key")).toBeTruthy();
    expect(requests.some((r) => r.url === "/api/v1/teams/acme/machines/ci/tasks/7")).toBe(true);
  });

  it("keeps the section when switching teams", () => {
    expect(teamSwitchTarget("/tasks/acme", "lab")).toBe("/tasks/lab");
  });
});
