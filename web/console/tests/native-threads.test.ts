import { describe, expect, it } from "vitest";
import { timeline } from "../src/threads";
import type { ThreadEvent } from "../src/types";

const scope = { session: "s1", run: "r1", epoch: 1 };
const event = (seq: number, kind: string, payload: Record<string, unknown>): ThreadEvent => ({
  seq, at_unix: seq, actor_kind: "system", actor_user: null, kind, payload,
});
const start = (seq = 1, value = scope) => event(seq, "provider.session.started", { scope: value });
const tool = (seq: number, status: string, id = `e${seq}`, value = scope) => event(seq, "provider.tool.update", {
  call_id: "native-call", title: "Check workspace", reported_status: status, verification: "not_verified",
  provider_event: { id, ...value },
});
const request = (seq: number) => event(seq, "provider.permission.requested", {
  ...scope, permission_id: "permission-1", request_id: 9, call_id: "native-call", title: "Write report",
  tool_kind: "write", tool_input: { path: "/home/alice/report", content: "exact\n" },
  options: [{ option_id: "allow", name: "Allow once", kind: "allow_once" }],
  deadline_unix: 1_900_000_000, verification: "not_verified",
});

describe("native lifecycle projection", () => {
  it("keeps reported native tool state distinct from builtin execution and verification", () => {
    expect(timeline([start(), tool(2, "running"), tool(3, "completed")])).toEqual([
      expect.objectContaining({ kind: "native-tool", title: "Check workspace", status: "completed", verified: false }),
    ]);
  });

  it("shows a native attempt end as a candidate awaiting Hearth verification", () => {
    const items = timeline([start(), event(2, "provider.attempt.ended", {
      reason: "end_turn", reported: true, provider_event: { id: "end-1", ...scope },
    })]);
    expect(items).toEqual([expect.objectContaining({ kind: "native-status", phase: "attempt-ended", reason: "end_turn" })]);
    expect(items.some(item => item.kind === "end")).toBe(false);
  });

  it("deduplicates replayed native observations and never regresses terminal reported tools", () => {
    expect(timeline([start(), tool(2, "completed", "stable"), tool(3, "completed", "stable"), tool(4, "running")])).toEqual([
      expect.objectContaining({ kind: "native-tool", seq: 2, status: "completed" }),
    ]);
  });

  it("fences old sessions and lower epoch starts without losing their completed history", () => {
    const next = { session: "s2", run: "r2", epoch: 2 };
    expect(timeline([start(), tool(2, "completed"), start(3, next), tool(4, "running", "new", next),
      start(5), tool(6, "failed", "stale")])).toEqual([
      expect.objectContaining({ kind: "native-tool", status: "completed", scope }),
      expect.objectContaining({ kind: "native-tool", status: "running", scope: next }),
    ]);
  });

  it("keeps recorded permission decisions and delivery intent separate from execution", () => {
    const ids = { ...scope, permission_id: "permission-1", call_id: "native-call" };
    expect(timeline([start(), request(2), request(3),
      event(4, "provider.permission.decided", { ...ids, decision: "allow", option_id: "allow", decided_by: "person" }),
      event(5, "provider.permission.delivery_intended", { ...ids, decision: "allow", option_id: "allow" }),
    ])).toEqual([expect.objectContaining({ kind: "native-permission", permission: "permission-1", status: "delivery-intended", verified: false })]);
  });

  it("shows interrupted cleanup uncertainty and later root-verified stop distinctly", () => {
    expect(timeline([start(), event(2, "provider.session.interrupted", { ...scope, reason: "connection lost", cleanup: "uncertain" }),
      event(3, "provider.session.stopped", { ...scope, cleanup: "verified", receipt_digest: "safe", boot_id: "boot" }),
    ])).toEqual([
      expect.objectContaining({ kind: "native-status", phase: "interrupted", reason: "connection lost" }),
      expect.objectContaining({ kind: "native-status", phase: "stopped" }),
    ]);
  });

  it("does not let late native events replace a completed Hearth terminal outcome", () => {
    const items = timeline([start(), tool(2, "completed"), event(3, "turn.completed", {}),
      tool(4, "running"), request(5), event(6, "provider.attempt.ended", { reason: "failed", reported: true, provider_event: { id: "late", ...scope } }),
    ]);
    expect(items).toEqual([
      expect.objectContaining({ kind: "native-tool", status: "completed" }),
      expect.objectContaining({ kind: "end", outcome: "completed" }),
    ]);
  });
});
