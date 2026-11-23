import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { EgressApprovals } from "../src/pages/EgressApprovals";
import type { EgressAllowOverview } from "../src/types";

const overview: EgressAllowOverview = {
  pending: [
    {
      id: "r1",
      name: "api.example.com",
      host: "h1",
      team: "acme",
      machine: "dev",
      requested_by: "alice@example.test",
      requested_at_unix: Date.now() / 1000 - 60,
    },
  ],
  allowed: [
    {
      host_id: "h-1",
      host: "h1",
      name: "done.example.com",
      approved_by: "root@example.test",
      approved_at_unix: Date.now() / 1000 - 60,
    },
  ],
};

let sent: { method: string; url: string; body: unknown }[] = [];

function show(data: EgressAllowOverview, applied = true) {
  sent = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url === "/api/v1/csrf") return new Response(JSON.stringify({ csrf: "t" }));
    const method = init?.method ?? "GET";
    if (method === "GET") return new Response(JSON.stringify(data));
    sent.push({ method, url, body: init?.body ? JSON.parse(String(init.body)) : null });
    return new Response(JSON.stringify({ state: "allowed", applied }));
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <EgressApprovals />
    </QueryClientProvider>,
  );
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("EgressApprovals", () => {
  it("sends the operator's yes and no for the question they clicked", async () => {
    show(overview);
    await userEvent.click(await screen.findByRole("button", { name: "Allow api.example.com on h1" }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]).toEqual({ method: "POST", url: "/api/v1/egress/allow-requests/r1", body: { allow: true } });
    await waitFor(() => expect((screen.getByRole("button", { name: "Refuse api.example.com" }) as HTMLButtonElement).disabled).toBe(false));
    await userEvent.click(screen.getByRole("button", { name: "Refuse api.example.com" }));
    await waitFor(() => expect(sent).toHaveLength(2));
    expect(sent[1].body).toEqual({ allow: false });
  });

  it("removes an allowed name from its host", async () => {
    show(overview);
    await userEvent.click(await screen.findByRole("button", { name: "Remove done.example.com from h1" }));
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0].method).toBe("DELETE");
    expect(sent[0].url).toBe("/api/v1/egress/hosts/h-1/allowed/done.example.com");
  });

  it("says so when the host does not have the new list yet", async () => {
    show(overview, false);
    await userEvent.click(await screen.findByRole("button", { name: "Allow api.example.com on h1" }));
    expect((await screen.findByRole("status")).textContent).toContain("does not have the new list yet");
  });

  it("adds nothing to the page when there is nothing to decide", async () => {
    const { container } = show({ pending: [], allowed: [] });
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(container.textContent).toBe("");
  });
});
