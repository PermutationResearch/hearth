import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MachineResources } from "../src/components/MachineResources";
import { routes } from "../src/routes";
import type { Machine, MachineUsage, Me, Thread } from "../src/types";

const machine = (state: Machine["state"] = "running", over: Partial<Machine> = {}): Machine => ({
  id: "m1",
  team_id: "t1",
  name: "dev",
  host_id: "h1",
  host_machine_name: "m-0123456789ab",
  image: "ubuntu",
  vcpus: 2,
  mem_mib: 1024,
  disk_gib: 10,
  state,
  last_stop: "clean",
  guest_ip: "172.30.0.2",
  guest_host_key: null,
  idle_stop_minutes: 30,
  cloned_from: null,
  my_role: "owner",
  can_share: true,
  ...over,
});

const usage = (over: Partial<MachineUsage> = {}): MachineUsage => ({
  machine: "m1",
  name: "dev",
  sampled_at_unix: Math.floor(Date.now() / 1000) - 5,
  stale: false,
  running: true,
  cpu_percent: 42,
  cpu_recent: [10, 20, 42],
  memory_bytes: 612 * 2 ** 20,
  memory_allocated_bytes: 2 ** 30,
  disk_bytes: 4.1 * 2 ** 30,
  disk_provisioned_bytes: 10 * 2 ** 30,
  host_build: "same",
  ...over,
});

const tile = (name: string) => screen.getByText(name, { selector: "dt" }).parentElement as HTMLElement;

afterEach(cleanup);

describe("machine resources", () => {
  it("shows pending storage when the server has not reported a disk size", () => {
    render(<MachineResources machine={machine("creating", { disk_gib: null })} />);
    expect(within(tile("Disk")).getByText("Pending")).toBeTruthy();
  });

  it("shows what a running machine uses, with meters against its allocation", () => {
    render(<MachineResources machine={machine()} usage={usage()} />);
    expect(screen.getByLabelText("Resources in use")).toBeTruthy();
    expect(within(tile("CPU")).getByText("42%")).toBeTruthy();
    expect(within(tile("Memory")).getByText("612 MiB")).toBeTruthy();
    expect(within(tile("Disk")).getByText("4.1 GiB")).toBeTruthy();
    const memory = screen.getByRole("meter", { name: "Memory held of allocated" });
    expect(memory.getAttribute("aria-valuetext")).toBe("612 MiB of 1 GiB");
    expect((memory.firstElementChild as HTMLElement).style.width).toBe(`${(612 / 1024) * 100}%`);
    expect(screen.getByRole("meter", { name: "Disk written of provisioned" }).getAttribute("aria-valuetext")).toBe("4.1 GiB of 10 GiB");
    expect(screen.getByRole("img", { name: "CPU over the last 3 samples: from 10% to 42%, now 42%" })).toBeTruthy();
  });

  it("shows the nearest reading under the pointer", () => {
    render(<MachineResources machine={machine()} usage={usage()} />);
    const spark = screen.getByRole("img", { name: /CPU over the last 3 samples/ });
    spark.getBoundingClientRect = () => ({ left: 0, width: 100, top: 0, height: 32, right: 100, bottom: 32, x: 0, y: 0, toJSON: () => ({}) });
    fireEvent.pointerMove(spark, { clientX: 2 });
    expect(spark.textContent).toBe("10% 2 samples earlier");
    fireEvent.pointerMove(spark, { clientX: 98 });
    expect(spark.textContent).toBe("42% latest");
    fireEvent.pointerLeave(spark);
    expect(spark.textContent).toBe("");
  });

  it("never shows a stale figure", () => {
    render(<MachineResources machine={machine()} usage={usage({ stale: true })} />);
    expect(screen.getByLabelText("Configured resources")).toBeTruthy();
    expect(within(tile("CPU")).getByText("vCPU")).toBeTruthy();
    expect(within(tile("Memory")).getByText("1 GiB")).toBeTruthy();
    expect(within(tile("Disk")).getByText("GiB")).toBeTruthy();
    expect(screen.queryByRole("meter")).toBeNull();
    expect(screen.queryByText("612 MiB")).toBeNull();
  });

  it("shows a stopped machine's disk, and its allocation for CPU and memory", () => {
    const stopped = usage({ running: false, cpu_percent: null, cpu_recent: [], memory_bytes: null });
    render(<MachineResources machine={machine("stopped")} usage={stopped} />);
    expect(within(tile("CPU")).getByText("Allocated virtual CPUs")).toBeTruthy();
    expect(within(tile("Memory")).getByText("Allocated memory")).toBeTruthy();
    expect(within(tile("Disk")).getByText("4.1 GiB")).toBeTruthy();
    expect(screen.queryByRole("img")).toBeNull();
  });

  it("says a rate needs a second sample instead of showing zero", () => {
    render(<MachineResources machine={machine()} usage={usage({ cpu_percent: null, cpu_recent: [] })} />);
    expect(within(tile("CPU")).getByText("Allocated; a rate needs two samples")).toBeTruthy();
    expect(screen.queryByText("0%")).toBeNull();
  });
});

const me: Me = {
  user: { id: "u1", email: "alice@example.test", display_name: "Alice", instance_admin: false, issuer: "https://idp.test" },
  teams: [{ slug: "acme", name: "Acme", role: "member" }],
  login: "alice",
};

/** Serve the machines pages; `reported` is the usage route's answer, or a 404
 * from a control plane without it. */
function serve(machines: Machine[], reported: MachineUsage[] | null, threads: Thread[] = []) {
  vi.stubGlobal("fetch", async (url: string) => {
    const ok = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
    if (url === "/api/v1/me") return ok(me);
    if (url === "/api/v1/teams/acme/machines") return ok(machines);
    if (url === "/api/v1/teams/acme/machines/dev") return ok(machines[0]);
    if (url === "/api/v1/teams/acme/usage" && reported) return ok(reported);
    if (url === "/api/v1/teams/acme/threads") return ok(threads);
    return ok({ error: `no fake for ${url}` }, 404);
  });
}

function show(path: string) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function App() {
    return <>{useRoutes(routes)}</>;
  }
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[path]}>
        <App />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => vi.unstubAllGlobals());

describe("machines pages", () => {
  it("count machines whose host runs another build", async () => {
    const other = machine("running", { id: "m2", name: "lab" });
    serve([machine(), other], [usage(), usage({ machine: "m2", name: "lab", host_build: "different" })]);
    show("/machines/acme");
    expect(await screen.findByText(/1 on a host running another Hearth build/)).toBeTruthy();
    expect(screen.getByText(/Usage measured on each host/)).toBeTruthy();
    const memory = await screen.findAllByRole("meter", { name: "Memory held of allocated" });
    expect(memory.map((m) => m.getAttribute("aria-valuetext"))).toEqual(["612 MiB of 1 GiB", "612 MiB of 1 GiB"]);
    expect(screen.getByText("Differs from the control plane")).toBeTruthy();
  });

  it("stay on configured capacity when the control plane reports no usage", async () => {
    serve([machine()], null);
    show("/machines/acme");
    expect(await screen.findByText(/Resources show configured capacity, not live usage/)).toBeTruthy();
    expect(screen.getByText("Configured capacity only")).toBeTruthy();
    expect(screen.getByText("1 GiB set")).toBeTruthy();
    expect(screen.getByRole("meter", { name: "Memory held of allocated" }).getAttribute("aria-valuetext")).toBe("no live figure");
    expect(screen.queryByText("612 MiB")).toBeNull();
  });

  it("say when a machine was measured and how its host's build compares", async () => {
    serve([machine()], [usage({ host_build: "different" })]);
    show("/machines/acme/dev");
    expect(await screen.findByText(/^Measured \d+ seconds ago$/)).toBeTruthy();
    expect(screen.getByText("Different from the control plane")).toBeTruthy();
    expect(screen.getByText(/CPU counts Firecracker's own work/)).toBeTruthy();
  });

  it("say there is no recent sample rather than show old figures", async () => {
    serve([machine()], [usage({ stale: true })]);
    show("/machines/acme/dev");
    expect(await screen.findByText("No recent sample · configured capacity")).toBeTruthy();
    expect(screen.queryByText("612 MiB")).toBeNull();
  });
});
