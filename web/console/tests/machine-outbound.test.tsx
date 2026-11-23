import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MachineOutbound } from "../src/pages/MachineOutbound";
import type { Machine, OutboundRequest } from "../src/types";

const row = (host: string, denied: string | null, kind: OutboundRequest["kind"] = "request"): OutboundRequest => ({
  at_unix: Date.now() / 1000 - 60,
  kind,
  method: kind === "dns" ? "udp" : "CONNECT",
  host,
  port: kind === "dns" ? 53 : 443,
  status: denied ? 403 : 200,
  bytes_up: 1024,
  bytes_down: 2048,
  ms: 3,
  denied,
});

const machine = { name: "dev" } as Machine;

let posted: { url: string; body: unknown }[] = [];

function show(
  refused: OutboundRequest[],
  all: OutboundRequest[],
  allow_states: Record<string, string> = {},
) {
  posted = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url === "/api/v1/csrf") return new Response(JSON.stringify({ csrf: "t" }));
    if (init?.method === "POST") {
      posted.push({ url, body: JSON.parse(String(init.body)) });
      return new Response("{}", { status: 201 });
    }
    if (url === "/api/v1/teams/acme/machines/dev/egress")
      return new Response(JSON.stringify({ requests: refused, allow_states }));
    if (url === "/api/v1/teams/acme/machines/dev/egress?all=true")
      return new Response(JSON.stringify({ requests: all, allow_states }));
    return new Response("{}", { status: 404 });
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MachineOutbound team="acme" m={machine} />
    </QueryClientProvider>,
  );
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("MachineOutbound", () => {
  it("shows refusals by default, in words", async () => {
    const refused = [row("example.com", "allowlist")];
    show(refused, [row("crates.io", null), ...refused]);
    const table = await screen.findByRole("table");
    expect(within(table).getByText("example.com")).toBeTruthy();
    expect(within(table).getByText("Not on the allowlist")).toBeTruthy();
    expect(within(table).queryByText("crates.io")).toBeNull();
  });

  it("shows everything when asked, lookups included", async () => {
    const refused = [row("example.com", "allowlist")];
    show(refused, [row("crates.io", null), row("pypi.org", null, "dns"), ...refused]);
    await userEvent.click(await screen.findByRole("checkbox"));
    const table = await screen.findByRole("table");
    await waitFor(() => expect(within(table).getByText("crates.io")).toBeTruthy());
    expect(within(table).getByText("pypi.org")).toBeTruthy();
    expect(within(table).getByText("DNS")).toBeTruthy();
    expect(within(table).getByText("Allowed (200)")).toBeTruthy();
  });

  it("says nothing was refused when only allowed requests exist", async () => {
    show([], [row("crates.io", null)]);
    expect(await screen.findByText("Nothing was refused recently.")).toBeTruthy();
    expect(screen.queryByRole("table")).toBeNull();
  });

  it("adds nothing to the page on a machine with no outbound requests", async () => {
    const { container } = show([], []);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(container.textContent).toBe("");
  });

  it("asks to allow a refused name, on the machine that was refused", async () => {
    const refused = [row("Example.com", "allowlist")];
    show(refused, refused);
    await userEvent.click(await screen.findByRole("button", { name: "Ask to allow Example.com" }));
    await waitFor(() => expect(posted).toHaveLength(1));
    expect(posted[0]).toEqual({
      url: "/api/v1/teams/acme/machines/dev/egress/allow-requests",
      body: { name: "Example.com" },
    });
  });

  it("offers to ask only about a name the allowlist refused", async () => {
    const refused = [row("metadata.example", "private_range")];
    show(refused, refused);
    await screen.findByRole("table");
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("says where a name stands instead of asking twice", async () => {
    const refused = [row("waiting.example", "allowlist"), row("done.example", "allowlist"), row("no.example", "allowlist")];
    show(refused, refused, { "waiting.example": "pending", "done.example": "allowed", "no.example": "refused" });
    const table = await screen.findByRole("table");
    expect(within(table).getByText("Asked")).toBeTruthy();
    expect(within(table).getByText("Allowed since")).toBeTruthy();
    expect(within(table).getByRole("button", { name: "Ask to allow no.example" }).textContent).toBe("Ask again");
    expect(within(table).getAllByRole("button")).toHaveLength(1);
  });

  it("keeps an unknown reason readable as the host logged it", async () => {
    const refused = [row("example.com", "something_new")];
    show(refused, refused);
    expect(await screen.findByText("something_new")).toBeTruthy();
  });
});
