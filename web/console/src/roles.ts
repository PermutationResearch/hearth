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
  | "delete"
  /** Restore its disk to a checkpoint, and see what that would not undo. */
  | "restore"
  /** Machine-level thread access and task release. Messaging, decisions,
   * mode and budget changes additionally require the thread's starter. */
  | "steer";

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
  restore: "owner",
  steer: "editor",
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

export const TEAM_ROLES: TeamRole[] = ["member", "admin", "owner"];

/** Roles this person may give, mirroring the server: team admins manage
 * members, and only owners make or unmake owners. */
export function assignableRoles(mine: TeamRole | null | undefined): TeamRole[] {
  if (mine === "owner") return TEAM_ROLES;
  if (mine === "admin") return ["member", "admin"];
  return [];
}

/** Whether this person may change or remove a member holding `theirs`. Given
 * the team's number of owners, the last owner is never changeable: the server
 * keeps at least one owner and refuses demoting or removing the last. */
export function canChangeMember(mine: TeamRole | null | undefined, theirs: TeamRole, owners?: number): boolean {
  if (theirs === "owner" && owners !== undefined && owners <= 1) return false;
  return assignableRoles(mine).includes(theirs);
}
