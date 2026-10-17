import { expect, it } from "vitest";
import { type MachineAction, can, isTeamAdmin } from "../src/roles";

it("mirrors authorize(): viewers see, editors also power and connect, owners do the rest", () => {
  const actions: MachineAction[] = ["view", "ssh", "start", "stop", "resize", "clone", "share", "configure", "delete"];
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
