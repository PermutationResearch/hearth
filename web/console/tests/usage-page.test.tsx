import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, expect, it, vi } from "vitest";
import { UsagePage } from "../src/pages/UsagePage";
import type { UsageSnapshot } from "../src/telemetry";

const snapshot: UsageSnapshot = { scope: "me", team: null, since_unix: 1790294400, as_of_unix: 1792886400,
  groups: [], calls: [], next_before: null, budgets: [], budgets_truncated: false, quota: null, team_budget: null,
  cost_basis: "Configured ledger pricing; unknown costs are excluded." };
function show(body: UsageSnapshot, status = 200, pending?: Promise<Response>) {
  vi.stubGlobal("fetch", async (input: string) => {
    if (input === "/api/v1/me") return Response.json({ user: { id: "u1" }, teams: [] });
    if (pending) return pending;
    return Response.json(status === 200 ? body : { error: "Usage unavailable" }, { status });
  });
  return render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
    <MemoryRouter><UsagePage /></MemoryRouter></QueryClientProvider>);
}
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });
it("gives an empty account a useful next step without inventing a trend", async () => {
  show(snapshot);
  expect(await screen.findByRole("heading", { name: "No activity in this period" })).toBeTruthy();
  expect(within(screen.getByRole("region", { name: "Activity" })).getByRole("link", { name: "Open workspace" }).getAttribute("href")).toBe("/");
  expect(screen.queryByRole("img", { name: /Recorded requests/ })).toBeNull();
  await userEvent.click(screen.getByText("How usage is counted"));
  expect(screen.getByText(snapshot.cost_basis)).toBeTruthy();
});
it("shows recorded activity and preserves unknown cost separately from zero", async () => {
  show({ ...snapshot, groups: [{ day: "2026-10-24", model: "chat", purpose: "turn", requests: 3, unsettled: 1,
    usage_unknown: 1, cost_unknown: 3, input_tokens: 120, output_tokens: null, cache_read_tokens: null, cache_write_tokens: null, known_cost_micros: null }] });
  const summary = await screen.findByRole("group", { name: "Usage summary" });
  expect(within(summary).getByText("Unknown")).toBeTruthy();
  expect(within(summary).queryByText("$0.00")).toBeNull();
  expect(screen.getByRole("img", { name: "Recorded requests: 3 across 1 day, UTC" })).toBeTruthy();
  expect(screen.getByText(/3 calls have no recorded price/)).toBeTruthy();
  expect(screen.getByText(/incomplete token measurements/)).toBeTruthy();
});
it("does not display zero totals while loading or after refusal", async () => {
  let release!: (response: Response) => void;
  const gate = new Promise<Response>(resolve => { release = resolve; });
  const pending = show(snapshot, 200, gate);
  try {
    expect(await screen.findByRole("status", { name: "Loading usage" })).toBeTruthy();
    expect(screen.queryByRole("group", { name: "Usage summary" })).toBeNull();
  } finally { release(Response.json(snapshot)); }
  await screen.findByRole("group", { name: "Usage summary" });
  pending.unmount();
  show(snapshot, 403);
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByRole("group", { name: "Usage summary" })).toBeNull();
});
