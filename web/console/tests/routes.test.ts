import { matchRoutes } from "react-router";
import { describe, expect, it } from "vitest";
import { accountNav, nav, routes, teamSwitchTarget } from "../src/routes";

const leaf = (path: string) => {
  const matched = matchRoutes(routes, path) ?? [];
  return matched[matched.length - 1]?.route;
};

describe("navigation", () => {
  it("keeps workspace sections discoverable while restricting privileged links", () => {
    const shown = (c: Parameters<(typeof nav)[number]["show"]>[0]) => nav.filter((n) => n.show(c)).map((n) => n.label);
    expect(shown({})).toContain("Usage");
    expect(shown({})).toContain("Machines");
    expect(shown({})).toContain("Teams");
    expect(shown({ instanceAdmin: true })).toContain("Audit");
    expect(shown({})).not.toContain("Audit");
    expect(shown({ team: "acme", teamRole: "member" })).not.toContain("Audit");
    for (const teamRole of ["admin", "owner"] as const) {
      expect(shown({ team: "acme", teamRole })).toContain("Audit");
    }
  });

  it("points every entry at a real page", () => {
    const paths = [...nav.flatMap((n) => [n.to("acme"), n.to("")]), ...accountNav.map((n) => n.to)];
    for (const path of paths) {
      const route = leaf(path);
      expect(route, path).toBeDefined();
      expect(route?.path, `${path} must not fall through to the not-found page`).not.toBe("*");
    }
  });
});

describe("teamSwitchTarget", () => {
  it("keeps the section when switching teams", () => {
    expect(teamSwitchTarget("/teams/acme", "lab")).toBe("/teams/lab");
    expect(teamSwitchTarget("/audit/acme", "lab")).toBe("/audit/lab");
    expect(teamSwitchTarget("/papercuts/acme", "lab")).toBe("/papercuts/lab");
    expect(teamSwitchTarget("/teammates/acme/scribe", "lab")).toBe("/teammates/lab");
    expect(teamSwitchTarget("/machines/acme/dev", "lab"), "the other team has no machine dev").toBe("/machines/lab");
    expect(teamSwitchTarget("/machines/acme", "my team")).toBe("/machines/my%20team");
  });

  it("leaves a thread for the other team's home, and stays on pages of no team", () => {
    expect(teamSwitchTarget("/threads/0b6f", "lab"), "a thread is not the other team's").toBe("/");
    expect(teamSwitchTarget("/", "lab")).toBe("/");
    expect(teamSwitchTarget("/inbox", "lab")).toBe("/inbox");
    expect(teamSwitchTarget("/account/security", "lab")).toBe("/account/security");
  });
});
