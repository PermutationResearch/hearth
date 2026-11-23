import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DecidePage } from "../src/pages/DecidePage";

const decision = {
  thread: "t-1",
  thread_title: "Fix the build",
  machine: "dev",
  team: "acme",
  requested_by: "alice@example.org",
  tool: "shell",
  arguments: { command: "rm -rf build" },
  arguments_sha256: "abc123",
};

function show(fetcher: typeof fetch) {
  vi.stubGlobal("fetch", fetcher);
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter initialEntries={["/decide/tok"]}>
        <Routes>
          <Route path="/decide/:token" element={<DecidePage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const reply = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

describe("the decision page", () => {
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });

  it("shows what it would decide and approves only on the button", async () => {
    const calls: string[] = [];
    show((async (input: string, init: RequestInit) => {
      calls.push(`${init.method ?? "GET"} ${input}`);
      if (input === "/api/v1/csrf") return reply({ csrf: "c" });
      if (init.method === "POST") return reply({ thread: "t-1" });
      return reply(decision);
    }) as unknown as typeof fetch);
    expect(await screen.findByText("shell")).toBeTruthy();
    expect(screen.getByText("abc123")).toBeTruthy();
    expect(screen.getByText(/rm -rf build/)).toBeTruthy();
    expect(calls.filter((c) => c.startsWith("POST"))).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(screen.getByRole("status").textContent).toMatch(/Approved/));
    expect(calls).toContain("POST /api/v1/decision-links/tok/approve");
  });

  it("says when the link is gone and offers nothing to approve", async () => {
    show((async () => reply({ error: "this link was already used or has expired" }, 404)) as unknown as typeof fetch);
    expect(await screen.findByText(/already used or has expired/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
  });
});
