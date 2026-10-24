import { describe, expect, it } from "vitest";
import { addEvent, emptyLive } from "../src/threads";
import { contextFrom, progressFrom, usageTotals } from "../src/telemetry";
import type { ThreadEvent } from "../src/types";

const event = (seq: number, kind: string, payload: Record<string, unknown>): ThreadEvent => ({ seq, kind, payload, at_unix: 10 + seq, actor_kind: "system", actor_user: null });

describe("thread telemetry", () => {
  it("replays progress once, preserves blockers, and rejects verified claims", () => {
    const p = event(2, "todo.updated", { source: "agent_report", phases: [{ id: "phase", title: "Proof", tasks: [{ id: "guest", text: "Run guest proof", state: "blocked", reason: "VM unavailable" }] }] });
    let live = addEvent(emptyLive, p);
    live = addEvent(live, p);
    expect(progressFrom(live.events).progress?.phases[0].tasks).toEqual([{ id: "guest", text: "Run guest proof", state: "blocked", reason: "VM unavailable" }]);
    const forged = event(3, "todo.updated", { source: "agent_report", phases: [{ id: "phase", title: "Proof", tasks: [{ id: "guest", text: "Run guest proof", state: "verified" }] }] });
    const result = progressFrom(addEvent(live, forged).events);
    expect(result.progress).toBeNull();
    expect(result.error).toMatch(/no completion is inferred/i);
  });
  it("reads dropped tasks with their reason, task details, and tasks added after the first list", () => {
    const tasks = [
      { id: "fix", text: "Fix the lease check", state: "done", reason: null },
      { id: "old", text: "Rerun the old smoke", state: "dropped", reason: "Replaced by the new smoke" },
      { id: "new", text: "Run the new smoke", state: "pending", reason: null, detail: "scripts/smoke-slice2.sh on fcnest" },
    ];
    const payload = { source: "agent_report", phases: [{ id: "verify", title: "Verify", tasks }], added: ["new"] };
    const read = progressFrom([event(2, "todo.updated", payload)]).progress;
    expect(read?.added).toEqual(["new"]);
    expect(read?.phases[0].tasks).toEqual(tasks);
    // Events journaled before the count existed carry no list: nothing was added.
    const older: Record<string, unknown> = { ...payload };
    delete older.added;
    expect(progressFrom([event(2, "todo.updated", older)]).progress?.added).toEqual([]);
    const unexplained = tasks.map(t => t.id === "old" ? { ...t, reason: null } : t);
    expect(progressFrom([event(3, "todo.updated", { ...payload, phases: [{ id: "verify", title: "Verify", tasks: unexplained }] })]).progress).toBeNull();
    expect(progressFrom([event(3, "todo.updated", { ...payload, added: ["missing"] })]).progress).toBeNull();
  });
  it("correlates the active request, counts cache once, and keeps unknown capacity unknown", () => {
    const ctx = event(1, "context.request", { model_call: 7, model: "chat", capacity: null, input_estimate: 100, output_reserve: null, input_includes_cache: true,
      source: "Estimated bytes / 4", categories: { system: 10, tools: 20, memory: 30, messages: 40, skills: null }, compaction_threshold: null, compaction_policy: "Between turns" });
    const reply = event(2, "assistant.message", { model_call: 7, usage: { input_tokens: 80, output_tokens: 30, cache_read_tokens: 60, cache_write_tokens: 0 } });
    const unrelated = event(3, "assistant.message", { model_call: 6, usage: { input_tokens: 9000 } });
    expect(contextFrom([ctx, reply, unrelated]).measured).toBe(80);
    expect(contextFrom([ctx, reply]).context?.capacity).toBeNull();
    const anthropic = { ...ctx, payload: { ...ctx.payload, input_includes_cache: false } };
    expect(contextFrom([anthropic, reply]).measured).toBe(140);
    expect(contextFrom([ctx]).measured).toBeNull();
  });
  it("keeps unknown cost and unsettled calls apart from the known subtotal", () => {
    const totals = usageTotals([{ day: "2026-10-18", model: "chat", purpose: "turn", requests: 3, unsettled: 1, usage_unknown: 1, cost_unknown: 2,
      input_tokens: 100, output_tokens: 20, cache_read_tokens: null, cache_write_tokens: null, known_cost_micros: 42 }]);
    expect(totals).toEqual({ requests: 3, unsettled: 1, usageUnknown: 1, costUnknown: 2, knownCost: 42 });
  });
});
