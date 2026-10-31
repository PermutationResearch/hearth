import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { HostCard } from "../src/components/HostCard";
import { nav } from "../src/routes";
import type { HostOverview } from "../src/types";

const GIB = 2 ** 30;

const host = (over: Partial<HostOverview> = {}): HostOverview => ({
  name: "h1",
  schedulable: true,
  vcpus: 4,
  mem_mib: 2048,
  disk_gib: 20,
  capacity_source: "reported",
  machines: 2,
  running: 1,
  vcpus_allocated: 3,
  mem_mib_allocated: 1280,
  disk_gib_allocated: 6,
  cpu_percent: 7.5,
  cpu_recent: [2, 5, 7.5],
  memory_bytes: 128 * 2 ** 20,
  pool_available_bytes: 5 * GIB,
  pool_sampled_at_unix: Math.floor(Date.now() / 1000) - 30,
  pool_stale: false,
  sampled_at_unix: Math.floor(Date.now() / 1000) - 10,
  build: "abc1234",
  host_build: "same",
  ...over,
});

afterEach(cleanup);

describe("host cards", () => {
  it("shows a host's CPU, memory, pool, machines and build", () => {
    render(<HostCard host={host()} />);
    expect(screen.getByRole("heading", { name: "h1" })).toBeTruthy();
    expect(screen.getByText("Accepting machines")).toBeTruthy();
    expect(screen.getByText("7.5%")).toBeTruthy();
    expect(screen.getByRole("img", { name: /CPU over the last 3 samples/ })).toBeTruthy();
    expect(screen.getByText("0.1 / 2 GiB")).toBeTruthy();
    expect(screen.getByText("5 GiB free")).toBeTruthy();
    const pool = screen.getByRole("meter", { name: "Pool used of the host's disk" });
    expect(pool.getAttribute("aria-valuetext")).toBe("15 GiB of 20 GiB");
    expect(screen.getByText("1 of 2 running")).toBeTruthy();
    expect(screen.getByText(/Given out: 3 of 4 vCPU · 1.3 \/ 2 GiB memory · 6 \/ 20 GiB disk/)).toBeTruthy();
    expect(screen.getByText("Same as the control plane")).toBeTruthy();
    expect(screen.getByText("abc1234")).toBeTruthy();
  });

  it("draws no pool bar from a figure too old to trust, and says how old it is", () => {
    const old = Math.floor(Date.now() / 1000) - 45 * 60;
    render(<HostCard host={host({ pool_stale: true, pool_sampled_at_unix: old })} />);
    expect(screen.getByText("5 GiB free, 45m old")).toBeTruthy();
    const pool = screen.getByRole("meter", { name: "Pool used of the host's disk" });
    expect(pool.getAttribute("aria-valuetext")).toBe("no live figure");
  });

  it("says when a host is cordoned or its CPU has no rate yet", () => {
    render(<HostCard host={host({ schedulable: false, cpu_percent: null, cpu_recent: [] })} />);
    expect(screen.getByText("Cordoned")).toBeTruthy();
    expect(screen.getByText("—")).toBeTruthy();
    expect(screen.getByText("A rate needs two samples")).toBeTruthy();
  });

  it("is listed in the navigation for instance admins only", () => {
    const hosts = nav.find((item) => item.label === "Hosts");
    expect(hosts?.to("")).toBe("/hosts");
    expect(hosts?.show({ instanceAdmin: true })).toBe(true);
    expect(hosts?.show({ instanceAdmin: false, team: "acme", teamRole: "owner" })).toBe(false);
  });
});
