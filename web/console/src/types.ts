export type TeamRole = "member" | "admin" | "owner";
export type MachineRole = "viewer" | "editor" | "owner";
export type MachineState = "creating" | "running" | "stopped";

export interface Me {
  user: { id: string; email: string; display_name: string | null; instance_admin: boolean };
  teams: { slug: string; name: string; role: TeamRole }[];
}

export interface Machine {
  id: string;
  team_id: string;
  name: string;
  host_id: string;
  host_machine_name: string;
  image: string;
  vcpus: number;
  mem_mib: number;
  disk_gib: number;
  state: MachineState;
  /** How it last stopped: `clean`, `forced` or `crashed`. */
  last_stop: string | null;
  guest_ip: string | null;
  guest_host_key: string | null;
  idle_stop_minutes: number;
  cloned_from: string | null;
  /** The caller's effective role; team admins and owners act as owner. */
  my_role: MachineRole | null;
}

export interface Image {
  name: string;
  os: string;
  size_gib: number;
  host: string;
}

export interface Grant {
  email: string;
  display_name: string | null;
  role: MachineRole;
  added_at_unix: number;
}

export interface AuditRow {
  id: number;
  at_unix: number;
  actor_kind: string;
  actor_email: string | null;
  action: string;
  machine: string | null;
  outcome: "ok" | "denied" | "failed";
  detail: unknown;
}

export interface AuditPage {
  rows: AuditRow[];
  next_before?: number | null;
}
