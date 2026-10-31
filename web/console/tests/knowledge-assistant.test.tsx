import { machineFixture } from "./contractFixtures";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { routes } from "../src/routes";

class Source extends EventTarget {
  static opened: Source[] = [];
  closed = false;
  constructor(public url: string) { super(); Source.opened.push(this); }
  close() { this.closed = true; }
  emit(kind: string, payload: unknown = {}) {
    this.dispatchEvent(new MessageEvent("event", { data: JSON.stringify({ seq: ++seq, kind, payload, at_unix: 1 }) }));
  }
}
let seq = 0;
let requests: { method: string; path: string; body: Record<string, unknown> }[];
function show(kind: "notes" | "skills" | "rules", role = "owner", personal = false) {
  requests = [];
  vi.stubGlobal("EventSource", Source);
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const path = new URL(input, "http://test").pathname;
    const method = init.method ?? "GET";
    const body = init.body ? JSON.parse(init.body as string) : {};
    requests.push({ method, path, body });
    const ok = (data: unknown) => new Response(JSON.stringify(data));
    if (path.endsWith("/csrf")) return ok({ csrf: "t" });
    if (path === "/api/v1/me") return ok({ user: { id: "u", email: null, display_name: "Alice", instance_admin: false, issuer: "https://idp.test" }, teams: [{ slug: "acme", name: "Acme", role }], login: null });
    if (path.endsWith("/notifications")) return ok({ unread: 0, items: [] });
    if (path.endsWith("/machines")) return ok([machineFixture({ name: "dev", state: "stopped", my_role: "owner", can_share: true }), machineFixture({ id: "workspace", name: "workspace", state: "running", my_role: "editor" })]);
    if (path.endsWith("/threads")) return ok(method === "POST" ? { id: "draft-1" } : []);
    if (path.endsWith("/cancel")) return ok({});
    if (path.endsWith("/skills")) return ok({ skills: [], index_cap: 3000, index_used: 0, index_omitted: 0, can_manage: role !== "member" });
    if (path.endsWith("/approval-rules")) return ok({ rules: [], used: 0, cap: 40 });
    if (path.endsWith("/notes")) return ok({ notes: [], proposals: [], used: 0, cap: 2200, kind: personal ? "person" : "team" });
    return new Response("{}", { status: 404 });
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  function App() { return useRoutes(routes); }
  return render(<QueryClientProvider client={client}><MemoryRouter initialEntries={[personal ? "/account/notes" : `/${kind}/acme`]}><App /></MemoryRouter></QueryClientProvider>);
}
/** Open the page's create panel (New note, New skill); Rules keeps its form in place. */
async function openCreate(kind: "notes" | "skills" | "rules") {
  if (kind === "rules") return;
  await userEvent.click(await screen.findByRole("button", { name: kind === "notes" ? "New note" : "New skill" }));
}
beforeEach(() => { Source.opened = []; seq = 0; localStorage.clear(); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

for (const kind of ["notes", "skills", "rules"] as const) {
  it(`reviews an AI ${kind} draft, allows editing, and saves only on an explicit action`, async () => {
    show(kind);
    await openCreate(kind);
    const user = userEvent.setup();
    await user.type(await screen.findByLabelText("What should the agent know or do?"), "Summarize updates before sending them.");
    await user.click(screen.getByRole("button", { name: "Draft with AI" }));
    await waitFor(() => expect(Source.opened).toHaveLength(1));
    const create = requests.find(r => r.method === "POST" && r.path.endsWith("/threads"))!;
    expect(create.path).toContain("/machines/workspace/");
    expect(create.body.mode).toBe("ask");
    expect(create.body.token_budget).toBe(20000);
    const draft = kind === "notes" ? { text: "Summarize updates first." }
      : kind === "skills" ? { name: "summarize-updates", description: "Before sending updates", body: "Summarize the changes, then request approval." }
      : { decision: "ask", tool: "bash", command: "git push", reason: "Review the update first." };
    act(() => Source.opened[0].emit("assistant.message", { text: JSON.stringify(draft) }));
    expect(screen.queryByRole("button", { name: "Review draft" })).toBeNull();
    act(() => Source.opened[0].emit("turn.completed"));
    await user.click(await screen.findByRole("button", { name: "Review draft" }));
    expect(requests.filter(r => r.method === "POST" && r.path.endsWith(`/${kind === "rules" ? "approval-rules" : kind}`))).toHaveLength(0);
    const field = screen.getByLabelText(kind === "notes" ? "Note" : kind === "skills" ? "Procedure" : "Reason");
    await user.clear(field);
    await user.type(field, "Edited by a person.");
    await user.click(screen.getByRole("button", { name: kind === "notes" ? "Add note" : kind === "skills" ? "Save draft" : "Add rule" }));
    await waitFor(() => expect(requests.filter(r => r.method === "POST" && r.path.endsWith(`/${kind === "rules" ? "approval-rules" : kind}`))).toHaveLength(1));
    const saved = requests.find(r => r.method === "POST" && r.path.endsWith(`/${kind === "rules" ? "approval-rules" : kind}`))!;
    expect(saved.body[kind === "notes" ? "text" : kind === "skills" ? "body" : "reason"]).toBe("Edited by a person.");
    if (kind === "rules") expect(saved.body.command).toEqual(["git", "push"]);
    cleanup();
    expect(Source.opened[0].closed).toBe(true);
  });
}
it("rejects malformed drafts, retains the conversation and supports stopping unfinished work", async () => {
  show("notes");
  await openCreate("notes");
  await userEvent.type(await screen.findByLabelText("What should the agent know or do?"), "A preference.");
  await userEvent.click(screen.getByRole("button", { name: "Draft with AI" }));
  await waitFor(() => expect(Source.opened).toHaveLength(1));
  expect(screen.getByRole("link", { name: "Open conversation" }).getAttribute("href")).toBe("/threads/draft-1");
  await userEvent.click(screen.getByRole("button", { name: "Stop draft" }));
  await waitFor(() => expect(requests.some(r => r.path.endsWith("/draft-1/cancel") && r.method === "POST")).toBe(true));
  act(() => { Source.opened[0].emit("assistant.message", { text: "not JSON" }); Source.opened[0].emit("turn.completed"); });
  expect(await screen.findByText(/could not turn this reply into a draft/i)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Review draft" })).toBeNull();
});
it("never presents a failed turn's partial reply as a usable draft", async () => {
  show("notes");
  await openCreate("notes");
  await userEvent.type(await screen.findByLabelText("What should the agent know or do?"), "A preference.");
  await userEvent.click(screen.getByRole("button", { name: "Draft with AI" }));
  await waitFor(() => expect(Source.opened).toHaveLength(1));
  act(() => { Source.opened[0].emit("assistant.message", { text: '{"text":"Partial"}' }); Source.opened[0].emit("turn.failed", { error: "private provider details" }); });
  expect(await screen.findByText(/draft did not finish/i)).toBeTruthy();
  expect(screen.queryByText("private provider details")).toBeNull();
  expect(screen.queryByRole("button", { name: "Review draft" })).toBeNull();
});
it("keeps personal notes personal while clearly labeling the team used for drafting", async () => {
  show("notes", "member", true);
  await openCreate("notes");
  await userEvent.type(await screen.findByLabelText("What should the agent know or do?"), "Prefer short answers.");
  await userEvent.click(screen.getByRole("button", { name: "Draft with AI" }));
  await waitFor(() => expect(Source.opened).toHaveLength(1));
  act(() => { Source.opened[0].emit("assistant.message", { text: '{"text":"Prefer short answers."}' }); Source.opened[0].emit("turn.completed"); });
  await userEvent.click(await screen.findByRole("button", { name: "Review draft" }));
  await userEvent.click(screen.getByRole("button", { name: "Add note" }));
  await waitFor(() => expect(requests.some(r => r.path === "/api/v1/me/notes" && r.method === "POST")).toBe(true));
  expect(requests.some(r => r.path === "/api/v1/teams/acme/notes" && r.method === "POST")).toBe(false);
});
it("keeps team note and rule authoring hidden from members", async () => {
  for (const kind of ["notes", "rules"] as const) {
    show(kind, "member");
    await screen.findByRole("heading", { name: kind === "notes" ? "Team notes" : "Rules" });
    expect(screen.queryByRole("button", { name: "Draft with AI" })).toBeNull();
    cleanup();
  }
});
