import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { routes } from "../src/routes";
import type { Machine, MachineCheckpoint, MachineRole, Me, RestorePreview } from "../src/types";

const me: Me = {
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [{ slug: "acme", name: "Acme", role: "member" }],
  login: "alice",
};

const machine = (role: MachineRole): Machine => ({
  id: "m1",
  team_id: "t1",
  name: "dev",
  host_id: "h1",
  host_machine_name: "m-0123456789ab",
  image: "ubuntu",
  vcpus: 2,
  mem_mib: 1024,
  disk_gib: 10,
  state: "running",
  last_stop: "clean",
  guest_ip: "172.30.0.2",
  guest_host_key: null,
  idle_stop_minutes: 30,
  cloned_from: null,
  my_role: role,
  can_share: role === "owner",
});

const now = Math.floor(Date.now() / 1000);
const turn = (id: string, message: string, at: number): MachineCheckpoint => ({
  id,
  thread: "t1",
  thread_title: "Release prep",
  kind: "builtin",
  message,
  at,
  consistency: "crash",
  standing: "live",
  restore: null,
});

const preview: RestorePreview = {
  checkpoint: "c-first",
  thread: "t1",
  outside_effects: [
    { thread: "t1", call_id: "c1", tool: "bash", at: now - 30, state: "done", summary: "git push origin main" },
  ],
  undone_calls: 1,
};

const base = "/api/v1/teams/acme/machines/dev";
let requests: { method: string; url: string; body?: unknown }[];

/** Serve the machine page and its checkpoints; a restore adds the replaced
 * disk's checkpoint to the list. */
function serve(m: Machine, effects: RestorePreview = preview) {
  requests = [];
  let checkpoints = [turn("c-second", "release it", now - 60), turn("c-first", "first", now - 600)];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const method = init.method ?? "GET";
    requests.push({ method, url, body: init.body ? JSON.parse(String(init.body)) : undefined });
    const ok = (body: unknown) => new Response(JSON.stringify(body), { status: 200 });
    if (url === "/api/v1/me") return ok(me);
    if (url === "/api/v1/csrf") return ok({ csrf: "t" });
    if (url === base) return ok(m);
    if (url === "/api/v1/teams/acme/machines") return ok([m]);
    if (url === `${base}/accounts`) return ok([]);
    if (url === `${base}/checkpoints`) return ok(checkpoints);
    if (url.startsWith(`${base}/checkpoints/`) && url.endsWith("/restore-preview")) {
      const id = url.split("/").at(-2);
      return ok(id === "c-first" ? effects : { ...effects, checkpoint: id, outside_effects: [], outside_effects_total: 0, undone_calls: 0 });
    }
    if (url === `${base}/restore` && method === "POST") {
      const before = { ...turn("c-before", "", now), kind: "pre_restore" as const, message: null, consistency: "stopped" as const, restore: "r1" };
      checkpoints = [before, ...checkpoints];
      return ok({
        stop_outcome: "clean",
        fenced: [],
        restored: {
          checkpoint: "c-first", before: "c-before", restore: "r1", kept: "tank/kept/m-0123456789ab/r1",
          outside_effects: effects.outside_effects, outside_effects_total: effects.outside_effects_total, undone_calls: 1,
        },
      });
    }
    return new Response(JSON.stringify({ error: `no fake for ${method} ${url}` }), { status: 404 });
  });
}

function show() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function App() {
    return <>{useRoutes(routes)}</>;
  }
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={["/machines/acme/dev#checkpoints"]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => vi.unstubAllGlobals());
afterEach(cleanup);

describe("machine checkpoints", () => {
  it("restores after showing what the restore cannot undo, then offers to undo it", async () => {
    serve(machine("owner"));
    const user = userEvent.setup();
    show();
    const section = await screen.findByRole("region", { name: "Checkpoints" });
    await within(section).findByText("release it");
    await user.click(within(section).getByRole("button", { name: "Restore to before “first”" }));
    const dialog = await screen.findByRole("dialog", { name: "Restore dev" });
    const effects = await within(dialog).findByRole("list", { name: "Not undone by this restore" });
    expect(within(effects).getByText("git push origin main")).toBeTruthy();
    expect(within(dialog).getByText("The restore undoes 1 file change made after it.")).toBeTruthy();
    await user.click(within(dialog).getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(requests.some((r) => r.method === "POST" && r.url === `${base}/restore`)).toBe(true));
    expect(requests.find((r) => r.url === `${base}/restore`)?.body).toEqual({ checkpoint: "c-first" });
    const status = await within(section).findByRole("status");
    expect(status.textContent).toContain("1 call after that checkpoint may have reached outside dev");
    const undo = within(status).getByRole("button", { name: "Undo restore…" });
    await waitFor(() => expect((undo as HTMLButtonElement).disabled).toBe(false));
    await user.click(undo);
    const again = await screen.findByRole("dialog", { name: "Restore dev" });
    expect(within(again).getByText(/the disk a restore replaced/)).toBeTruthy();
    expect(await within(again).findByText("Nothing after it reached outside dev.")).toBeTruthy();
  });

  it("shows the total and identifies omitted outside effects", async () => {
    const effects = {
      ...preview,
      outside_effects: Array.from({ length: 100 }, (_, i) => ({ ...preview.outside_effects[0], call_id: `c${i}` })),
      outside_effects_total: 101,
    };
    serve(machine("owner"), effects);
    const user = userEvent.setup();
    show();
    const section = await screen.findByRole("region", { name: "Checkpoints" });
    await within(section).findByText("release it");
    await user.click(within(section).getByRole("button", { name: "Restore to before “first”" }));
    const dialog = await screen.findByRole("dialog", { name: "Restore dev" });
    expect(await within(dialog).findByText(/101 calls may have reached outside/)).toBeTruthy();
    expect(within(dialog).getByText("Showing 100 of 101 calls.")).toBeTruthy();
    await user.click(within(dialog).getByRole("button", { name: "Restore" }));
    const status = await within(section).findByRole("status");
    expect(status.textContent).toContain("101 calls after that checkpoint may have reached outside dev");
  });

  it("is not shown, or asked for, without the restore right", async () => {
    serve(machine("editor"));
    show();
    await screen.findByRole("heading", { name: "dev" });
    expect(screen.queryByRole("region", { name: "Checkpoints" })).toBeNull();
    expect(requests.some((r) => r.url.includes("/checkpoints"))).toBe(false);
  });
});
