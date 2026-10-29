import { machineFixture } from "./contractFixtures";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useLocation, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { renderNow } from "../src/mermaidRender";
import { COLUMNS, onBoard } from "../src/components/TaskViews";
import { taskProblem } from "../src/pages/MachineTasks";
import { routes } from "../src/routes";
import { GRAPH_CAP, label, taskGraph } from "../src/taskGraph";
import type { MachineRole, Me, Task, TaskDetail, TaskState } from "../src/types";

// A machine's Tasks page (docs/plans/tasks-surface.md, phase 2): a board by
// the server's states, a graph, a list, a panel with history, and the
// editor's add, close, release and start.

let requests: { method: string; url: string; body: unknown }[];
const NOW = Math.floor(Date.now() / 1000);

const task = (id: number, state: TaskState, extra: Partial<Task> = {}): Task => ({
  id,
  machine_id: "m1",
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

function serve(tasks: Task[], role: MachineRole, detail?: TaskDetail) {
  requests = [];
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    const url = new URL(input, "http://control.test").pathname;
    const body = init.body ? JSON.parse(init.body as string) : undefined;
    requests.push({ method, url, body });
    const ok = (b: unknown, status = 200) => new Response(JSON.stringify(b), { status });
    const base = "/api/v1/teams/acme/machines/dev";
    if (url === "/api/v1/csrf") return ok({ csrf: "t" });
    if (url === "/api/v1/me") return ok(me);
    if (url === base) return ok(machineFixture({ my_role: role, can_share: role === "owner" }));
    if (url === `${base}/tasks` && method === "GET") return ok(tasks);
    if (url === `${base}/tasks` && method === "POST") return ok(task(9, "ready", { title: (body as Task).title }), 201);
    if (detail && url === `${base}/tasks/${detail.id}`) return ok(detail);
    if (url.endsWith("/start")) return ok({ id: "th9" }, 201);
    if (url.endsWith("/close") || url.endsWith("/release")) return new Response(null, { status: 204 });
    return ok({ error: `no fake for ${method} ${url}` }, 404);
  });
}

function Where() {
  const l = useLocation();
  return <p data-testid="where">{l.pathname}</p>;
}

function show(path = "/machines/acme/dev/tasks") {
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

const column = async (title: string) => screen.findByRole("region", { name: new RegExp(`^${title}`) });

beforeEach(() => vi.unstubAllGlobals());
afterEach(cleanup);

describe("the task graph", () => {
  it("draws every open task and each open blocker's arrow, and nothing closed", () => {
    const tasks = [
      task(1, "ready", { title: "build", unblocks: 2 }),
      task(2, "blocked", { title: "test", open_blockers: [1], unblocks: 1 }),
      task(3, "blocked", { title: "ship", open_blockers: [1, 2] }),
      task(4, "done", { title: "plan" }),
    ];
    const { source, shown, omitted } = taskGraph(tasks);
    expect(shown.map((t) => t.id)).toEqual([1, 2, 3]);
    expect(omitted).toBe(0);
    expect(source).toContain('t1["1. build"]:::ready');
    expect(source).toContain('t3["3. ship"]:::blocked');
    expect(source).toContain("t1 --> t2");
    expect(source).toContain("t1 --> t3");
    expect(source).toContain("t2 --> t3");
    expect(source).not.toContain("plan");
    const drawn = renderNow(source);
    expect("svg" in drawn ? drawn.svg : drawn.error, "Pele draws it").toContain("build");
  });

  it("keeps a title from changing the diagram", () => {
    // Quotes, brackets and arrows' ">" go; what is left is plain text.
    expect(label('x"] --> evil["y')).toBe("x -- evil y");
    expect(label("a".repeat(80))).toHaveLength(60);
  });

  it("draws the tasks that unblock the most when there are too many", () => {
    // The last task, which oldest-first would leave out, unblocks the most.
    const last = GRAPH_CAP + 5;
    const tasks = Array.from({ length: last }, (_, i) => task(i + 1, "ready", { unblocks: i + 1 === last ? 9 : 0 }));
    const { shown, omitted } = taskGraph(tasks);
    expect(shown).toHaveLength(GRAPH_CAP);
    expect(omitted, "the page says how many it left out").toBe(5);
    expect(shown.some((t) => t.id === last), "the one that unblocks most is drawn").toBe(true);
  });
});

describe("the Tasks page", () => {
  it("puts each task in the column of the state the server computed", async () => {
    serve(
      [
        task(1, "ready"),
        task(2, "claimed"),
        task(3, "stale"),
        task(4, "blocked", { open_blockers: [1] }),
        task(5, "done"),
        task(6, "dropped"),
        task(7, "done", { closed_at_unix: NOW - 8 * 24 * 3600 }),
      ],
      "editor",
    );
    show();
    for (const [i, c] of COLUMNS.entries()) {
      const region = await column(c.title);
      expect(within(region).getByRole("button", { name: `#${i + 1} task ${i + 1}` }), c.title).toBeTruthy();
    }
    expect(screen.queryByRole("button", { name: "#7 task 7" }), "closed more than a week ago").toBeNull();
    expect(onBoard(task(7, "done", { closed_at_unix: NOW - 8 * 24 * 3600 }))).toBe(false);
  });

  it("starts a thread on a ready task and opens it", async () => {
    serve([task(1, "ready")], "editor");
    show();
    await userEvent.click(await screen.findByRole("button", { name: "Start a thread on task #1" }));
    const dialog = await screen.findByRole("dialog");
    await userEvent.type(within(dialog).getByRole("textbox", { name: /Your words/ }), "please");
    await userEvent.click(within(dialog).getByRole("button", { name: "Start thread" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).toBe("/threads/th9"));
    expect(requests.find((r) => r.url.endsWith("/tasks/1/start"))?.body).toEqual({ message: "please", mode: "ask" });
  });

  it("releases a claim, and closes a task only with a note", async () => {
    serve([task(1, "ready"), task(2, "claimed")], "editor");
    show();
    await userEvent.click(await screen.findByRole("button", { name: "Release task #2" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url.endsWith("/tasks/2/release"))).toBe(true));

    await userEvent.click(screen.getByRole("button", { name: "Close task #1" }));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("radio", { name: "Dropped" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Close as dropped" }));
    expect(within(dialog).getByText("Say why it was dropped.")).toBeTruthy();
    expect(requests.some((r) => r.url.endsWith("/close")), "no request without a note").toBe(false);
    await userEvent.type(within(dialog).getByRole("textbox", { name: /Note/ }), "superseded by #3");
    await userEvent.click(within(dialog).getByRole("button", { name: "Close as dropped" }));
    await waitFor(() =>
      expect(requests.find((r) => r.url.endsWith("/tasks/1/close"))?.body).toEqual({
        outcome: "dropped",
        note: "superseded by #3",
      }),
    );
  });

  it("opens a task with its history, oldest first", async () => {
    const one = task(1, "done", { note: "built on ci" });
    serve([one], "viewer", {
      ...one,
      blocked_by: [],
      events: [
        { kind: "created", at_unix: NOW - 300, thread: null, user: "u1", user_name: "Alice", detail: {} },
        { kind: "claimed", at_unix: NOW - 200, thread: "th1", user: null, user_name: null, detail: { took_over: null } },
        { kind: "closed", at_unix: NOW - 100, thread: null, user: "u2", user_name: "Bob", detail: { outcome: "done" } },
      ],
    });
    show();
    await userEvent.click(await screen.findByRole("button", { name: /task 1/ }));
    const dialog = await screen.findByRole("dialog", { name: "#1 task 1" });
    const items = await within(dialog).findAllByRole("listitem");
    expect(items.map((li) => li.textContent?.replace(/^.*?: /, ""))).toEqual([
      "added by you",
      "claimed by a thread",
      "closed as done by Bob",
    ]);
    expect(within(dialog).getByText(/built on ci/)).toBeTruthy();
  });

  it("adds a task with what it waits on and its parent", async () => {
    serve([task(1, "ready"), task(2, "ready")], "editor");
    show();
    const form = (await screen.findByRole("heading", { name: "Add a task" })).closest("section") as HTMLElement;
    await userEvent.click(within(form).getByRole("button", { name: "Add task" }));
    expect(within(form).getByText("Say what the task is.")).toBeTruthy();
    expect(taskProblem("x".repeat(201), "")).toContain("200");
    await userEvent.type(within(form).getByRole("textbox", { name: "Title" }), "deploy");
    await userEvent.click(within(form).getByRole("checkbox", { name: "#1 task 1" }));
    await userEvent.selectOptions(within(form).getByRole("combobox", { name: /Part of/ }), "2");
    await userEvent.click(within(form).getByRole("button", { name: "Add task" }));
    await waitFor(() =>
      expect(requests.find((r) => r.method === "POST" && r.url.endsWith("/dev/tasks"))?.body).toEqual({
        title: "deploy",
        detail: "",
        blocked_by: [1],
        parent: 2,
      }),
    );
  });

  it("offers a viewer no way to change tasks", async () => {
    serve([task(1, "ready"), task(2, "claimed")], "viewer");
    show();
    await column("Ready");
    expect(screen.queryByRole("button", { name: /Start a thread on/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /Close task/ })).toBeNull();
    expect(screen.queryByRole("button", { name: /Release task/ })).toBeNull();
    expect(screen.queryByRole("heading", { name: "Add a task" })).toBeNull();
  });

  it("lists the graph's tasks to open, under the picture", async () => {
    serve([task(1, "ready", { title: "build" }), task(2, "blocked", { open_blockers: [1] })], "viewer");
    show("/machines/acme/dev/tasks?view=graph");
    const graph = await screen.findByRole("region", { name: "What blocks what" });
    expect(within(graph).getByRole("button", { name: "#1 build" })).toBeTruthy();
    expect(within(graph).getByRole("button", { name: "#2 task 2" })).toBeTruthy();
  });
});
