import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { notificationLink } from "../src/pages/InboxPage";
import { entryProblem, proposalSummary } from "../src/pages/Notes";
import { routes } from "../src/routes";
import type { HearthNotification, Me, NoteProposal, NotesListing, TeamRole } from "../src/types";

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

const proposal = (id: number, extra: Partial<NoteProposal> = {}): NoteProposal => ({
  id,
  op: "add",
  text: "Run the linter first.",
  target: null,
  thread: { id: "t1", title: "fix the build" },
  seq: 4,
  proposed_at_unix: Math.floor(Date.now() / 1000) - 30,
  ...extra,
});

const listing = (
  kind: "team" | "person",
  texts: string[],
  cap = kind === "team" ? 2200 : 1375,
  proposals: NoteProposal[] = [],
): NotesListing => ({
  kind,
  cap,
  proposals,
  used: texts.reduce((n, t) => n + [...t].length, 0),
  notes: texts.map((text, i) => ({
    id: i + 1,
    text,
    created_at_unix: Math.floor(Date.now() / 1000) - 60,
    created_by: kind === "team" ? "Carol" : "Alice",
    evaluated: kind === "team" ? "unevaluated" : null,
    eval_run: null,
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
    expect(screen.getByText(`46 of ${(2200).toLocaleString()} characters`.replace(/\s+/g, " "))).toBeTruthy();
    expect(screen.queryByRole("button", { name: /^Remove note/ })).toBeNull();
    expect(screen.queryByRole("heading", { name: "Add a note" })).toBeNull();
    expect(screen.getByText(/Team admins manage them\./)).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Proposed by agents" })).toBeNull();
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
    await userEvent.click(screen.getByRole("button", { name: "New note" }));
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
    await screen.findByText("No notes yet");
    await userEvent.click(await screen.findByRole("button", { name: "New note" }));
    await userEvent.type(screen.getByLabelText("Note"), "One more.");
    await userEvent.click(screen.getByRole("button", { name: "Add note" }));
    expect(await screen.findByText(/remove one first/)).toBeTruthy();
  });

  it("marks how each team note passed the eval gate", async () => {
    const judged = listing("team", ["Use pnpm.", "Tabs, not spaces."]);
    judged.notes[1] = { ...judged.notes[1], evaluated: "verdict", eval_run: "r1" };
    team("member", [], { "GET /api/v1/teams/acme/notes": () => ({ body: judged }) });
    show("/notes/acme");
    const first = (await screen.findByText("Use pnpm.")).closest("li")!;
    const second = screen.getByText("Tabs, not spaces.").closest("li")!;
    expect(first.textContent).toContain("Not evaluated");
    expect(first.textContent).not.toContain("Eval held");
    expect(second.textContent).toContain("Eval held");
    expect(second.querySelector("[title='Held in eval run r1']")).toBeTruthy();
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
    expect(screen.getByText(`26 of ${(1375).toLocaleString()} characters`.replace(/\s+/g, " "))).toBeTruthy();
    expect(screen.getByRole("link", { name: "Your notes" }).getAttribute("href")).toBe("/account/notes");
    await userEvent.click(await screen.findByRole("button", { name: "New note" }));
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

describe("proposals", () => {
  it("lets a team admin accept, edit then accept, and decline what agents proposed", async () => {
    let waiting = [
      proposal(5),
      proposal(6, { op: "replace", text: "New way.", target: { id: 2, text: "Old way.", active: true } }),
      proposal(7, { op: "remove", text: null, target: { id: 3, text: "Gone soon.", active: false } }),
    ];
    const decided = (id: number) => () => {
      waiting = waiting.filter((p) => p.id !== id);
      return { body: listing("team", [], 2200, waiting) };
    };
    team("admin", [], {
      "GET /api/v1/teams/acme/notes": () => ({ body: listing("team", [], 2200, waiting) }),
      "POST /api/v1/teams/acme/notes/proposals/5/accept": decided(5),
      "POST /api/v1/teams/acme/notes/proposals/6/accept": decided(6),
      "POST /api/v1/teams/acme/notes/proposals/7/decline": decided(7),
    });
    show("/notes/acme");
    expect(await screen.findByRole("heading", { name: "Proposed by agents" })).toBeTruthy();
    expect(screen.getByText("Replace “Old way.” with: New way.")).toBeTruthy();
    expect(screen.getByText("The entry it is about was removed since.")).toBeTruthy();
    expect(screen.getAllByRole("link", { name: "fix the build" })[0].getAttribute("href")).toBe("/threads/t1");
    expect(screen.queryByRole("button", { name: "Edit, then accept: Remove: Gone soon." })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Accept: Run the linter first." }));
    await waitFor(() => expect(screen.queryByText("Run the linter first.")).toBeNull());
    expect(requests.find((r) => r.url.endsWith("/proposals/5/accept"))?.body).toEqual({});

    await userEvent.click(screen.getByRole("button", { name: "Edit, then accept: Replace “Old way.” with: New way." }));
    const edited = screen.getByLabelText("Edited note");
    await userEvent.clear(edited);
    await userEvent.type(edited, "Newer way.");
    await userEvent.click(screen.getByRole("button", { name: "Accept edited" }));
    await waitFor(() => expect(screen.queryByText(/New way\./)).toBeNull());
    expect(requests.find((r) => r.url.endsWith("/proposals/6/accept"))?.body).toEqual({ text: "Newer way." });

    await userEvent.click(screen.getByRole("button", { name: "Decline: Remove: Gone soon." }));
    expect(await screen.findByText("None waiting.")).toBeTruthy();
  });

  it("shows a person the proposals about their own notes", async () => {
    serve({
      "GET /api/v1/me": () => ({ body: me("member") }),
      "GET /api/v1/me/notifications": () => ({ body: { unread: 0, items: [] } }),
      "GET /api/v1/teams/acme/threads": () => ({ body: [] }),
      "GET /api/v1/me/notes": () => ({ body: listing("person", [], 1375, [proposal(9, { text: "Prefers tables." })]) }),
    });
    show("/account/notes");
    expect(await screen.findByText("Prefers tables.")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Accept: Prefers tables." })).toBeTruthy();
  });

  it("summarizes each kind of change", () => {
    expect(proposalSummary(proposal(1))).toBe("Run the linter first.");
    expect(
      proposalSummary(proposal(2, { op: "remove", text: null, target: { id: 1, text: "Old.", active: true } })),
    ).toBe("Remove: Old.");
  });

  it("sends a proposal's notification to where it is decided", () => {
    const n = (kind: HearthNotification["kind"]): HearthNotification =>
      ({ id: 1, kind, title: "x", body: "", thread: "t1", teammate: null, routine: null, team: "acme",
         routine_machine: null, created_at_unix: 0, read_at_unix: null }) as HearthNotification;
    expect(notificationLink(n("team_note_proposal"))).toBe("/notes/acme");
    expect(notificationLink(n("person_note_proposal"))).toBe("/account/notes");
    expect(notificationLink(n("approval"))).toBe("/threads/t1");
  });
});
