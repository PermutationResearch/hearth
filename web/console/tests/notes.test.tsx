import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { entryProblem } from "../src/pages/Notes";
import { routes } from "../src/routes";
import type { Me, NotesListing, TeamRole } from "../src/types";

// Curated notes (docs/plans/notes.md, phase 1): a team's notes, written by
// its admins, and each person's own.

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

const listing = (kind: "team" | "person", texts: string[], cap = kind === "team" ? 2200 : 1375): NotesListing => ({
  kind,
  cap,
  used: texts.reduce((n, t) => n + [...t].length, 0),
  notes: texts.map((text, i) => ({
    id: i + 1,
    text,
    created_at_unix: Math.floor(Date.now() / 1000) - 60,
    created_by: kind === "team" ? "Carol" : "Alice",
  })),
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

function team(role: TeamRole, notes: string[], extra: Record<string, Handler> = {}) {
  serve({
    "GET /api/v1/me": () => ({ body: me(role) }),
    "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
    "GET /api/v1/teams/acme/threads": () => ({ body: [] }),
    "GET /api/v1/teams/acme/notes": () => ({ body: listing("team", notes) }),
    ...extra,
  });
}

beforeEach(() => vi.unstubAllGlobals());
afterEach(cleanup);

describe("team notes", () => {
  it("shows a member the notes and the cap used, with nothing to change", async () => {
    team("member", ["Run make check before saying a change is done."]);
    show("/notes/acme");
    expect(await screen.findByText("Run make check before saying a change is done.")).toBeTruthy();
    expect(screen.getByText("46 of 2,200 characters")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /^Remove note/ })).toBeNull();
    expect(screen.queryByRole("heading", { name: "Add a note" })).toBeNull();
    expect(screen.getByText(/Team admins write them\./)).toBeTruthy();
  });

  it("lets a team admin add a note and remove one", async () => {
    let notes = ["The old note."];
    team("admin", notes, {
      "GET /api/v1/teams/acme/notes": () => ({ body: listing("team", notes) }),
      "POST /api/v1/teams/acme/notes": (_, body) => {
        notes = [...notes, (body as { text: string }).text];
        return { status: 201, body: listing("team", notes) };
      },
      "DELETE /api/v1/teams/acme/notes/1": () => {
        notes = notes.slice(1);
        return { status: 204 };
      },
    });
    show("/notes/acme");
    await screen.findByText("The old note.");
    await userEvent.type(screen.getByLabelText("Note"), "  The new note.  ");
    await userEvent.click(screen.getByRole("button", { name: "Add note" }));
    expect(await screen.findByText("The new note.")).toBeTruthy();
    expect(requests.find((r) => r.method === "POST")?.body).toEqual({ text: "The new note." });
    expect((screen.getByLabelText("Note") as HTMLTextAreaElement).value).toBe("");

    await userEvent.click(screen.getByRole("button", { name: "Remove note: The old note." }));
    await waitFor(() => expect(screen.queryByText("The old note.")).toBeNull());
    expect(requests.some((r) => r.method === "DELETE" && r.url === "/api/v1/teams/acme/notes/1")).toBe(true);
  });

  it("shows the server's refusal", async () => {
    team("owner", [], {
      "POST /api/v1/teams/acme/notes": () => ({
        status: 409,
        body: { error: "team notes hold at most 2200 characters and 2200 are used: remove one first" },
      }),
    });
    show("/notes/acme");
    await screen.findByText("No notes yet.");
    await userEvent.type(screen.getByLabelText("Note"), "One more.");
    await userEvent.click(screen.getByRole("button", { name: "Add note" }));
    expect(await screen.findByText(/remove one first/)).toBeTruthy();
  });

  it("is in the team navigation", async () => {
    team("member", []);
    show("/");
    expect(await screen.findByRole("link", { name: /^Notes$/ })).toBeTruthy();
  });
});

describe("your notes", () => {
  it("lists and adds your own", async () => {
    let notes = ["Alice wants short answers."];
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
      "GET /api/v1/teams/acme/threads": () => ({ body: [] }),
      "GET /api/v1/me/notes": () => ({ body: listing("person", notes) }),
      "POST /api/v1/me/notes": (_, body) => {
        notes = [...notes, (body as { text: string }).text];
        return { status: 201, body: listing("person", notes) };
      },
    });
    show("/account/notes");
    expect(await screen.findByText("Alice wants short answers.")).toBeTruthy();
    expect(screen.getByText("26 of 1,375 characters")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Your notes" }).getAttribute("href")).toBe("/account/notes");
    await userEvent.type(screen.getByLabelText("Note"), "Prefers tables.");
    await userEvent.click(screen.getByRole("button", { name: "Add note" }));
    expect(await screen.findByText("Prefers tables.")).toBeTruthy();
  });
});

describe("entryProblem", () => {
  const some = listing("person", ["x".repeat(1300)]);
  it("accepts an entry that fits", () => {
    expect(entryProblem("y".repeat(75), some)).toBeNull();
  });
  it("refuses a second line, an entry too long, and one over the cap", () => {
    expect(entryProblem("one\ntwo", some)).toBe("Keep a note to one line.");
    expect(entryProblem("y".repeat(301), listing("person", []))).toBe("At most 300 characters (301 now).");
    expect(entryProblem("y".repeat(76), some)).toBe("That is 1 character over the cap: remove a note first.");
    expect(entryProblem("y".repeat(77), some)).toBe("That is 2 characters over the cap: remove a note first.");
  });
});
