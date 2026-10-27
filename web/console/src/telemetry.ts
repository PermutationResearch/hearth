import type { ThreadEvent } from "./types";

export interface UsageGroup {
  day: string; model: string; purpose: string; requests: number; unsettled: number;
  usage_unknown: number; cost_unknown: number;
  failed?: number; usage_unknown_failed?: number; unpriced_measured?: number;
  input_tokens: number | null; output_tokens: number | null; cache_read_tokens: number | null; cache_write_tokens: number | null;
  known_cost_micros: number | null;
}
export interface UsageCall {
  id: number; thread: string; model: string; purpose: string; outcome: string | null;
  input_tokens: number | null; output_tokens: number | null; cache_read_tokens: number | null; cache_write_tokens: number | null;
  cost_micros: number | null; started_at_unix: number;
  failure_reason?: "plan_limit" | "invalid_response" | "invalid_stream" | "cancelled" | "provider_error" | null;
}
export interface UsageSnapshot {
  scope: "me" | "team"; team: string | null; since_unix: number; as_of_unix: number;
  groups: UsageGroup[]; calls: UsageCall[]; next_before: number | null;
  budgets: { thread: string; title: string; limit: number; used: number }[];
  budgets_truncated: boolean; quota: null; team_budget: null; cost_basis: string;
}
export function usageTotals(groups: UsageGroup[]) {
  return groups.reduce((sum, g) => ({ requests: sum.requests + g.requests, unsettled: sum.unsettled + g.unsettled,
    usageUnknown: sum.usageUnknown + g.usage_unknown, costUnknown: sum.costUnknown + g.cost_unknown,
    knownCost: sum.knownCost + (g.known_cost_micros ?? 0) }), { requests: 0, unsettled: 0, usageUnknown: 0, costUnknown: 0, knownCost: 0 });
}

/** Older servers omit outcome coverage; absence must not turn into zero. */
export function usageCoverage(groups: UsageGroup[]) {
  const sum = (field: "failed" | "usage_unknown_failed" | "unpriced_measured") =>
    groups.some(g => g[field] === undefined) ? null : groups.reduce((n, g) => n + (g[field] ?? 0), 0);
  return { measured: groups.reduce((n, g) => n + g.requests - g.usage_unknown, 0),
    failed: sum("failed"), missingFailed: sum("usage_unknown_failed"), unpricedMeasured: sum("unpriced_measured") };
}

export type ProgressState = "pending" | "in_progress" | "done" | "blocked" | "dropped";
export interface ProgressTask { id: string; text: string; state: ProgressState; reason?: string | null; detail?: string | null }
export interface ProgressPhase { id: string; title: string; tasks: ProgressTask[] }
/** `added`: tasks the thread's first list did not have, as the server counted them. */
export interface ThreadProgress { seq: number; at: number; phases: ProgressPhase[]; added: string[] }
const states = ["pending", "in_progress", "done", "blocked", "dropped"];
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);
const text = (v: unknown, max: number): v is string => typeof v === "string" && !!v.trim() && v.length <= max;
const count = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;

export function progressFrom(events: ThreadEvent[]): { progress: ThreadProgress | null; error: string | null } {
  const e = [...events].reverse().find(e => e.kind === "todo.updated");
  if (!e) return { progress: null, error: null };
  const phases = e.payload.phases;
  const ids = new Set<string>();
  let tasks = 0, active = 0;
  const id = (value: unknown) => { if (!text(value, 80) || ids.has(value)) return false; ids.add(value); return true; };
  const taskIds = new Set<string>();
  // Text stays readable up to 500: lists journaled before the 80-character limit still replay.
  const valid = e.payload.source === "agent_report" && Array.isArray(phases) && phases.length > 0 && phases.length <= 12 && phases.every(p =>
    record(p) && id(p.id) && text(p.title, 200) && Array.isArray(p.tasks) && p.tasks.length > 0 && p.tasks.every(t => {
      tasks++; if (record(t) && t.state === "in_progress") active++;
      if (record(t) && typeof t.id === "string") taskIds.add(t.id);
      return record(t) && id(t.id) && text(t.text, 500) && typeof t.state === "string" && states.includes(t.state)
        && (t.reason == null || text(t.reason, 2000)) && (t.detail == null || text(t.detail, 2000))
        && (t.state !== "blocked" && t.state !== "dropped" || text(t.reason, 2000));
    }));
  // Lists journaled before the count existed carry none: nothing is reported added.
  const added = e.payload.added ?? [];
  const addedValid = Array.isArray(added) && added.every(a => typeof a === "string" && taskIds.has(a));
  if (!valid || !addedValid || tasks > 100 || active > 1) return { progress: null, error: "Task progress could not be read. Reload to replay the journal; no completion is inferred." };
  return { progress: { seq: e.seq, at: e.at_unix, phases: phases as ProgressPhase[], added: added as string[] }, error: null };
}

export interface RequestContext {
  model_call: number; model: string; capacity: number | null; input_estimate: number; output_reserve: number | null;
  source: string; categories: { system: number; tools: number; memory: number; messages: number; skills: null };
  compaction_threshold: number | null; compaction_policy: string; input_includes_cache: boolean;
}
export function contextFrom(events: ThreadEvent[]) {
  const e = [...events].reverse().find(e => e.kind === "context.request");
  if (!e) return { context: null, at: null, measured: null, error: null };
  const p = e.payload, c = p.categories;
  if (!count(p.model_call) || !text(p.model, 200) || !count(p.input_estimate) || !(p.capacity === null || count(p.capacity) && p.capacity > 0)
      || !(p.output_reserve === null || count(p.output_reserve)) || !text(p.source, 1000) || !text(p.compaction_policy, 1000)
      || typeof p.input_includes_cache !== "boolean" || !record(c) || ![c.system,c.tools,c.memory,c.messages].every(count)) {
    return { context: null, at: e.at_unix, measured: null, error: "Context measurements could not be read. No occupancy is inferred." };
  }
  const reply = events.find(r => r.kind === "assistant.message" && r.payload.model_call === p.model_call);
  const usage = reply?.payload.usage;
  let measured: number | null = null;
  if (record(usage) && count(usage.input_tokens)) {
    if (p.input_includes_cache) measured = usage.input_tokens;
    else if (count(usage.cache_read_tokens) && count(usage.cache_write_tokens)) measured = usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens;
  }
  return { context: p as unknown as RequestContext, at: e.at_unix, measured, error: null };
}
