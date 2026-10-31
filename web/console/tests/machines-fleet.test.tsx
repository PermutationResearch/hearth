import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MachineCard, usedOf } from "../src/components/MachineCard";
import { MachineMap, labelWidth, layoutMap, wireAt } from "../src/components/MachineMap";
import type { Machine, MachineUsage, Thread } from "../src/types";

const machine = (over: Partial<Machine> = {}): Machine => ({
  id: "m1",
  team_id: "t1",
  name: "dev",
  host_id: "h1",
  host_machine_name: "m-0123456789ab",
  image: "ubuntu",
  vcpus: 2,
  mem_mib: 1024,
  disk_gib: 4,
  state: "running",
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
  sampled_at_unix: 1_800_000_000,
  stale: false,
  running: true,
  cpu_percent: 42,
  cpu_recent: [10, 20, 42],
  memory_bytes: 612 * 2 ** 20,
  memory_allocated_bytes: 2 ** 30,
  disk_bytes: 2 ** 30,
  disk_provisioned_bytes: 4 * 2 ** 30,
  host_build: "same",
  ...over,
});

const thread = (state: Thread["state"], over: Partial<Thread> = {}): Thread => ({
  id: "th1",
  team_id: "t1",
  machine_id: "m1",
  started_by: "u1",
  title: "Hello from Hearth",
  model: "codex",
  mode: "auto",
  state,
  token_budget: null,
  tokens_used: 0,
  created_at_unix: 1_800_000_000,
  updated_at_unix: 1_800_000_000,
  workdir: "~",
  verify: null,
  last_seq: 1,
  requires_workspace_migration: false,
  requires_verify_review: false,
  team: "acme",
  machine: "dev",
  parent_thread_id: null,
  depth: 0,
  routine_id: null,
  routine_name: null,
  teammate_id: null,
  teammate_handle: null,
  preamble: null,
  ...over,
});

function wrap(node: ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter>{node}</MemoryRouter>
    </QueryClientProvider>,
  );
}

afterEach(cleanup);

describe("map layout", () => {
  const names = Array.from({ length: 9 }, (_, i) => ({
    id: `m${i}`,
    name: `a-rather-long-machine-name-${i}`,
    meta: "working · CPU 100%",
  }));

  it.each([375, 640, 1100])("keeps every label inside a %d px panel", (width) => {
    const layout = layoutMap(width, 340, names);
    for (const node of layout.nodes) {
      expect(node.label.left, `${node.id} left edge`).toBeGreaterThanOrEqual(8);
      expect(node.label.right, `${node.id} right edge`).toBeLessThanOrEqual(width - 8);
      expect(node.label.right - node.label.left).toBeCloseTo(labelWidth(names[0].name, names[0].meta), 6);
    }
  });

  it("runs each wire from its machine to the hub", () => {
    const layout = layoutMap(960, 340, names.slice(0, 2));
    const [node] = layout.nodes;
    expect(wireAt(node, layout.hub, 0)).toEqual({ x: node.x, y: node.y });
    expect(wireAt(node, layout.hub, 1)).toEqual(layout.hub);
  });
});

describe("machine card", () => {
  it("shows CPU now and lately, memory held and disk free, and its threads", () => {
    wrap(<MachineCard team="acme" machine={machine()} usage={usage()} threads={[thread("running"), thread("idle", { id: "th2", title: "" })]} />);
    expect(screen.getByText("42%")).toBeTruthy();
    expect(screen.getByRole("img", { name: "CPU over the last 3 samples: from 10% to 42%, now 42%" })).toBeTruthy();
    expect(screen.getByText("0.6 / 1 GiB")).toBeTruthy();
    expect(screen.getByText("3 GiB free")).toBeTruthy();
    expect(screen.getByText("1 of 2 working")).toBeTruthy();
    expect(screen.getByText("2 threads, latest “Hello from Hearth”")).toBeTruthy();
    expect(screen.getByText("Same as the control plane")).toBeTruthy();
  });

  it("shows no live figure from a stale sample", () => {
    wrap(<MachineCard team="acme" machine={machine()} usage={usage({ stale: true })} threads={[]} />);
    expect(screen.getByText("—", { selector: ".fleet-cpu-figure" })).toBeTruthy();
    expect(screen.getByText("No recent sample")).toBeTruthy();
    expect(screen.getByText("1 GiB set")).toBeTruthy();
    expect(screen.queryByText("42%")).toBeNull();
  });

  it("labels a trial copy with its source, and an ordinary machine with none", () => {
    wrap(<MachineCard team="acme" machine={machine({ name: "trial-1a2b3c4d", trial_of: "m0" })} threads={[]} trialOf="dev" />);
    expect(screen.getByText(/trial copy of dev/)).toBeTruthy();
    cleanup();
    wrap(<MachineCard team="acme" machine={machine()} threads={[]} />);
    expect(screen.queryByText(/trial copy of/)).toBeNull();
  });

  it("writes both figures in the total's unit", () => {
    expect(usedOf(222_285_824, 2 ** 30)).toBe("0.2 / 1 GiB");
    expect(usedOf(3.3e9, 4 * 2 ** 30)).toBe("3.1 / 4 GiB");
    expect(usedOf(100 * 2 ** 20, 512 * 2 ** 20)).toBe("100 / 512 MiB");
  });
});

describe("live map", () => {
  it("names each machine with its state and CPU, and selects its card", () => {
    const onSelect = vi.fn();
    const lab = machine({ id: "m2", name: "lab", state: "stopped" });
    wrap(<MachineMap machines={[machine(), lab]} usage={[usage()]} threads={[thread("running")]} onSelect={onSelect} />);
    const dev = screen.getByRole("button", { name: "dev, working · CPU 42%. Show its card" });
    expect(screen.getByRole("button", { name: "lab, stopped. Show its card" })).toBeTruthy();
    fireEvent.keyDown(dev, { key: "Enter" });
    expect(onSelect).toHaveBeenCalledWith(expect.objectContaining({ name: "dev" }));
  });

  it("counts a heartbeat only when a machine's sample is newer", () => {
    const { rerender } = wrap(<MachineMap machines={[machine()]} usage={[usage()]} threads={[]} onSelect={() => {}} />);
    expect(screen.getByRole("status").textContent).toBe("0 heartbeats while you watched");
    const again = (u: MachineUsage[]) =>
      rerender(
        <QueryClientProvider client={new QueryClient()}>
          <MemoryRouter>
            <MachineMap machines={[machine()]} usage={u} threads={[]} onSelect={() => {}} />
          </MemoryRouter>
        </QueryClientProvider>,
      );
    again([usage()]);
    expect(screen.getByRole("status").textContent).toBe("0 heartbeats while you watched");
    again([usage({ sampled_at_unix: 1_800_000_015 })]);
    expect(screen.getByRole("status").textContent).toBe("1 heartbeat while you watched");
  });

  it("says when there is no live usage", () => {
    wrap(<MachineMap machines={[machine()]} usage={undefined} threads={[]} onSelect={() => {}} />);
    expect(screen.getByText("Configured capacity only")).toBeTruthy();
    expect(screen.getByRole("button", { name: "dev, idle. Show its card" })).toBeTruthy();
  });
});
