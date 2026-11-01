import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import userEvent from "@testing-library/user-event";
import { ContextUsage, ThreadProgress } from "../src/components/ThreadTelemetry";
import type { ThreadEvent } from "../src/types";

// Focused rendering fixtures supplement (and do not replace) the real-stack
// producer/journal/browser flow in e2e/telemetry.spec.ts.
afterEach(cleanup);
const event = (seq: number, kind: string, payload: Record<string, unknown>): ThreadEvent => ({
  seq, kind, payload, at_unix: 10 + seq, actor_kind: "system", actor_user: null,
});
const request = event(1, "context.request", {
  model_call: 7, model: "chat", capacity: null, input_estimate: 100, output_reserve: null,
  input_includes_cache: true, source: "Estimated request bytes", categories: { system: 10, tools: 20, memory: 30, messages: 40, skills: null },
  compaction_threshold: null, compaction_policy: "Between turns",
});

it("shows an unknown capacity and disconnected estimate without an occupancy meter", async () => {
  render(<ContextUsage events={[request]} connected={false} threadState="running" />);
  await userEvent.click(screen.getByText("Context · 100 estimated"));
  expect(screen.queryByRole("meter", { hidden: true })).toBeNull();
  expect(screen.getByText("Unknown until capacity and reserve are reported")).toBeTruthy();
  expect(screen.getByText("Disconnected; this measurement may be stale.")).toBeTruthy();
});

it("reports failed compaction with its error and no claimed reduction", async () => {
  render(<ContextUsage events={[request, event(2, "context.compaction", {
    state: "failed", source_bytes: 3000, error: "Summary provider unavailable",
  })]} connected={true} threadState="idle" />);
  await userEvent.click(screen.getByText("Context · 100 estimated"));
  const compaction = screen.getByRole("region", { name: "Memory compaction" });
  expect(within(compaction).getByText("Memory compaction · failed")).toBeTruthy();
  expect(within(compaction).getByText("Summary provider unavailable")).toBeTruthy();
  expect(within(compaction).getByText(/No token reduction is inferred/)).toBeTruthy();
  expect(within(compaction).queryByText(/Stored summary/)).toBeNull();
});

it("identifies a stored fallback as unsuccessful and an interrupted attempt as uncommitted", async () => {
  const view = render(<ContextUsage events={[event(1, "context.compaction", {
    state: "fallback", source_bytes: 3000, summary_bytes: 100,
  })]} connected={true} threadState="idle" />);
  await userEvent.click(screen.getByText("Context · not reported"));
  expect(screen.getByText(/this is not a successful model summary/)).toBeTruthy();
  view.rerender(<ContextUsage events={[event(2, "context.compaction", { state: "started", source_bytes: 3000 })]} connected={true} threadState="idle" />);
  expect(screen.getByText("No committed outcome recorded for this compaction attempt.")).toBeTruthy();
  expect(screen.queryByText(/Stored summary/)).toBeNull();
});

it("retains stale reported progress and refuses a verified completion claim", () => {
  const progress = (state: string) => event(1, "todo.updated", { source: "agent_report", phases: [
    { id: "proof", title: "Release proof", tasks: [{ id: "gate", text: "Run account-cutover smoke", state }] },
  ] });
  const view = render(<ThreadProgress events={[progress("done")]} connected={false} error={null} />);
  expect(screen.getByText("Tasks · 1/1 reported done")).toBeTruthy();
  expect(screen.getByText(/Agent-reported progress, not verified completion/)).toBeTruthy();
  expect(screen.getByRole("status").textContent).toContain("Progress may be stale");
  view.rerender(<ThreadProgress events={[progress("verified")]} connected={true} error={null} />);
  expect(screen.getByRole("alert").textContent).toContain("no completion is inferred");
  expect(screen.queryByText(/reported done/)).toBeNull();
});

it("counts only work left to do, names dropped and added tasks, and folds details and finished phases", async () => {
  const user = userEvent.setup();
  render(<ThreadProgress events={[event(1, "todo.updated", { source: "agent_report", added: ["new"], phases: [
    { id: "fix", title: "Fix", tasks: [{ id: "lease", text: "Fix the lease check", state: "done", reason: null }] },
    { id: "verify", title: "Verify", tasks: [
      { id: "old", text: "Rerun the old smoke", state: "dropped", reason: "Replaced by the new smoke" },
      { id: "new", text: "Run the new smoke", state: "in_progress", reason: null, detail: "scripts/smoke-slice2.sh on fcnest" },
    ] },
  ] })]} connected={true} error={null} />);
  expect(screen.getByText("Tasks · 1/2 reported done · 1 added · 1 dropped")).toBeTruthy();
  const bar = screen.getByRole("progressbar", { name: "Agent-reported tasks done" }) as HTMLProgressElement;
  expect(bar.value).toBe(1);
  expect(bar.max).toBe(2);
  expect(screen.getByText("50% of tasks")).toBeTruthy();
  const fix = screen.getByRole("region", { name: "Fix" });
  expect(fix.querySelector("details")?.open, "a finished phase folds").toBe(false);
  const verify = screen.getByRole("region", { name: "Verify" });
  expect(verify.querySelector("details")?.open, "a phase with work left stays open").toBe(true);
  expect(within(verify).getByText("0/1"), "a dropped task is not work left to do").toBeTruthy();
  expect(within(verify).getByText("Dropped")).toBeTruthy();
  expect(within(verify).getByText("Replaced by the new smoke")).toBeTruthy();
  expect(within(verify).getByText("Added")).toBeTruthy();
  for (const row of within(verify).getAllByRole("listitem")) {
    expect(row.querySelector('[aria-hidden="true"] svg'), "the state's mark is decoration; its word is read").toBeTruthy();
  }
  const detail = within(verify).getByText("scripts/smoke-slice2.sh on fcnest").closest("details");
  expect(detail?.open, "a task's detail starts folded").toBe(false);
  await user.click(within(verify).getByText("Run the new smoke"));
  expect(detail?.open).toBe(true);
});

it("lets a keyboard user focus and scroll the context disclosure", async () => {
  const user = userEvent.setup();
  render(<ContextUsage events={[request]} connected={true} threadState="idle" />);
  await user.click(screen.getByText("Context · 100 estimated"));
  const details = screen.getByRole("region", { name: "Request context details" });
  await user.tab();
  expect(document.activeElement).toBe(details);
});

it("does not claim a percentage when every reported task was dropped", () => {
  render(<ThreadProgress events={[event(1, "todo.updated", { source: "agent_report", phases: [
    { id: "phase", title: "Plan", tasks: [{ id: "task", text: "Old task", state: "dropped", reason: "No longer needed" }] },
  ] })]} connected={true} error={null} />);
  expect(screen.getByText("Tasks · 0/0 reported done · 1 dropped")).toBeTruthy();
  expect(screen.queryByRole("progressbar")).toBeNull();
});
