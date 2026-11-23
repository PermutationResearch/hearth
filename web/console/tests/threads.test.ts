import { describe, expect, it } from "vitest";
import {
  acceptsMessages,
  addDelta,
  approvalQuestion,
  addEvent,
  callRow,
  commandOf,
  conversationMatches,
  describeCall,
  emptyLive,
  fold,
  lastSeq,
  laterPassed,
  latestChanges,
  pendingCalls,
  threadPill,
  workSummary,
  timeline,
} from "../src/threads";
import type { ThreadEvent } from "../src/types";

let seq = 0;
const ev = (kind: string, payload: Record<string, unknown> = {}): ThreadEvent => ({
  seq: ++seq,
  at_unix: 1_800_000_000 + seq,
  actor_kind: "system",
  actor_user: null,
  kind,
  payload,
});

describe("timeline", () => {
  it("shows an autonomous fleet wakeup as a system note", () => {
    seq = 0;
    expect(timeline([ev("fleet.ready", { text: "Fleet settled: two integrated." })])).toEqual([
      { kind: "note", seq: 1, text: "Fleet settled: two integrated." },
    ]);
  });

  it("shows subagents waking their parent as a system note", () => {
    seq = 0;
    expect(timeline([ev("agents.ready", { text: "Two subagents ended their turns." })])).toEqual([
      { kind: "note", seq: 1, text: "Two subagents ended their turns." },
    ]);
  });

  it("notes a switch of models in both threads", () => {
    seq = 0;
    const successor = timeline([
      ev("thread.created", { model: "careful", predecessor: { model: "fast", memory_messages: 4 } }),
    ]);
    expect(successor).toEqual([
      { kind: "note", seq: 1, text: "Continued on careful from a thread on fast, with its memory (4 messages)." },
    ]);
    seq = 0;
    expect(timeline([ev("thread.created", { model: "fast" })])).toEqual([]);
    const predecessor = timeline([ev("thread.succeeded", { model: "careful" })]);
    expect(predecessor).toEqual([
      {
        kind: "note",
        seq: 2,
        text: "Continued on careful in a new thread. This thread keeps its model; a message here carries on with it.",
      },
    ]);
  });

  it("keeps an agent's message apart from a person's", () => {
    seq = 0;
    const person = { ...ev("user.message", { text: "count" }), actor_kind: "user" as const, actor_user: "u1" };
    const agent = {
      ...ev("user.message", { text: "count again", by_thread: "parent-1" }),
      actor_kind: "agent" as const,
      actor_user: "u1",
    };
    const users = timeline([person, agent]).filter((item) => item.kind === "user");
    expect(users.map((item) => (item.kind === "user" ? item.byThread : "not a message"))).toEqual([
      undefined,
      "parent-1",
    ]);
  });

  it("follows each call from the model's request to its result", () => {
    seq = 0;
    const items = timeline([
      ev("thread.created", { title: "t" }),
      ev("user.message", { text: "ship it" }),
      ev("turn.started"),
      ev("assistant.message", {
        text: "On it.",
        tool_calls: [
          { id: "a", name: "bash", arguments: JSON.stringify({ command: "make\nmake test" }) },
          { id: "b", name: "deploy", arguments: JSON.stringify({ env: "prod" }) },
          { id: "c", name: "write_file", arguments: JSON.stringify({ path: "/root/x", content: "y" }) },
        ],
      }),
      ev("tool.started", { call_id: "a" }),
      ev("tool.result", { call_id: "a", output: "exit 0", state: "done", is_error: false }),
      ev("tool.pending", { call_id: "b" }),
      ev("tool.denied", { call_id: "b" }),
      ev("tool.result", { call_id: "b", output: "Denied by bob", is_error: true, denied: true }),
      ev("tool.started", { call_id: "c" }),
      ev("turn.resumed"),
      ev("tool.result", { call_id: "c", output: "unknown", state: "uncertain", is_error: true }),
      ev("turn.completed"),
    ]);
    expect(items.map((i) => i.kind)).toEqual(["user", "agent", "call", "call", "call", "note", "end"]);
    const calls = items.filter((i) => i.kind === "call");
    expect(calls.map((c) => [c.id, c.status, c.output])).toEqual([
      ["a", "done", "exit 0"],
      ["b", "denied", "Denied by bob"],
      ["c", "uncertain", "unknown"],
    ]);
    expect(describeCall(calls[0].tool, calls[0].args)).toBe("bash: make");
    expect(describeCall(calls[2].tool, calls[2].args)).toBe("write_file: /root/x");
  });

  it("shows a pause, a subagent's pause, checks and stops", () => {
    seq = 0;
    const items = timeline([
      ev("user.message", { text: "go" }),
      ev("assistant.message", { text: "", tool_calls: [{ id: "a", name: "edit_file", arguments: "{}" }] }),
      ev("tool.pending", { call_id: "a" }),
      ev("agent.waiting", { agent: "child", title: "fixer", call_id: "x", tool: "bash", arguments: { command: "rm -rf build" } }),
      ev("verify.failed", { command: "cargo test", exit: 101, output: "1 failed" }),
      ev("turn.stopped", { reason: "the thread used its token budget" }),
    ]);
    expect(items[0]).toMatchObject({ kind: "user", text: "go" });
    expect(items[1]).toMatchObject({ kind: "call", status: "pending" });
    expect(items[2]).toMatchObject({ kind: "waiting", agent: "child", what: "bash: rm -rf build" });
    expect(items[3]).toMatchObject({ kind: "verify", passed: false, exit: 101 });
    expect(items[4]).toMatchObject({ kind: "end", outcome: "stopped", reason: "the thread used its token budget" });
  });
});

describe("a person's commands", () => {
  it("follows each command from the ask to its result, apart from the agent's calls", () => {
    seq = 0;
    expect(
      timeline([
        ev("user.command", { command: "cargo test" }),
        ev("command.started", { call: "person-command-1" }),
        ev("command.result", { state: "ended", output: "exit 0\nok\n" }),
        ev("user.command", { command: "make" }),
        ev("command.started", {}),
        ev("command.result", { state: "uncertain", output: "lost" }),
        ev("user.command", { command: "ls" }),
        ev("turn.failed", { error: "database down" }),
      ]),
    ).toEqual([
      { kind: "command", seq: 1, command: "cargo test", state: "ended", output: "exit 0\nok\n" },
      { kind: "command", seq: 4, command: "make", state: "uncertain", output: "lost" },
      { kind: "command", seq: 7, command: "ls", state: "failed", output: "" },
      { kind: "end", seq: 8, outcome: "failed", reason: "database down" },
    ]);
  });

  it("shows a command still running", () => {
    seq = 0;
    expect(timeline([ev("user.command", { command: "sleep 9" }), ev("command.started", {})])).toEqual([
      { kind: "command", seq: 1, command: "sleep 9", state: "running", output: "" },
    ]);
  });

  it("reads a command from a composer text that opens with !", () => {
    expect(commandOf("!cargo test")).toBe("cargo test");
    expect(commandOf("  ! ls -la\n")).toBe("ls -la");
    expect(commandOf("!")).toBeNull();
    expect(commandOf("run !this")).toBeNull();
    expect(commandOf("hello")).toBeNull();
  });
});

describe("live state", () => {
  it("keeps the journal in order without repeats after a reconnect replays it", () => {
    seq = 0;
    const [a, b, c] = [ev("user.message", { text: "x" }), ev("turn.started"), ev("assistant.message", { text: "y" })];
    let live = addEvent(addEvent(emptyLive, b), a);
    live = addDelta(live, "streamed ");
    live = addEvent(live, a);
    expect(live.events.map((e) => e.seq)).toEqual([1, 2]);
    expect(live.streaming).toBe("streamed ");
    live = addEvent(live, c);
    expect(live.streaming).toBe("", );
    expect(lastSeq(live)).toBe(3);
  });

  it("takes a message only when no turn is open", () => {
    expect(acceptsMessages("idle")).toBe(true);
    expect(acceptsMessages("paused_access")).toBe(true);
    expect(acceptsMessages("running")).toBe(false);
    expect(acceptsMessages("waiting_approval")).toBe(false);
    expect(acceptsMessages("waiting_budget")).toBe(false);
  });
});

describe("a calm journal", () => {
  it("folds finished calls into one line and keeps a waiting call in view", () => {
    seq = 0;
    const call = (id: string, name: string) => ({ id, name, arguments: "{}" });
    const shown = fold(
      timeline([
        ev("user.message", { text: "go" }),
        ev("assistant.message", { text: "", tool_calls: [call("a", "bash"), call("b", "bash"), call("c", "edit_file")] }),
        ev("tool.result", { call_id: "a", output: "", state: "done" }),
        ev("tool.result", { call_id: "b", output: "", state: "failed", is_error: true }),
        ev("tool.result", { call_id: "c", output: "", state: "done" }),
        ev("assistant.message", { text: "next", tool_calls: [call("d", "write_file")] }),
        ev("tool.pending", { call_id: "d" }),
        ev("changes.snapshot", { repo: true, status: [" M a", "?? b"] }),
      ]),
    );
    expect(shown.map((s) => s.kind)).toEqual(["user", "calls", "agent", "call", "changes"]);
    const calls = shown[1];
    expect(calls.kind === "calls" && workSummary(calls.calls)).toBe("Ran 2 commands · Edited 1 file · 1 failed");
    expect(shown[3]).toMatchObject({ kind: "call", id: "d", status: "pending" });
    expect(shown[4]).toMatchObject({ kind: "changes", files: 2, repo: true });
  });

  it("finds the latest snapshot of the changes", () => {
    seq = 0;
    const first = ev("changes.snapshot", { repo: true, status: [] });
    const later = { ...ev("changes.snapshot", { repo: true, status: [" M x"] }), actor_kind: "user" as const };
    expect(latestChanges([first, ev("turn.completed")])?.seq).toBe(first.seq);
    expect(latestChanges([first, later])).toMatchObject({ seq: later.seq, byPerson: true });
    expect(latestChanges([ev("turn.completed")])).toBeNull();
  });
});

describe("pages and pills", () => {
  it("shows a page an agent rendered where it was shown", () => {
    seq = 0;
    const items = timeline([
      ev("assistant.message", { text: "", tool_calls: [{ id: "r1", name: "html_render", arguments: "{}" }] }),
      ev("render.shown", { render: 9, title: "Build times", height: 320 }),
      ev("tool.result", { call_id: "r1", output: "Shown", state: "done" }),
    ]);
    expect(items.map((i) => i.kind)).toEqual(["call", "render"]);
    expect(items[1]).toEqual({ kind: "render", seq: 2, id: 9, title: "Build times", height: 320, static: false, sizes: [] });
  });

  it("keeps a static page's drawings, dropping malformed ones", () => {
    seq = 0;
    const [item] = timeline([
      ev("render.shown", {
        render: 4, title: "Q3", height: 340, static: true,
        sizes: [
          { scheme: "light", width: 728, height: 300 },
          { scheme: "dark", width: 320, height: 540 },
          { scheme: "sepia", width: 728, height: 9 },
          { scheme: "dark", width: "320", height: 1 },
        ],
      }),
    ]);
    expect(item).toEqual({
      kind: "render", seq: 1, id: 4, title: "Q3", height: 340, static: true,
      sizes: [{ scheme: "light", width: 728, height: 300 }, { scheme: "dark", width: 320, height: 540 }],
    });
  });

  it("lists the calls that wait for a person, oldest first", () => {
    seq = 0;
    const items = timeline([
      ev("assistant.message", {
        text: "",
        tool_calls: [
          { id: "a", name: "deploy", arguments: "{}" },
          { id: "b", name: "deploy", arguments: "{}" },
          { id: "c", name: "bash", arguments: "{}" },
        ],
      }),
      ev("tool.pending", { call_id: "b" }),
      ev("tool.pending", { call_id: "a" }),
      ev("tool.started", { call_id: "c" }),
    ]);
    expect(pendingCalls(items).map((c) => c.id)).toEqual(["a", "b"]);
  });

  it("marks what needs a person, what works and what failed; nothing at rest", () => {
    expect(threadPill("waiting_approval")).toEqual({ label: "Waits for you", tone: "attention" });
    expect(threadPill("running")).toEqual({ label: "Working", tone: "working" });
    expect(threadPill("failed")?.tone).toBe("failed");
    expect(threadPill("idle")).toBeNull();
    expect(threadPill("stopped")).toBeNull();
  });
});

describe("work rows", () => {
  it("says what each call does with a verb and its target", () => {
    expect(callRow("bash", { command: "cargo test\n--release" })).toEqual({ verb: "Run", detail: "cargo test" });
    expect(callRow("edit_file", { path: "/root/a.rs" })).toEqual({ verb: "Edit", detail: "/root/a.rs" });
    expect(callRow("ask_teammate", { handle: "reviewer", message: "look" })).toEqual({ verb: "Ask", detail: "@reviewer look" });
    expect(callRow("html_render", { title: "Build times", html: "x" })).toEqual({ verb: "Show", detail: "Build times" });
    expect(callRow("deploy", { env: "prod" })).toEqual({ verb: "deploy", detail: '{"env":"prod"}' });
  });

  it("summarises a run of calls by kind, and what did not get done", () => {
    const c = (tool: string, status: "done" | "failed" | "denied" | "cancelled" = "done") => ({ tool, status });
    expect(workSummary([c("bash")])).toBe("Ran 1 command");
    expect(workSummary([c("read_file"), c("read_file"), c("html_render"), c("deploy", "denied")])).toBe(
      "Read 2 files · Showed 1 page · Used 1 tool · 1 denied",
    );
    expect(workSummary([c("spawn_agent", "cancelled")])).toBe("Worked with 1 subagent · 1 cancelled");
  });

  it("says a failure passed later only when the same call ran again and succeeded", () => {
    seq = 0;
    const call = (id: string, command: string) => ({ id, name: "bash", arguments: JSON.stringify({ command }) });
    const items = timeline([
      ev("assistant.message", { tool_calls: [call("t1", "npm test"), call("l1", "npm run lint")] }),
      ev("tool.result", { call_id: "t1", state: "failed", output: "exit 1" }),
      ev("tool.result", { call_id: "l1", state: "failed", output: "exit 1" }),
      ev("assistant.message", { tool_calls: [call("t2", "npm test")] }),
      ev("tool.result", { call_id: "t2", state: "done", output: "exit 0" }),
    ]);
    const first = items.filter((i) => i.kind === "call").slice(0, 2) as Parameters<typeof laterPassed>[0];
    expect(laterPassed(first, items), "npm test passed later; the lint did not run again").toBe(1);
    expect(workSummary(first, 1)).toBe("Ran 2 commands · 2 failed (1 later passed)");
    expect(workSummary(first.slice(0, 1), 1)).toBe("Ran 1 command · 1 failed, later passed");
    expect(workSummary(first, 0)).toBe("Ran 2 commands · 2 failed");
  });
});

describe("approvals", () => {
  it("ask what a call does and where, never only the tool's name", () => {
    expect(approvalQuestion("bash", "dev")).toBe("Run a command on dev?");
    expect(approvalQuestion("write_file", "dev")).toBe("Write a file on dev?");
    expect(approvalQuestion("edit_file", null)).toBe("Edit a file?");
    expect(approvalQuestion("deploy", "dev")).toBe("Use deploy?");
  });

  it("know whether a waiting call reaches outside the machine", () => {
    seq = 0;
    const items = timeline([
      ev("assistant.message", { tool_calls: [{ id: "d1", name: "deploy", arguments: "{}" }, { id: "b1", name: "bash", arguments: "{}" }] }),
      ev("tool.pending", { call_id: "d1", class: "outside" }),
      ev("tool.pending", { call_id: "b1", class: "inside" }),
    ]);
    const reach = Object.fromEntries(items.flatMap((i) => (i.kind === "call" ? [[i.id, i.reach]] : [])));
    expect(reach).toEqual({ d1: "outside", b1: "inside" });
  });
});

it("finds distinct same-step tool entries and replaces streamed matches with the stored reply", () => {
  const items = timeline([
    { ...ev("user.message", { text: "Needle in history" }), seq: 1 },
    { ...ev("assistant.message", { tool_calls: [
      { id: "a", name: "bash", arguments: '{"command":"echo needle"}' },
      { id: "b", name: "read_file", arguments: '{"path":"needle.txt"}' },
    ] }), seq: 2 },
  ]);
  expect(conversationMatches(items, "live NEEDLE", " needle ").map((m) => m.key)).toEqual([
    "user-1", "call-a", "call-b", "streaming",
  ]);
  expect(conversationMatches(items, "live", "missing")).toEqual([]);
  expect(conversationMatches(items, "live", "  ")).toEqual([]);
  const stored = [...items, ...timeline([{ ...ev("assistant.message", { text: "live needle" }), seq: 3 }])];
  expect(conversationMatches(stored, "", "live needle").map((m) => m.key)).toEqual(["agent-3"]);
});
