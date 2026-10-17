import type { MachineRole, TeamRole } from "./types";

/** What each machine action needs; mirrors `authorize()` in hearth-control.
 * The server decides; this only hides controls that would be refused. */
export type MachineAction =
  | "view"
  | "ssh"
  | "start"
  | "stop"
  | "resize"
  | "clone"
  | "share"
  | "configure"
  | "delete";

const NEEDS: Record<MachineAction, MachineRole> = {
  view: "viewer",
  ssh: "editor",
  start: "editor",
  stop: "editor",
  resize: "owner",
  clone: "owner",
  share: "owner",
  configure: "owner",
  delete: "owner",
};

const RANK: Record<MachineRole, number> = { viewer: 1, editor: 2, owner: 3 };

export function can(role: MachineRole | null | undefined, action: MachineAction): boolean {
  return role != null && RANK[role] >= RANK[NEEDS[action]];
}

/** Team admins and owners read the team's audit log. */
export function isTeamAdmin(role: TeamRole | null | undefined): boolean {
  return role === "admin" || role === "owner";
}

export const MACHINE_ROLES: MachineRole[] = ["viewer", "editor", "owner"];
