import {useState, type ReactNode} from "react";
import {QueryClient, QueryClientProvider} from "@tanstack/react-query";
import {cleanup, render, screen, waitFor} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {MemoryRouter} from "react-router";
import {afterEach, expect, it, vi} from "vitest";
import {DiffReview} from "../src/components/DiffReview";
import {ProjectSpecs} from "../src/components/ProjectSpecs";
import {ReviewWorkbench} from "../src/components/ReviewFeedback";
import {TaskPanel, type TaskControls} from "../src/components/TaskViews";
import {appendReviewContext, type FeedbackComment, type RetainedSpecs, type ReviewAnchor, type AnchorSelection} from "../src/workbench";
import type {TaskDetail, Thread} from "../src/types";
import type {RecordedChanges} from "../src/threads";

const clients: QueryClient[] = [];
let requests: {method: string; path: string; body: unknown}[] = [];
function show(child: ReactNode) {
  const client = new QueryClient({defaultOptions: {queries: {retry: false, gcTime: 0}, mutations: {retry: false}}});
  clients.push(client);
  return render(<QueryClientProvider client={client}><MemoryRouter>{child}</MemoryRouter></QueryClientProvider>);
}
function serve(handler: (method: string, url: URL, body: unknown) => unknown | Promise<unknown>) {
  requests = [];
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const url = new URL(input, "http://control.test"); const method = init.method ?? "GET";
    const body: unknown = init.body ? JSON.parse(String(init.body)) : undefined;
    requests.push({method, path: url.pathname, body});
    if (url.pathname === "/api/v1/csrf") return Response.json({csrf: "fixture"});
    return Response.json(await handler(method, url, body));
  });
}
afterEach(() => {cleanup(); for (const client of clients) client.clear(); clients.length = 0; vi.unstubAllGlobals();});
const thread: Thread = {
  id: "thread", team_id: "team-id", machine_id: "machine-id", started_by: "u1", title: "Order review",
  model: "fixture", mode: "ask", state: "idle", token_budget: null, tokens_used: 0,
  created_at_unix: 1, updated_at_unix: 1, workdir: "/workspace", requires_workspace_migration: false,
  requires_verify_review: false, verify: null, last_seq: 10, team: "team", machine: "machine",
  parent_thread_id: null, depth: 0, routine_id: null, routine_name: null, teammate_id: null, teammate_handle: null, preamble: null,
};
const changes: RecordedChanges = {seq: 8, at: 1, byPerson: true, snapshot: {
  repo: true, branch: "work", head: "a", base: "b", status: [" M a.txt"], truncated: false,
  diff: "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,2 @@\n base\n+new\n",
}};
const task: TaskDetail = {
  id: 2, machine_id: "machine-id", title: "Check orders", detail: "", parent: null,
  status: "open", state: "ready", ready: true, claimed_by: null, claim_stale: false, open_blockers: [], unblocks: 0,
  note: null, created_at_unix: 1, closed_at_unix: null, blocked_by: [], events: [],
};
const specs: RetainedSpecs = {snapshot: {seq: 12, at: 1, byPerson: "u1", snapshot: {
  format: "hearth.specs.v1", nodes: [{id: "orders", type: "contract", title: "Order rules", status: "active",
    parent: "architecture", depends_on: ["authorization"], tags: [], path: "orders/SPEC.md", sha256: "a".repeat(64),
    body: "Only verified candidates publish.", content: "fixture"}], issues: [], truncated: false, files: 1, bytes: 20,
}}};

it("a viewer opens retained project contracts without refreshing the machine", async () => {
  serve(() => specs);
  show(<ProjectSpecs threadId="thread" observedSeq={12} canRefresh={false} />);
  expect(requests.length).toBe(0);
  await userEvent.click(screen.getByRole("button", {name: "Project specs"}));
  await screen.findByText("Only verified candidates publish.");
  expect(screen.queryByRole("button", {name: "Refresh specs"})).toBeNull();
  expect(requests.every(request => request.method === "GET")).toBe(true);
  expect(screen.getByText("Depends on: authorization")).toBeTruthy();
});

it("an editor explicitly refreshes specs while the empty state remains a retained read", async () => {
  let fresh = false;
  serve(method => {if (method === "POST") {fresh = true; return {seq: 12};} return fresh ? specs : {snapshot: null};});
  show(<ProjectSpecs threadId="thread" observedSeq={10} canRefresh />);
  await userEvent.click(screen.getByRole("button", {name: "Project specs"}));
  await screen.findByText(/No spec snapshot recorded/);
  expect(requests.some(request => request.method === "POST")).toBe(false);
  await userEvent.click(screen.getByRole("button", {name: "Refresh specs"}));
  await screen.findByText("Only verified candidates publish.");
  expect(requests.filter(request => request.method === "POST").map(request => request.path)).toEqual(["/api/v1/threads/thread/specs/refresh"]);
});

it("line feedback links an existing task and appends context to the current draft without sending", async () => {
  const comments: FeedbackComment[] = [];
  let finishContext: ((value: unknown) => void) | undefined;
  serve((method, url, value) => {
    if (url.pathname.endsWith("/tasks")) return [task];
    if (method === "GET") return {source: {seq: 8, sha256: "a".repeat(64), payload: changes.snapshot}, current_source_seq: 8, comments, truncated: false};
    if (url.pathname.endsWith("/comments")) {
      const incoming = value as {id: string; anchor: ReviewAnchor; body: string; task_id: number};
      comments.push({...incoming, status: "open", created_by: "u1", at: 1, placement: "placed"}); return comments[0];
    }
    if (url.pathname.endsWith("/context")) return new Promise(resolve => {finishContext = resolve;});
    throw new Error(`Unexpected request ${method} ${url.pathname}`);
  });
  function Draft() {
    const [text, setText] = useState("Keep my draft");
    return <><label>Message draft<textarea aria-label="Message draft" value={text} onChange={event => setText(event.target.value)} /></label>
      <ReviewWorkbench thread={thread} changes={changes} observedSeq={10} canEdit canCompose personId="u1"
        onFeedback={context => setText(current => appendReviewContext(current, context))} /></>;
  }
  show(<Draft />);
  await userEvent.click(screen.getByRole("button", {name: "Review feedback"}));
  await userEvent.click(await screen.findByRole("button", {name: "Comment on after a.txt line 2"}));
  await userEvent.type(screen.getByRole("textbox", {name: "Review comment"}), "Explain the new behavior");
  await userEvent.selectOptions(screen.getByRole("combobox", {name: "Link existing task"}), "2");
  await userEvent.click(screen.getByRole("button", {name: "Save comment"}));
  await screen.findByText(/Comment saved/);
  const saved = requests.find(request => request.path.endsWith("/review/comments"))?.body as {anchor: ReviewAnchor; task_id: number};
  expect(saved.anchor).toEqual({snapshot_seq: 8, snapshot_sha256: "a".repeat(64), path: "a.txt", side: "after", line_start: 2, line_end: 2, quote: "new"});
  expect(saved.task_id).toBe(2);
  await userEvent.click(screen.getByRole("checkbox"));
  await userEvent.click(screen.getByRole("button", {name: "Add feedback to message"}));
  await waitFor(() => expect(finishContext).toBeDefined());
  await userEvent.type(screen.getByRole("textbox", {name: "Message draft"}), " while loading");
  finishContext?.({text: "Captured review context", comments, truncated: false});
  await waitFor(() => expect((screen.getByRole("textbox", {name: "Message draft"}) as HTMLTextAreaElement).value).toBe("Keep my draft while loading\n\nCaptured review context"));
  expect(requests.filter(request => request.method === "POST").map(request => request.path)).toEqual(["/api/v1/threads/thread/review/comments", "/api/v1/threads/thread/review/context"]);
});

it("stale and unavailable feedback cannot be selected into a new message", async () => {
  const comments: FeedbackComment[] = [
    {id: "old", anchor: null, body: null, task_id: null, status: "open", created_by: "u1", at: 1, placement: "unavailable"},
    {id: "stale", anchor: {snapshot_seq: 7, snapshot_sha256: "b".repeat(64), path: "a.txt", side: "after", line_start: 1, line_end: 1, quote: "old"}, body: "Earlier feedback", task_id: null, status: "open", created_by: "u1", at: 1, placement: "stale"},
  ];
  serve(() => ({source: null, current_source_seq: 8, comments, truncated: false}));
  show(<ReviewWorkbench thread={thread} changes={changes} observedSeq={10} canEdit canCompose personId="u1" initialOpen onFeedback={() => {throw new Error("no context expected");}} />);
  await screen.findByText(/its content is withheld/);
  expect(screen.getAllByRole("checkbox").every(box => (box as HTMLInputElement).disabled)).toBe(true);
  expect((screen.getByRole("button", {name: "Add feedback to message"}) as HTMLButtonElement).disabled).toBe(true);
  expect(screen.queryByRole("button", {name: /Comment on after/})).toBeNull();
});

it("the existing task dialog shows recent feedback links without changing task outcome", async () => {
  const detail: TaskDetail = {...task, status: "done", state: "done", ready: false, note: "Verified independently", review_feedback: [{thread_id: "thread", thread_title: "Order review", snapshot_seq: 8, comment_id: "comment", path: "a.txt", status: "open", placement: "stale", window: "recent", limit: 100, truncated: false}]};
  serve((_method, url) => url.pathname.endsWith("/me") ? {user: {id: "u1"}, teams: []} : detail);
  const controls: TaskControls = {steer: () => true, open: () => {}, start: () => {throw new Error("not starting");}, close: () => {}, release: () => {}, machineOf: () => "machine"};
  show(<TaskPanel team="team" machine="machine" id={2} tasks={[task]} controls={controls} onClose={() => {}} />);
  const link = await screen.findByRole("link", {name: "Order review"});
  expect(link.getAttribute("href")).toBe("/threads/thread?changes=1&review=1");
  expect(screen.getByText("Verified independently")).toBeTruthy();
  expect(screen.queryByRole("button", {name: /Start a thread/})).toBeNull();
  expect(requests.every(request => request.method === "GET")).toBe(true);
});

it("before-side feedback uses the source path for a renamed file", async () => {
  const selected: AnchorSelection[] = [];
  const snapshot = {repo: true, diff: "diff --git a/old.txt b/new.txt\n--- a/old.txt\n+++ b/new.txt\n@@ -1 +1 @@\n-before\n+after\n"};
  show(<DiffReview snapshot={snapshot} onAnchor={anchor => selected.push(anchor)} />);
  await userEvent.click(await screen.findByRole("button", {name: "Comment on before old.txt line 1"}));
  expect(selected).toEqual([{path: "old.txt", side: "before", line_start: 1, line_end: 1, quote: "before"}]);
});

it("spaced file names drop only Git's header tab delimiter from comment paths", async () => {
  const selected: AnchorSelection[] = [];
  const snapshot = {repo: true, diff: "diff --git a/my file.txt b/my file.txt\n--- a/my file.txt\t\n+++ b/my file.txt\t\n@@ -1 +1 @@\n-before\n+after\n"};
  show(<DiffReview snapshot={snapshot} onAnchor={anchor => selected.push(anchor)} />);
  await userEvent.click(await screen.findByRole("button", {name: "Comment on after my file.txt line 1"}));
  expect(selected[0].path).toBe("my file.txt");
});

it("header-like hunk text stays source content and cannot rename an anchor", async () => {
  const selected: AnchorSelection[] = [];
  const snapshot = {repo: true, diff: "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,3 @@\n base\n+new\n+++ b/not-a-header.txt\n"};
  show(<DiffReview snapshot={snapshot} onAnchor={anchor => selected.push(anchor)} />);
  await userEvent.click(await screen.findByRole("button", {name: "Comment on after a.txt line 2"}));
  await userEvent.click(screen.getByRole("button", {name: "Comment on after a.txt line 3"}));
  expect(selected.map(anchor => [anchor.path, anchor.quote])).toEqual([["a.txt", "new"], ["a.txt", "++ b/not-a-header.txt"]]);
});
