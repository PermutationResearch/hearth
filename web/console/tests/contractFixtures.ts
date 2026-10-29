import type { Machine } from "../src/types";

/** A complete machine as returned by the control plane's read endpoints. */
export function machineFixture(overrides: Partial<Machine> = {}): Machine {
  return {
    id: "machine-1", team_id: "team-1", name: "dev", host_id: "host-1",
    host_machine_name: "machine-1", image: "ubuntu", vcpus: 2, mem_mib: 1024,
    disk_gib: 10, state: "running", last_stop: null, guest_ip: null,
    guest_host_key: null, idle_stop_minutes: 30, cloned_from: null,
    my_role: "editor", can_share: false, ...overrides,
  };
}
