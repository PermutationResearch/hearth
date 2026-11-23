/** A thread's journal as the page shows it: the person's messages, the
 * agent's words, each tool call with its state and result, checks, and how
 * each turn ended. Pure, so it is tested without a browser. */
import { heldRule } from "./rules";
import type { ChangesSnapshot, HeldRule, ThreadEvent, ThreadState } from "./types";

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

/** One drawing of a static page (docs/plans/html-render-static-snapshots.md). */
export type RenderSize = { scheme: "light" | "dark"; width: number; height: number };

export type Item =
  | { kind: "user"; seq: number; text: string; at: number; to?: string[]; byThread?: string }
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
      /** The team's approval rule that held or refused it, if one did. */
      rule?: HeldRule;
      /** Whether the call stays on the machine or reaches outside it, as
       * Hearth classes the tool (`tool.pending`). */
      reach?: "inside" | "outside";
    }
  | { kind: "verify"; seq: number; command: string; passed: boolean; output: string; exit?: number | null }
  /** A command the thread's starter ran on its machine themselves
   * (docs/plans/person-commands.md): its state until `command.result`. */
  | { kind: "command"; seq: number; command: string; state: CommandState; output: string }
  | { kind: "waiting"; seq: number; agent: string; title: string; call: string; what: string; rule?: HeldRule }
  | { kind: "end"; seq: number; outcome: "completed" | "failed" | "cancelled" | "stopped"; reason?: string }
  | { kind: "changes"; seq: number; files: number; repo: boolean; statusTruncated: boolean }
  | {
      kind: "render";
      seq: number;
      id: number;
      title: string;
      height: number;
      /** Drawn once with no network and served as a still snapshot per scheme. */
      static: boolean;
      /** Each drawing of a static page: its scheme, width and height. */
      sizes: RenderSize[];
    }
  | { kind: "note"; seq: number; text: string }
  /** A guest port opened to the machine's viewers by `expose_port`
   * (docs/plans/machine-aware-tools.md, slice 3), until it expires or is
   * revoked. */
  | { kind: "preview"; seq: number; id: string; port: number; url: string; expiresAt: number; revoked: boolean }
  | NativeTool
  | NativeStatus
  | NativePermissionItem;

/** One native provider session (Codex, Claude Agent). Its events are what the
 * provider reported: evidence, never Hearth's verification. */
export interface NativeScope {
  session: string;
  run: string;
  epoch: number;
}
export interface NativeTool {
  kind: "native-tool";
  seq: number;
  call: string;
  title: string;
  /** As the provider reported it. */
  status: string;
  verified: false;
  scope: NativeScope;
}
export interface NativeStatus {
  kind: "native-status";
  seq: number;
  phase: "attempt-ended" | "interrupted" | "stopped";
  reason?: string;
  cleanup?: string;
  scope: NativeScope;
}
export interface NativePermissionItem {
  kind: "native-permission";
  seq: number;
  permission: string;
  call: string;
  title: string;
  status: "requested" | "decided" | "delivery-intended" | "invalidated";
  decision?: string;
  verified: false;
  scope: NativeScope;
}

const str = (v: unknown): string => (typeof v === "string" ? v : "");

function scopeOf(v: unknown): NativeScope | null {
  const o = (v ?? {}) as Record<string, unknown>;
  return typeof o.session === "string" && typeof o.run === "string" && typeof o.epoch === "number"
    ? { session: o.session, run: o.run, epoch: o.epoch }
    : null;
}
const sameScope = (a: NativeScope | null, b: NativeScope | null): b is NativeScope =>
  !!a && !!b && a.session === b.session && a.run === b.run && a.epoch === b.epoch;
const scopeKey = (s: NativeScope) => `${s.session}/${s.run}/${s.epoch}`;
/** Reported tool states that never go back to running. */
const TERMINAL_NATIVE = ["completed", "failed", "cancelled"];

/** Whether a `provider.session.started` scope replaces the current one: only
 * a newer epoch does; a replayed older start is fenced out. */
function acceptsStart(current: NativeScope | null, next: NativeScope): boolean {
  return !current || next.epoch > current.epoch || sameScope(current, next);
}

/** The native session the journal currently speaks for, or none. */
export function nativeScope(events: ThreadEvent[]): NativeScope | null {
  let current: NativeScope | null = null;
  for (const e of events) {
    if (e.kind !== "provider.session.started") continue;
    const next = scopeOf(e.payload.scope);
    if (next && acceptsStart(current, next)) current = next;
  }
  return current;
}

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
  if (tool === "read_file" && typeof a.path === "string") return a.path;
  // JSON escaping preserves exact newlines, tabs and trailing whitespace in
  // mutations. Never abbreviate the arguments on the approval surface.
  return JSON.stringify(args ?? {}, null, 2);
}

/** Where a person's command is: asked, sent to the machine, or ended as
 * `command.result` says (`not_run`: it never reached the machine). */
export type CommandState = "asked" | "running" | "ended" | "cancelled" | "uncertain" | "not_run" | "failed";

/** A composer text that asks to run a command: `!` and the command. */
export function commandOf(text: string): string | null {
  const m = /^\s*!([\s\S]*)$/.exec(text);
  return m && m[1].trim() ? m[1].trim() : null;
}

export function timeline(events: ThreadEvent[]): Item[] {
  const items: Item[] = [];
  const calls = new Map<string, Extract<Item, { kind: "call" }>>();
  const call = (id: string) => calls.get(id);
  // Native evidence: only the current session's events count, each provider
  // event once, and nothing after Hearth itself ended the turn.
  let native: NativeScope | null = null;
  let ended = false;
  const observed = new Set<string>();
  const tools = new Map<string, NativeTool>();
  const permissions = new Map<string, NativePermissionItem>();
  /** The event's scope when it is the current one and seen for the first time. */
  const fresh = (scope: unknown, id: unknown): NativeScope | null => {
    const s = scopeOf(scope);
    if (!sameScope(native, s)) return null;
    if (typeof id === "string") {
      const key = `${scopeKey(s)}#${id}`;
      if (observed.has(key)) return null;
      observed.add(key);
    }
    return s;
  };
  let command: Extract<Item, { kind: "command" }> | null = null;
  for (const e of events) {
    const p = e.payload;
    switch (e.kind) {
      case "user.command":
        command = { kind: "command", seq: e.seq, command: str(p.command), state: "asked", output: "" };
        items.push(command);
        break;
      case "command.started":
        if (command) command.state = "running";
        break;
      case "command.result": {
        if (command) {
          const state = str(p.state);
          command.state = (["ended", "cancelled", "uncertain", "not_run"].includes(state) ? state : "failed") as CommandState;
          command.output = str(p.output);
          command = null;
        }
        break;
      }
      case "fleet.ready":
      case "agents.ready":
        ended = false;
        items.push({ kind: "note", seq: e.seq, text: str(p.text) });
        break;
      case "user.message":
        ended = false;
        items.push({
          kind: "user",
          seq: e.seq,
          text: str(p.text),
          at: e.at_unix,
          // Another thread's agent wrote it, for the same person.
          ...(e.actor_kind === "agent" ? { byThread: str(p.by_thread) } : {}),
        });
        break;
      case "provider.session.started": {
        const next = scopeOf(p.scope);
        if (!next || !acceptsStart(native, next)) break;
        if (!native || next.epoch > native.epoch) ended = false;
        native = next;
        break;
      }
      case "provider.tool.update": {
        if (ended) break;
        const event = (p.provider_event ?? {}) as Record<string, unknown>;
        const scope = fresh(event, event.id);
        if (!scope) break;
        const key = `${scopeKey(scope)}#${str(p.call_id)}`;
        const known = tools.get(key);
        if (known) {
          if (TERMINAL_NATIVE.includes(known.status)) break;
          known.status = str(p.reported_status);
          if (str(p.title)) known.title = str(p.title);
        } else {
          const item: NativeTool = {
            kind: "native-tool",
            seq: e.seq,
            call: str(p.call_id),
            title: str(p.title),
            status: str(p.reported_status),
            verified: false,
            scope,
          };
          tools.set(key, item);
          items.push(item);
        }
        break;
      }
      case "provider.attempt.ended": {
        if (ended) break;
        const event = (p.provider_event ?? {}) as Record<string, unknown>;
        const scope = fresh(event, event.id);
        if (scope) items.push({ kind: "native-status", seq: e.seq, phase: "attempt-ended", reason: str(p.reason), scope });
        break;
      }
      case "provider.session.interrupted":
      case "provider.session.stopped": {
        // Cleanup facts still matter after the turn ended.
        const scope = scopeOf(p);
        if (!sameScope(native, scope)) break;
        items.push({
          kind: "native-status",
          seq: e.seq,
          phase: e.kind === "provider.session.stopped" ? "stopped" : "interrupted",
          reason: str(p.reason) || undefined,
          cleanup: str(p.cleanup) || undefined,
          scope,
        });
        break;
      }
      case "provider.permission.requested": {
        if (ended) break;
        const scope = scopeOf(p);
        if (!sameScope(native, scope) || permissions.has(str(p.permission_id))) break;
        const item: NativePermissionItem = {
          kind: "native-permission",
          seq: e.seq,
          permission: str(p.permission_id),
          call: str(p.call_id),
          title: str(p.title),
          status: "requested",
          verified: false,
          scope,
        };
        permissions.set(item.permission, item);
        items.push(item);
        break;
      }
      case "provider.permission.decided":
      case "provider.permission.delivery_intended":
      case "provider.permission.invalidated": {
        const known = permissions.get(str(p.permission_id));
        if (!known || !sameScope(known.scope, scopeOf(p))) break;
        if (e.kind === "provider.permission.decided") {
          known.status = "decided";
          known.decision = str(p.decision);
        } else if (e.kind === "provider.permission.delivery_intended") {
          known.status = "delivery-intended";
        } else {
          known.status = "invalidated";
        }
        break;
      }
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
        if (c) {
          c.status = "pending";
          if (p.class === "inside" || p.class === "outside") c.reach = p.class;
          const rule = heldRule(p.rule);
          if (rule) c.rule = rule;
        }
        break;
      }
      case "tool.approved": {
        const c = call(str(p.call_id));
        if (c) c.status = "approved";
        break;
      }
      case "tool.denied": {
        const c = call(str(p.call_id));
        if (c) {
          c.status = "denied";
          // A person's denial names no rule: the one that held the call stays.
          const rule = heldRule(p.rule);
          if (rule) c.rule = rule;
        }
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
      case "agent.waiting": {
        const waiting: Extract<Item, { kind: "waiting" }> = {
          kind: "waiting",
          seq: e.seq,
          agent: str(p.agent),
          title: str(p.title),
          call: str(p.call_id),
          what: describeCall(str(p.tool), p.arguments),
        };
        const rule = heldRule(p.rule);
        if (rule) waiting.rule = rule;
        items.push(waiting);
        break;
      }
      case "port.exposed":
        items.push({
          kind: "preview",
          seq: e.seq,
          id: str(p.preview),
          port: typeof p.port === "number" ? p.port : 0,
          url: str(p.url),
          expiresAt: typeof p.expires_at_unix === "number" ? p.expires_at_unix : 0,
          revoked: false,
        });
        break;
      case "port.revoked": {
        const opened = items.find((i): i is Extract<Item, { kind: "preview" }> => i.kind === "preview" && i.id === str(p.preview));
        if (opened) opened.revoked = true;
        break;
      }
      case "host.published":
        items.push({
          kind: "note",
          seq: e.seq,
          text: `Port ${typeof p.port === "number" ? p.port : "?"} is published at ${str(p.url)}${p.visibility === "link" ? " for people with its link" : ", where anyone on the internet can reach it"}.`,
        });
        break;
      case "host.revoked":
        items.push({ kind: "note", seq: e.seq, text: `${str(p.name)} was unpublished.` });
        break;
      case "render.shown":
        items.push({
          kind: "render",
          seq: e.seq,
          id: Number(p.render),
          title: str(p.title),
          height: typeof p.height === "number" ? p.height : 320,
          static: p.static === true,
          sizes: drawnSizes(p.sizes),
        });
        break;
      case "changes.snapshot":
        items.push({
          kind: "changes",
          seq: e.seq,
          repo: p.repo === true,
          files: Array.isArray(p.status) ? p.status.length : 0,
          statusTruncated: typeof p.status_truncated === "boolean" ? p.status_truncated : Array.isArray(p.status) && p.status.length >= 500,
        });
        break;
      case "turn.completed":
        ended = true;
        items.push({ kind: "end", seq: e.seq, outcome: "completed" });
        break;
      case "turn.failed":
        ended = true;
        // A command's run that failed before recording its result.
        if (command) {
          command.state = "failed";
          command = null;
        }
        items.push({ kind: "end", seq: e.seq, outcome: "failed", reason: str(p.error) });
        break;
      case "turn.cancelled":
        ended = true;
        if (command) {
          command.state = "cancelled";
          command = null;
        }
        items.push({ kind: "end", seq: e.seq, outcome: "cancelled" });
        break;
      case "turn.stopped":
        ended = true;
        items.push({ kind: "end", seq: e.seq, outcome: "stopped", reason: str(p.reason) });
        break;
      case "turn.resumed":
        items.push({ kind: "note", seq: e.seq, text: "The control plane restarted; the turn carried on." });
        break;
      case "thread.mode":
        items.push({ kind: "note", seq: e.seq, text: `Mode set to ${str(p.mode)}.` });
        break;
      case "thread.created": {
        // A successor: say what it took over (a plain thread needs no note).
        const from = p.predecessor as Record<string, unknown> | undefined;
        if (from && typeof from === "object") {
          items.push({
            kind: "note",
            seq: e.seq,
            text: `Continued on ${str(p.model)} from a thread on ${str(from.model)}, with its memory (${String(from.memory_messages)} messages).`,
          });
        }
        break;
      }
      case "thread.succeeded":
        items.push({
          kind: "note",
          seq: e.seq,
          text: `Continued on ${str(p.model)} in a new thread. This thread keeps its model; a message here carries on with it.`,
        });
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

/** The reply so far, as the server sends it to a client that (re)connects
 * mid-reply: it replaces what this client had streamed, which may have a gap. */
export function setStreaming(live: Live, text: string): Live {
  return { ...live, streaming: text };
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
export interface RecordedChanges {
  seq: number;
  at: number;
  byPerson: boolean;
  snapshot: ChangesSnapshot;
}

export function latestChanges(
  events: ThreadEvent[],
): RecordedChanges | null {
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

/** The question an approval asks, in words for whoever decides: what kind
 * of thing the call does and where, never only the tool's name. */
export function approvalQuestion(tool: string, machine: string | null): string {
  const on = machine ? ` on ${machine}` : "";
  if (tool === "publish_port") {
    return `Put a server${on} on the public internet? Anyone with its name or link can reach it, with no sign-in.`;
  }
  switch (callKind(tool)) {
    case "command":
      return `Run a command${on}?`;
    case "read":
      return `Read a file${on}?`;
    case "write":
      return `Write a file${on}?`;
    case "edit":
      return `Edit a file${on}?`;
    case "agent":
      return "Start a subagent?";
    case "teammate":
      return "Ask a teammate?";
    case "page":
      return "Show a page?";
    default:
      return `Use ${tool}?`;
  }
}

/** How many of `group`'s failed calls ran again later in the thread, the
 * same way, and succeeded: a failure the agent recovered from. */
export function laterPassed(group: { id: string; tool: string; args: unknown; status: CallStatus }[], all: Item[]): number {
  const calls = all.filter((i): i is Extract<Item, { kind: "call" }> => i.kind === "call");
  return group.filter((failed) => {
    if (failed.status !== "failed") return false;
    const at = calls.findIndex((c) => c.id === failed.id);
    const same = callRow(failed.tool, failed.args).detail;
    return calls.slice(at + 1).some((c) => c.tool === failed.tool && c.status === "done" && callRow(c.tool, c.args).detail === same);
  }).length;
}

/** Zeron's summary of a run of calls: "Ran 2 commands · Edited 1 file · 1 failed".
 * `recovered` of the failures later ran again and passed ([`laterPassed`]). */
export function workSummary(calls: { tool: string; status: CallStatus }[], recovered = 0): string {
  const counts = new Map<CallKind, number>();
  for (const c of calls) counts.set(callKind(c.tool), (counts.get(callKind(c.tool)) ?? 0) + 1);
  const parts = [...counts].map(([kind, n]) => {
    const [verb, one, many] = NOUN[kind];
    return `${verb} ${n} ${n === 1 ? one : many}`;
  });
  const failed = calls.filter((c) => c.status === "failed" || c.status === "uncertain").length;
  const denied = calls.filter((c) => c.status === "denied").length;
  const cancelled = calls.filter((c) => c.status === "cancelled").length;
  if (failed) {
    parts.push(
      recovered >= failed
        ? `${failed} failed, later passed`
        : recovered > 0
          ? `${failed} failed (${recovered} later passed)`
          : `${failed} failed`,
    );
  }
  if (denied) parts.push(`${denied} denied`);
  if (cancelled) parts.push(`${cancelled} cancelled`);
  return parts.join(" · ");
}

/** Stable across repeated tool calls sharing one assistant-message sequence. */
export function itemKey(item: Item): string {
  return item.kind === "call" ? `call-${item.id}` : `${item.kind}-${item.seq}`;
}

/** Search the recorded journal, not the model's compressed memory. Results
 * count matching entries; embedded agent pages are intentionally not searched. */
export function conversationMatches(items: Item[], streaming: string, query: string): { key: string; text: string }[] {
  const needle = query.trim().toLocaleLowerCase();
  if (!needle) return [];
  const matches: { key: string; text: string }[] = [];
  for (const item of items) {
    let text = "";
    switch (item.kind) {
      case "user": case "agent": case "note": text = item.text; break;
      case "preview": text = item.url; break;
      case "call": text = `${item.tool}\n${callDetail(item.tool, item.args)}\n${item.output ?? ""}`; break;
      case "verify": text = `${item.command}\n${item.output}`; break;
      case "mention": text = `${item.handle}\n${item.reason ?? ""}`; break;
      case "waiting": text = `${item.title}\n${item.what}`; break;
      case "end": if (item.outcome !== "completed") text = item.reason ?? item.outcome; break;
      case "native-tool": case "native-permission": text = item.title; break;
      case "native-status": text = item.reason ?? ""; break;
    }
    if (text.toLocaleLowerCase().includes(needle)) matches.push({ key: itemKey(item), text });
  }
  if (streaming.toLocaleLowerCase().includes(needle)) matches.push({ key: "streaming", text: streaming });
  return matches;
}

/** A static page's drawings; anything malformed is dropped. */
function drawnSizes(raw: unknown): RenderSize[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((r): RenderSize[] => {
    if (!r || typeof r !== "object") return [];
    const { scheme, width, height } = r as Record<string, unknown>;
    if ((scheme !== "light" && scheme !== "dark") || typeof width !== "number" || typeof height !== "number") return [];
    return [{ scheme, width, height }];
  });
}
