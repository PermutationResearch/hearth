import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DurableState } from "../src/pages/DurableState";
import type { DurableState as State } from "../src/types";

const state: State = {
  references: [
    {
      id: "r1",
      kind: "artifact",
      path: "/home/alice/model.bin",
      label: "trained model",
      owner: "alice@example.test",
      thread: null,
      observed: "file",
      size_bytes: 1234,
      sha256: "a".repeat(64),
      checked_at_unix: 1,
      created_at_unix: 1,
    },
    {
      id: "r2",
      kind: "directory",
      path: "/home/bob/data",
      label: null,
      owner: "bob@example.test",
      thread: null,
      observed: null,
      size_bytes: null,
      sha256: null,
      checked_at_unix: null,
      created_at_unix: 1,
    },
  ],
  worktrees: [
    {
      kind: "worktree",
      worktree: 7,
      path: "/srv/repo-agent",
      repo: "/srv/repo",
      branch: "hearth/agent-1",
      thread: "t1",
      owner: "alice@example.test",
      created_at_unix: 1,
    },
  ],
};

let requests: { method: string; url: string }[] = [];

function show(me: string) {
  requests = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const method = init?.method ?? "GET";
    requests.push({ method, url });
    if (url === "/api/v1/csrf") return new Response(JSON.stringify({ csrf: "t" }));
    if (url === "/api/v1/teams/acme/machines/dev/durable") return new Response(JSON.stringify(state));
    if (url.endsWith("/check")) return new Response(JSON.stringify(state.references[0]));
    return new Response(null, { status: 204 });
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <DurableState team="acme" name="dev" me={me} />
    </QueryClientProvider>,
  );
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("durable state", () => {
  it("lists references and worktrees, and what the last check saw", async () => {
    show("bob@example.test");
    await screen.findByText("/home/alice/model.bin");
    const fileSummary = `File · ${(1234).toLocaleString()} bytes · sha256 aaaaaaaaaaaa…`.replace(/\s+/g, " ");
    expect(screen.getByText(fileSummary, { exact: false })).toBeTruthy();
    expect(screen.getByText(/Not checked yet/)).toBeTruthy();
    expect(screen.getByText("/srv/repo-agent")).toBeTruthy();
  });

  it("offers check and forget only on the viewer's own references", async () => {
    show("alice@example.test");
    await screen.findByText("/home/alice/model.bin");
    const checks = screen.getAllByRole("button", { name: "Check" });
    expect(checks).toHaveLength(1);
    await userEvent.click(checks[0]);
    await waitFor(() =>
      expect(requests).toContainEqual({ method: "POST", url: "/api/v1/teams/acme/machines/dev/durable/r1/check" }),
    );
    await userEvent.click(screen.getByRole("button", { name: "Forget" }));
    await waitFor(() =>
      expect(requests).toContainEqual({ method: "DELETE", url: "/api/v1/teams/acme/machines/dev/durable/r1" }),
    );
  });
});
