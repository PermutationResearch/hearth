import { expect, it } from "vitest";
import { type MachineAction, assignableRoles, can, canChangeMember, isTeamAdmin } from "../src/roles";

it("mirrors authorize(): viewers see, editors also power and connect, owners do the rest", () => {
  const actions: MachineAction[] = ["view", "ssh", "start", "stop", "resize", "clone", "share", "configure", "delete", "restore"];
  const allowed = (role: Parameters<typeof can>[0]) => actions.filter((a) => can(role, a));
  expect(allowed(null)).toEqual([]);
  expect(allowed("viewer")).toEqual(["view"]);
  expect(allowed("editor")).toEqual(["view", "ssh", "start", "stop"]);
  expect(allowed("owner")).toEqual(actions);
});

it("treats team admins and owners as audit readers", () => {
  expect([isTeamAdmin("member"), isTeamAdmin("admin"), isTeamAdmin("owner"), isTeamAdmin(undefined)]).toEqual([
    false,
    true,
    true,
    false,
  ]);
});

it("lets admins manage members and admins, and only owners touch owners", () => {
  expect(assignableRoles("member")).toEqual([]);
  expect(assignableRoles("admin")).toEqual(["member", "admin"]);
  expect(assignableRoles("owner")).toEqual(["member", "admin", "owner"]);
  expect(canChangeMember("admin", "owner"), "an admin cannot demote or remove an owner").toBe(false);
  expect(canChangeMember("admin", "admin")).toBe(true);
  expect(canChangeMember("owner", "owner")).toBe(true);
  expect(canChangeMember(undefined, "member")).toBe(false);
});

it("never offers to change or remove the team's last owner, as the server refuses it", () => {
  expect(canChangeMember("owner", "owner", 1), "the only owner, even for themselves").toBe(false);
  expect(canChangeMember("owner", "owner", 2), "one of two owners").toBe(true);
  expect(canChangeMember("owner", "admin", 1), "other roles are unaffected").toBe(true);
});
