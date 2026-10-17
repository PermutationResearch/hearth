/** A thread's journal as the page shows it: the person's messages, the
 * agent's words, each tool call with its state and result, checks, and how
 * each turn ended. Pure, so it is tested without a browser. */
import type { ChangesSnapshot, ThreadEvent, ThreadState } from "./types";

export type CallStatus =
  | "queued"
  | "pending"
  | "approved"
  | "running"
  | "done"
  | "failed"
  | "denied"
  | "uncertain"
  | "cancelled";

export type Item =
  | { kind: "user"; seq: number; text: string; at: number; to?: string[] }
  | { kind: "mention"; seq: number; handle: string; thread?: string; reason?: string }
  | { kind: "agent"; seq: number; text: string }
  | {
      kind: "call";
      seq: number;
      id: string;
      tool: string;
      args: unknown;
      status: CallStatus;
      output?: string;
    }
  | { kind: "verify"; seq: number; command: string; passed: boolean; output: string; exit?: number | null }
  | { kind: "waiting"; seq: number; agent: string; title: string; call: string; what: string }
  | { kind: "end"; seq: number; outcome: "completed" | "failed" | "cancelled" | "stopped"; reason?: string }
  | { kind: "changes"; seq: number; files: number; repo: boolean }
  | { kind: "render"; seq: number; id: number; title: string; height: number }
  | { kind: "note"; seq: number; text: string };

const str = (v: unknown): string => (typeof v === "string" ? v : "");

/** One line saying what a call does: the command, or the file. */
export function describeCall(tool: string, args: unknown): string {
  const a = (args ?? {}) as Record<string, unknown>;
  const detail =
    tool === "bash"
      ? str(a.command)
      : ["read_file", "write_file", "edit_file"].includes(tool)
        ? str(a.path)
        : JSON.stringify(args ?? {});
  return `${tool}: ${detail.split("\n")[0]}`;
}

/** What a call would do, in full, for the person deciding on it: the
 * command, the file, or the arguments. */
export function callDetail(tool: string, args: unknown): string {
  const a = (args ?? {}) as Record<string, unknown>;
  if (tool === "bash" && typeof a.command === "string") return a.command;
  if (["read_file", "write_file", "edit_file"].includes(tool) && typeof a.path === "string") return a.path;
  return JSON.stringify(args ?? {}, null, 2);
}

export function timeline(events: ThreadEvent[]): Item[] {
  const items: Item[] = [];
  const calls = new Map<string, Extract<Item, { kind: "call" }>>();
  const call = (id: string) => calls.get(id);
  for (const e of events) {
    const p = e.payload;
    switch (e.kind) {
      case "user.message":
        items.push({ kind: "user", seq: e.seq, text: str(p.text), at: e.at_unix });
        break;
      case "user.note": {
        // Addressed to teammates: this thread's agent did not take it.
        const to = Array.isArray(p.to) ? p.to.map(str) : [];
        items.push({ kind: "user", seq: e.seq, text: str(p.text), at: e.at_unix, to });
        break;
      }
      case "mention.sent":
        items.push({ kind: "mention", seq: e.seq, handle: str(p.handle), thread: str(p.thread) || undefined });
        break;
      case "mention.refused":
        items.push({ kind: "mention", seq: e.seq, handle: str(p.handle), reason: str(p.reason) });
        break;
      case "assistant.message": {
        if (str(p.text).trim()) items.push({ kind: "agent", seq: e.seq, text: str(p.text) });
        const asked = Array.isArray(p.tool_calls) ? (p.tool_calls as Record<string, unknown>[]) : [];
        for (const c of asked) {
          let args: unknown = c.arguments;
          if (typeof args === "string") {
            try {
              args = JSON.parse(args);
            } catch {
              // shown as sent
            }
          }
          const item: Extract<Item, { kind: "call" }> = {
            kind: "call",
            seq: e.seq,
            id: str(c.id),
            tool: str(c.name),
            args,
            status: "queued",
          };
          calls.set(item.id, item);
          items.push(item);
        }
        break;
      }
      case "tool.pending": {
        const c = call(str(p.call_id));
        if (c) c.status = "pending";
        break;
      }
      case "tool.approved": {
        const c = call(str(p.call_id));
        if (c) c.status = "approved";
        break;
      }
      case "tool.denied": {
        const c = call(str(p.call_id));
        if (c) c.status = "denied";
        break;
      }
      case "tool.started": {
        const c = call(str(p.call_id));
        if (c) c.status = "running";
        break;
      }
      case "tool.result": {
        const c = call(str(p.call_id));
        if (!c) break;
        c.output = str(p.output);
        if (p.denied === true) c.status = "denied";
        else {
          const state = str(p.state);
          c.status = (["done", "failed", "uncertain", "cancelled"].includes(state)
            ? state
            : p.is_error === true
              ? "failed"
              : "done") as CallStatus;
        }
        break;
      }
      case "verify.failed":
      case "verify.passed":
        items.push({
          kind: "verify",
          seq: e.seq,
          command: str(p.command),
          passed: e.kind === "verify.passed",
          output: str(p.output),
          exit: typeof p.exit === "number" ? p.exit : null,
        });
        break;
      case "agent.waiting":
        items.push({
          kind: "waiting",
          seq: e.seq,
          agent: str(p.agent),
          title: str(p.title),
          call: str(p.call_id),
          what: describeCall(str(p.tool), p.arguments),
        });
        break;
      case "render.shown":
        items.push({
          kind: "render",
          seq: e.seq,
          id: Number(p.render),
          title: str(p.title),
          height: typeof p.height === "number" ? p.height : 320,
        });
        break;
      case "changes.snapshot":
        items.push({
          kind: "changes",
          seq: e.seq,
          repo: p.repo === true,
          files: Array.isArray(p.status) ? p.status.length : 0,
        });
        break;
      case "turn.completed":
        items.push({ kind: "end", seq: e.seq, outcome: "completed" });
        break;
      case "turn.failed":
        items.push({ kind: "end", seq: e.seq, outcome: "failed", reason: str(p.error) });
        break;
      case "turn.cancelled":
        items.push({ kind: "end", seq: e.seq, outcome: "cancelled" });
        break;
      case "turn.stopped":
        items.push({ kind: "end", seq: e.seq, outcome: "stopped", reason: str(p.reason) });
        break;
      case "turn.resumed":
        items.push({ kind: "note", seq: e.seq, text: "The control plane restarted; the turn carried on." });
        break;
      case "thread.mode":
        items.push({ kind: "note", seq: e.seq, text: `Mode set to ${str(p.mode)}.` });
        break;
      case "thread.budget":
        items.push({
          kind: "note",
          seq: e.seq,
          text: p.token_budget == null ? "Token budget removed." : `Token budget set to ${String(p.token_budget)}.`,
        });
        break;
    }
  }
  return items;
}

/** What a page keeps of a live thread: the journal so far, and the model's
 * text while it streams (dropped once the step is stored). */
export interface Live {
  events: ThreadEvent[];
  streaming: string;
}

export const emptyLive: Live = { events: [], streaming: "" };

/** Add a stored event; one already held (a replay after reconnecting) is
 * ignored, so the journal stays in seq order without gaps or repeats. */
export function addEvent(live: Live, e: ThreadEvent): Live {
  if (live.events.some((x) => x.seq === e.seq)) return live;
  const events = [...live.events, e].sort((a, b) => a.seq - b.seq);
  return { events, streaming: e.kind === "assistant.message" ? "" : live.streaming };
}

export function addDelta(live: Live, text: string): Live {
  return { ...live, streaming: live.streaming + text };
}

/** The newest seq held, to resume after. */
export function lastSeq(live: Live): number {
  return live.events.length ? live.events[live.events.length - 1].seq : 0;
}

export const THREAD_STATE: Record<ThreadState, { label: string; tone: "ok" | "idle" | "busy" | "warn" }> = {
  idle: { label: "Idle", tone: "idle" },
  running: { label: "Working", tone: "busy" },
  waiting_approval: { label: "Waits for you", tone: "warn" },
  waiting_budget: { label: "Out of budget", tone: "warn" },
  paused_access: { label: "Paused: no access", tone: "warn" },
  failed: { label: "Failed", tone: "warn" },
  stopped: { label: "Stopped", tone: "idle" },
};

/** Whether a person can send a message now. */
export function acceptsMessages(state: ThreadState): boolean {
  return state === "idle" || state === "paused_access" || state === "failed" || state === "stopped";
}

/** The latest snapshot of what the thread changed, if any was taken. */
export function latestChanges(
  events: ThreadEvent[],
): { seq: number; at: number; byPerson: boolean; snapshot: ChangesSnapshot } | null {
  for (let i = events.length - 1; i >= 0; i--) {
    const e = events[i];
    if (e.kind === "changes.snapshot") {
      return {
        seq: e.seq,
        at: e.at_unix,
        byPerson: e.actor_kind === "user",
        snapshot: e.payload as unknown as ChangesSnapshot,
      };
    }
  }
  return null;
}

type CallItem = Extract<Item, { kind: "call" }>;
export type Shown = Item | { kind: "calls"; seq: number; calls: CallItem[] };

/** Calls waiting for a person's decision, oldest first. */
export function pendingCalls(items: Item[]): CallItem[] {
  return items.filter((i): i is CallItem => i.kind === "call" && i.status === "pending");
}

/** How the sidebar marks a thread (T3 Code's status pills): what needs a
 * person, what works, what failed. A thread at rest has none. */
export function threadPill(state: ThreadState): { label: string; tone: "attention" | "working" | "failed" } | null {
  switch (state) {
    case "waiting_approval":
      return { label: "Waits for you", tone: "attention" };
    case "waiting_budget":
      return { label: "Out of budget", tone: "attention" };
    case "paused_access":
      return { label: "Paused", tone: "attention" };
    case "running":
      return { label: "Working", tone: "working" };
    case "failed":
      return { label: "Failed", tone: "failed" };
    default:
      return null;
  }
}

const SETTLED: CallStatus[] = ["done", "failed", "uncertain", "cancelled", "denied"];

/** A calm journal: tool calls that are over fold into one line per run of
 * them; a call that is waiting, approved or running stays in view. */
export function fold(items: Item[]): Shown[] {
  const out: Shown[] = [];
  for (const item of items) {
    const settled = item.kind === "call" && SETTLED.includes(item.status);
    const last = out[out.length - 1];
    if (settled && last?.kind === "calls") {
      last.calls.push(item as CallItem);
    } else if (settled) {
      out.push({ kind: "calls", seq: item.seq, calls: [item as CallItem] });
    } else {
      out.push(item);
    }
  }
  return out;
}

/** The kind of work a call is, for its icon and its verb. */
export type CallKind = "command" | "read" | "write" | "edit" | "agent" | "teammate" | "page" | "tasks" | "other";

export function callKind(tool: string): CallKind {
  if (tool === "bash") return "command";
  if (tool === "read_file") return "read";
  if (tool === "write_file") return "write";
  if (tool === "edit_file") return "edit";
  if (["spawn_agent", "agent_result", "list_agents"].includes(tool)) return "agent";
  if (["ask_teammate", "teammate_result"].includes(tool)) return "teammate";
  if (tool === "html_render") return "page";
  if (tool.startsWith("task_") || tool.endsWith("_task") || tool.endsWith("_tasks")) return "tasks";
  return "other";
}

const VERB: Record<CallKind, string> = {
  command: "Run",
  read: "Read",
  write: "Write",
  edit: "Edit",
  agent: "Subagent",
  teammate: "Ask",
  page: "Show",
  tasks: "Tasks",
  other: "Use",
};

/** One call as a work row (Zeron's): a verb and what it acts on. */
export function callRow(tool: string, args: unknown): { verb: string; detail: string } {
  const a = (args ?? {}) as Record<string, unknown>;
  const kind = callKind(tool);
  const first = (v: unknown) => str(v).split("\n")[0];
  switch (kind) {
    case "command":
      return { verb: VERB[kind], detail: first(a.command) };
    case "read":
    case "write":
    case "edit":
      return { verb: VERB[kind], detail: str(a.path) };
    case "agent":
      return { verb: VERB[kind], detail: first(a.title) || first(a.task) || first(a.agent) || tool };
    case "teammate":
      return { verb: VERB[kind], detail: [a.handle ? `@${str(a.handle)}` : "", first(a.message)].filter(Boolean).join(" ") || tool };
    case "page":
      return { verb: VERB[kind], detail: first(a.title) || "a page" };
    default:
      return { verb: kind === "tasks" ? VERB[kind] : tool, detail: JSON.stringify(args ?? {}) };
  }
}

const NOUN: Record<CallKind, [string, string, string]> = {
  command: ["Ran", "command", "commands"],
  read: ["Read", "file", "files"],
  write: ["Wrote", "file", "files"],
  edit: ["Edited", "file", "files"],
  agent: ["Worked with", "subagent", "subagents"],
  teammate: ["Asked", "teammate", "teammates"],
  page: ["Showed", "page", "pages"],
  tasks: ["Updated", "task", "tasks"],
  other: ["Used", "tool", "tools"],
};

/** Zeron's summary of a run of calls: "Ran 2 commands · Edited 1 file · 1 failed". */
export function workSummary(calls: { tool: string; status: CallStatus }[]): string {
  const counts = new Map<CallKind, number>();
  for (const c of calls) counts.set(callKind(c.tool), (counts.get(callKind(c.tool)) ?? 0) + 1);
  const parts = [...counts].map(([kind, n]) => {
    const [verb, one, many] = NOUN[kind];
    return `${verb} ${n} ${n === 1 ? one : many}`;
  });
  const failed = calls.filter((c) => c.status === "failed" || c.status === "uncertain").length;
  const denied = calls.filter((c) => c.status === "denied").length;
  const cancelled = calls.filter((c) => c.status === "cancelled").length;
  if (failed) parts.push(`${failed} failed`);
  if (denied) parts.push(`${denied} denied`);
  if (cancelled) parts.push(`${cancelled} cancelled`);
  return parts.join(" · ");
}
