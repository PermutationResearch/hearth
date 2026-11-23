import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FleetPanel } from "../src/components/FleetPanel";

const thread = "11111111-1111-4111-8111-111111111111";
const runId = "22222222-2222-4222-8222-222222222222";
const attemptId = "33333333-3333-4333-8333-333333333333";
const deletionTime = "2026-10-26T12:00:00Z";
let requests: { method: string; path: string; body?: unknown }[];
let runs: unknown[];
const activeRun = () => ({
  id: runId, coordinator: thread, state: "active", repo: "/home/alice/project", target_ref: "refs/heads/main",
  items: [{ id: "item-1", task_id: 7, state: "submitted", active_attempt: "attempt-1", paths: ["src/a.rs"],
    attempts: [{ id: "attempt-1", epoch: 1, state: "submitted", proposal_head: "a".repeat(40),
      receipt: { path: "/var/lib/hearth/artifacts/result.bundle", sha256: "b".repeat(64), durable: true },
      verification: { state: "passed" }, cleanup_state: "pending", environment: { resource_id: "worker-1" } }] }],
  events: [],
});
const stoppedRun = (overrides: Record<string, unknown> = {}) => ({
  ...activeRun(), items: [{ ...activeRun().items[0], state: "uncertain", attempts: [{
    ...activeRun().items[0].attempts[0], id: attemptId, state: "uncertain", receipt: null,
    environment: { resource_id: "worker-1", state: "stopped", joined: true }, ...overrides,
  }] }],
});
const parkedRun = (review: unknown = null) => ({
  ...activeRun(), items: [{ ...activeRun().items[0], state: "awaiting_review", attempts: [{
    ...activeRun().items[0].attempts[0], id: attemptId, state: "awaiting_review", base_head: "d".repeat(40),
    verification: null, environment: { resource_id: "worker-1", state: "destroyed", joined: true }, review,
  }] }],
});
const retainedRun = (receipt = false) => stoppedRun({retention: {
  operation_id: "retention-operation", retain_hours: 36, delete_after: deletionTime,
  receipt: receipt ? { sha256: "c".repeat(64) } : null,
}});
function serve(initial: unknown[] = []) {
  runs = initial;
  requests = [];
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const path = new URL(input, "https://hearth.test").pathname;
    const method = init.method ?? "GET";
    const body: unknown = init.body ? JSON.parse(init.body as string) : undefined;
    requests.push({ path, method, body });
    const ok = (data: unknown, status = 200) => new Response(JSON.stringify(data), { status });
    if (path === "/api/v1/csrf") return ok({ csrf: "fixture" });
    if (path === `/api/v1/threads/${thread}/fleets`) return ok(runs);
    if (path === "/api/v1/fleets" && method === "POST") { const run = { ...activeRun(), items: [] }; runs = [run]; return ok(run, 201); }
    if (path === `/api/v1/fleets/${runId}/attempts/${attemptId}/retention`) { const run = retainedRun(); runs = [run]; return ok(run); }
    if (path === `/api/v1/fleets/${runId}/attempts/${attemptId}/review` && method === "POST") {
      const decision = (body as { decision: string }).decision;
      const run = decision === "approved"
        ? parkedRun({ decision, reason: null, decided_at: deletionTime })
        : { ...parkedRun(), items: [{ ...parkedRun().items[0], state: "failed", attempts: [{ ...parkedRun().items[0].attempts[0], state: "failed", error: "rejected by reviewer" }] }] };
      runs = [run]; return ok(run);
    }
    if (path === `/api/v1/fleets/${runId}/items`) return ok(activeRun());
    if (path === `/api/v1/fleets/${runId}/complete`) { const run = { ...activeRun(), state: "completed" }; runs = [run]; return ok(run); }
    if (path === `/api/v1/fleets/${runId}/cancel`) { const run = { ...activeRun(), state: "cancelled" }; runs = [run]; return ok(run); }
    return ok({ error: `No fixture for ${method} ${path}` }, 404);
  });
}
function show(canEdit = true) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(<QueryClientProvider client={client}><FleetPanel threadId={thread} canEdit={canEdit} /></QueryClientProvider>);
}
beforeEach(() => vi.unstubAllGlobals());
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

describe("thread fleet panel", () => {
  it("makes an uncertain worker result visible without offering an automatic retry", async () => {
    serve([stoppedRun()]); show(false);
    expect(await screen.findByText("Worker outcome is unknown. Inspect the attempt and its evidence before requesting new work.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /retry/i })).toBeNull();
  });

  it("separately flags uncertain worker cleanup", async () => {
    serve([stoppedRun({ state: "submitted", cleanup_state: "uncertain" })]); show(false);
    expect(await screen.findByText("Worker cleanup is uncertain. Inspect the worker before taking further action.")).toBeTruthy();
    expect(screen.queryByText("Worker outcome is unknown. Inspect the attempt and its evidence before requesting new work.")).toBeNull();
  });

  it("renders real task, attempt, worker, proposal, verification and cleanup evidence", async () => {
    serve([activeRun()]); show(false);
    const panel = await screen.findByRole("region", { name: "Fleet work" });
    expect(await within(panel).findByText("Task #7")).toBeTruthy();
    expect(within(panel).getByText("worker-1")).toBeTruthy();
    expect(within(panel).getByText(/Attempt 1/)).toBeTruthy();
    expect(within(panel).getByText("aaaaaaaaaaaa")).toBeTruthy();
    expect(within(panel).getByText("Verification: passed")).toBeTruthy();
    expect(within(panel).getByText("Cleanup: pending")).toBeTruthy();
    expect(within(panel).queryByRole("button", { name: "Create fleet" })).toBeNull();
    expect(within(panel).queryByRole("button", { name: "Cancel fleet" })).toBeNull();
  });

  it("creates a fleet with the coordinator and explicit verification commands", async () => {
    serve(); show();
    await screen.findByText("No fleet work yet.");
    await userEvent.click(screen.getByText("New fleet"));
    await userEvent.type(screen.getByLabelText("Repository"), "/home/alice/project");
    await userEvent.type(screen.getByLabelText("Target branch"), "main");
    await userEvent.type(screen.getByLabelText("Verification command"), "/usr/bin/true");
    await userEvent.click(screen.getByRole("button", { name: "Create fleet" }));
    await waitFor(() => expect(requests.some((r) => r.path === "/api/v1/fleets" && r.method === "POST")).toBe(true));
    const sent = requests.find((r) => r.path === "/api/v1/fleets" && r.method === "POST");
    expect(sent?.body).toEqual({ coordinator: thread, repo: "/home/alice/project", target_ref: "refs/heads/main", verify: ["/usr/bin/true"], max_parallel: 2, max_attempts: 2, timeout_secs: 1800 });
  });

  it("queues an existing task with deduplicated repository-relative scopes", async () => {
    serve([activeRun()]); show();
    await screen.findByText("Task #7");
    await userEvent.type(screen.getByLabelText("Task number"), "9");
    await userEvent.type(screen.getByLabelText("Work scope"), "./src/a.rs\nsrc/b.rs\n./src/a.rs");
    await userEvent.click(screen.getByRole("button", { name: "Queue task" }));
    await waitFor(() => expect(requests.some((r) => r.path.endsWith("/items") && r.method === "POST")).toBe(true));
    expect(requests.find((r) => r.path.endsWith("/items"))?.body).toEqual({ task: 9, paths: ["src/a.rs", "src/b.rs"] });
  });

  it("refuses a scope that escapes the repository without sending a mutation", async () => {
    serve([activeRun()]); show(); await screen.findByText("Task #7");
    await userEvent.type(screen.getByLabelText("Task number"), "9");
    await userEvent.type(screen.getByLabelText("Work scope"), "../private");
    await userEvent.click(screen.getByRole("button", { name: "Queue task" }));
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(requests.some((r) => r.path.endsWith("/items") && r.method === "POST")).toBe(false);
  });

  it("requests cancellation and shows the server outcome", async () => {
    serve([activeRun()]); show(); await screen.findByText("Task #7");
    await userEvent.click(screen.getByRole("button", { name: "Cancel fleet" }));
    await waitFor(() => expect(requests.some((r) => r.path.endsWith("/cancel") && r.method === "POST")).toBe(true));
    expect(await screen.findByText("Cancelled")).toBeTruthy();
  });

  it("shows a load error instead of presenting an empty successful fleet", async () => {
    serve(); vi.stubGlobal("fetch", async () => new Response(JSON.stringify({error:"Fleet service unavailable"}),{status:503}));
    show(false); expect(await screen.findByRole("alert")).toBeTruthy(); expect(screen.queryByText("No fleet work yet.")).toBeNull();
  });
  it("completes accepted work and displays the server terminal state", async () => {
    const run=activeRun();run.items[0].state="integrated";
    serve([run]);show();await screen.findByText("Task #7");
    await userEvent.click(screen.getByRole("button", {name:"Complete fleet"}));
    await waitFor(()=>expect(requests.some(r=>r.path.endsWith("/complete")&&r.method==="POST")).toBe(true));
    expect(await screen.findByText("Completed")).toBeTruthy();
    expect(screen.queryByRole("button",{name:"Queue task"})).toBeNull();
  });

  it("requires explicit acknowledgement and bounded hours before authorizing retirement", async () => {
    serve([stoppedRun()]); show();
    await userEvent.click(await screen.findByText("Retire stopped worker"));
    const form=screen.getByRole("form", {name:"Worker retention for attempt 1"});
    const submit=within(form).getByRole("button", {name:"Authorize worker retirement"});
    expect((submit as HTMLButtonElement).disabled).toBe(true);
    expect(within(form).getByText(/Uncollected worker changes will be permanently deleted/)).toBeTruthy();
    await userEvent.click(within(form).getByRole("checkbox"));
    const hours=within(form).getByLabelText("Retention hours");
    await userEvent.clear(hours); await userEvent.type(hours,"169");
    expect((submit as HTMLButtonElement).disabled).toBe(true);
    expect(requests.some(r=>r.path.endsWith("/retention"))).toBe(false);
    await userEvent.clear(hours); await userEvent.type(hours,"36");
    await userEvent.click(submit);
    await waitFor(()=>expect(requests.some(r=>r.path.endsWith("/retention")&&r.method==="POST")).toBe(true));
    expect(requests.find(r=>r.path.endsWith("/retention"))?.body).toEqual({resource:"worker-1",retain_hours:36,acknowledge_discard:true});
    expect(await screen.findByText("retention-operation")).toBeTruthy();
    expect(screen.getByText("Retirement pending")).toBeTruthy();
    expect(document.querySelector(`time[datetime="${deletionTime}"]`)).toBeTruthy();
    expect(screen.queryByRole("button",{name:"Authorize worker retirement"})).toBeNull();
  });
  it.each([
    {label:"running worker",overrides:{environment:{resource_id:"worker-1",state:"running",joined:true}}},
    {label:"unjoined worker",overrides:{environment:{resource_id:"worker-1",state:"stopped",joined:false}}},
    {label:"collected proposal",overrides:{receipt:{bundle_path:"/durable/proposal.bundle"}}},
    {label:"active attempt",overrides:{state:"executing"}},
    {label:"viewer",overrides:{},readonly:true},
  ])("does not offer destructive retirement for $label",async ({overrides,readonly})=>{
    serve([stoppedRun(overrides)]);show(!readonly);await screen.findByText("Task #7");
    expect(screen.queryByText("Retire stopped worker")).toBeNull();
  });
  it("cannot authorize retirement without the reported worker resource",async()=>{
    serve([stoppedRun({environment:{state:"stopped",joined:true,resource_id:null}})]);show();
    await userEvent.click(await screen.findByText("Retire stopped worker"));
    await userEvent.click(screen.getByRole("checkbox"));
    const submit=screen.getByRole("button",{name:"Authorize worker retirement"});
    expect((submit as HTMLButtonElement).disabled).toBe(true);
    expect(requests.some(r=>r.path.endsWith("/retention"))).toBe(false);
  });
  it("displays recorded retention and its receipt without allowing replacement",async()=>{
    serve([retainedRun(true)]);show();
    expect(await screen.findByText("retention-operation")).toBeTruthy();
    expect(screen.getByText("Retirement receipt recorded")).toBeTruthy();
    expect(document.querySelector(`time[datetime="${deletionTime}"]`)).toBeTruthy();
    expect(screen.queryByText("Retire stopped worker")).toBeNull();
  });
  it("shows retirement authorization errors without inventing a deadline",async()=>{
    serve([stoppedRun()]); const fetchCurrent=globalThis.fetch;
    vi.stubGlobal("fetch",async(input:string,init:RequestInit)=>{
      if(new URL(input,"https://hearth.test").pathname.endsWith("/retention")) return new Response(JSON.stringify({error:"Retirement authorization refused"}),{status:409});
      return fetchCurrent(input,init);
    });
    show();await userEvent.click(await screen.findByText("Retire stopped worker"));
    await userEvent.click(screen.getByRole("checkbox"));
    await userEvent.click(screen.getByRole("button",{name:"Authorize worker retirement"}));
    expect((await screen.findByRole("alert")).textContent).toContain("Retirement authorization refused");
    expect(screen.queryByText("Retirement pending")).toBeNull();
  });

  it("asks an editor to review a parked proposal and records an approval with its note", async () => {
    serve([parkedRun()]); show();
    const review = await screen.findByRole("group", { name: "Landing review for attempt 1" });
    expect(within(review).getByText("Waiting for review.")).toBeTruthy();
    expect(within(review).getByText(`git diff ${"d".repeat(40)} ${"a".repeat(40)}`)).toBeTruthy();
    await userEvent.type(within(review).getByLabelText("Review note"), "  read the diff  ");
    await userEvent.click(within(review).getByRole("button", { name: "Approve landing" }));
    await waitFor(() => expect(requests.some((r) => r.path.endsWith("/review") && r.method === "POST")).toBe(true));
    expect(requests.find((r) => r.path.endsWith("/review"))?.body).toEqual({ decision: "approved", reason: "read the diff" });
    expect(await screen.findByText("Approved. Waiting to be verified and merged.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Approve landing" })).toBeNull();
  });

  it("rejects a parked proposal without a note and shows the failed attempt", async () => {
    serve([parkedRun()]); show();
    await userEvent.click(await screen.findByRole("button", { name: "Reject proposal" }));
    await waitFor(() => expect(requests.some((r) => r.path.endsWith("/review") && r.method === "POST")).toBe(true));
    expect(requests.find((r) => r.path.endsWith("/review"))?.body).toEqual({ decision: "rejected" });
    expect(await screen.findByText("rejected by reviewer")).toBeTruthy();
    expect(screen.queryByRole("group", { name: "Landing review for attempt 1" })).toBeNull();
  });

  it("shows a viewer that a proposal waits for review without offering a decision", async () => {
    serve([parkedRun()]); show(false);
    const review = await screen.findByRole("group", { name: "Landing review for attempt 1" });
    expect(within(review).getByText("Ask someone with editor access to review it.")).toBeTruthy();
    expect(within(review).queryByRole("button")).toBeNull();
  });

  it("reports a refused decision and keeps the proposal waiting", async () => {
    serve([parkedRun()]); const fetchCurrent = globalThis.fetch;
    vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
      if (new URL(input, "https://hearth.test").pathname.endsWith("/review")) return new Response(JSON.stringify({ error: "editor access required" }), { status: 403 });
      return fetchCurrent(input, init);
    });
    show(); await userEvent.click(await screen.findByRole("button", { name: "Approve landing" }));
    expect((await screen.findByRole("alert")).textContent).toContain("editor access required");
    expect(screen.getByText("Waiting for review.")).toBeTruthy();
  });
});
