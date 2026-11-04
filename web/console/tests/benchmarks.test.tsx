import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, expect, it, vi } from "vitest";
import { BenchmarksPage } from "../src/pages/Benchmarks";

const snapshot = {
  window_days: 7,
  tools: [
    { tool: "bash", calls: 5, ok: 5, failed: 0, uncertain: 0, denied: 0, pending: 0, approved: 0, p50_ms: 30, p95_ms: 48 },
    { tool: "edit_file", calls: 2, ok: 1, failed: 1, uncertain: 0, denied: 0, pending: 0, approved: 2, p50_ms: 1200, p95_ms: 1900 },
  ],
  models: [
    { model: "alpha", calls: 2, ok: 2, errors: 0, input_tokens: 20, output_tokens: 10, cache_read_tokens: 0, cache_write_tokens: 0, cost_micros: 200, p50_ms: 1500, p95_ms: 1950 },
  ],
  tool_totals: { calls: 7, denied: 0, approved: 2, pending: 0, p50_ms: 30, p95_ms: 1900 },
  model_totals: { calls: 2, cost_micros: 200, p50_ms: 1500, p95_ms: 1950 },
};

function show(body = snapshot, status = 200, entry = "/benchmarks?team=acme&days=7") {
  vi.stubGlobal("fetch", async (input: string) => {
    if (input === "/api/v1/me") {
      return Response.json({
        user: { id: "u1", email: null, display_name: null, instance_admin: false, issuer: "https://idp.test" },
        teams: [{ slug: "acme", name: "Acme", role: "member" }],
        login: null,
      });
    }
    return Response.json(status === 200 ? body : { error: "Benchmarks unavailable" }, { status });
  });
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={[entry]}>
        <BenchmarksPage />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("shows tool and model latency, outcomes and approvals", async () => {
  show();
  const summary = await screen.findByRole("group", { name: "Benchmark summary" });
  expect(within(summary).getByText("7")).toBeTruthy();
  expect(within(summary).getByText(/30 ms median/)).toBeTruthy();

  const tools = within(screen.getByRole("region", { name: "Tool benchmarks" }));
  expect(tools.getByText("bash")).toBeTruthy();
  expect(tools.getByText("30 ms")).toBeTruthy();
  expect(tools.getByText("48 ms")).toBeTruthy();
  expect(tools.getByText("edit_file")).toBeTruthy();
  expect(tools.getByText("1.2 s")).toBeTruthy();

  const models = within(screen.getByRole("region", { name: "Model benchmarks" }));
  expect(models.getByText("alpha")).toBeTruthy();
  expect(models.getByText("1.5 s")).toBeTruthy();
  expect(models.getByText("$0.0002")).toBeTruthy();
});

it("says so when the window has no calls", async () => {
  show({ ...snapshot, tools: [], models: [], tool_totals: { ...snapshot.tool_totals, calls: 0 }, model_totals: { ...snapshot.model_totals, calls: 0, cost_micros: 0 } });
  expect(await screen.findByText("No tool calls in this window.")).toBeTruthy();
  expect(screen.getByText("No model calls in this window.")).toBeTruthy();
});

it("does not present totals after a refusal", async () => {
  show(snapshot, 403);
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByRole("group", { name: "Benchmark summary" })).toBeNull();
});
