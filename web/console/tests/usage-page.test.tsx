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
function show(body: UsageSnapshot, status = 200, pending?: Promise<Response>, entry = "/", role = "owner") {
  vi.stubGlobal("fetch", async (input: string) => {
    if (input === "/api/v1/me") return Response.json({ user: { id: "u1", email: null, display_name: null, instance_admin: false, issuer: "https://idp.test" }, teams: body.team ? [{ slug: body.team, name: "Acme", role }] : [], login: null });
    if (pending) return pending;
    return Response.json(status === 200 ? body : { error: "Usage unavailable" }, { status });
  });
  return render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
    <MemoryRouter initialEntries={[entry]}><UsagePage /></MemoryRouter></QueryClientProvider>);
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
  expect(within(summary).getByText("Not priced")).toBeTruthy();
  expect(within(summary).queryByText("$0.00")).toBeNull();
  expect(screen.getByRole("img", { name: "Recorded requests: 3 across 1 day, UTC" })).toBeTruthy();
  expect(screen.getByText(/3 attempts have no verified cost/)).toBeTruthy();
  expect(screen.getByText(/no complete token report/)).toBeTruthy();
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

it("distinguishes failed attempts from measured calls and explains unpriced costs", async () => {
  const body = { ...snapshot, team: "acme", scope: "team" as const, groups: [{
    day: "2026-10-24", model: "chat", purpose: "turn", requests: 7, unsettled: 0,
    failed: 2, usage_unknown_failed: 2, unpriced_measured: 5,
    usage_unknown: 2, cost_unknown: 7, input_tokens: 120, output_tokens: 20,
    cache_read_tokens: 0, cache_write_tokens: null, known_cost_micros: null,
  }], calls: [{ id: 1, thread: "t1", model: "chat", purpose: "turn", outcome: "error",
    input_tokens: null, output_tokens: null, cache_read_tokens: null, cache_write_tokens: null,
    cost_micros: null, started_at_unix: 1792886300, failure_reason: "plan_limit" as const }] };
  show(body, 200, undefined, "/usage?team=acme&scope=team");
  const summary = await screen.findByRole("group", { name: "Usage summary" });
  expect(within(summary).getByText("Not priced")).toBeTruthy();
  expect(within(summary).queryByText("$0.00")).toBeNull();
  expect(within(summary).getByText("5 / 7")).toBeTruthy();
  expect(within(summary).getByText("Failed attempts")).toBeTruthy();
  expect(screen.getByText(/2 failed attempts did not report token counts/)).toBeTruthy();
  expect(screen.getByText(/5 measured calls have no recorded price/)).toBeTruthy();
  expect(screen.queryByText(/7 calls have no recorded price/)).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Review failed attempts" }));
  expect(screen.getByText("Provider plan usage limit reached")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Manage ChatGPT usage" }).getAttribute("href")).toBe("https://chatgpt.com/settings/usage");
});
it("offers whole-team scope plainly to an owner without a native popup", async () => {
  show({ ...snapshot, team: "acme", scope: "team" }, 200, undefined, "/usage?team=acme&scope=team");
  await screen.findByRole("group", { name: "Usage summary" });
  expect(screen.getByRole("radiogroup", { name: "Scope" })).toBeTruthy();
  expect(screen.getByRole("radio", { name: "Whole team", checked: true }).hasAttribute("disabled")).toBe(false);
  expect(screen.queryByRole("combobox", { name: /Scope/ })).toBeNull();
  expect(screen.queryByText(/admins only/)).toBeNull();
  await userEvent.click(screen.getByRole("radio", { name: "My calls" }));
  expect(screen.getByRole("radio", { name: "My calls", checked: true })).toBeTruthy();
  await userEvent.keyboard("{ArrowRight}");
  expect(screen.getByRole("radio", { name: "Whole team", checked: true })).toBeTruthy();
});
it("keeps whole-team scope unavailable to members and explains the permission", async () => {
  show({ ...snapshot, team: "acme" }, 200, undefined, "/usage?team=acme", "member");
  await screen.findByRole("group", { name: "Usage summary" });
  expect(screen.getByRole("radio", { name: "Whole team" }).hasAttribute("disabled")).toBe(true);
  expect(screen.getByText("Whole-team usage requires a team admin or owner.")).toBeTruthy();
});
