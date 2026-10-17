import { matchRoutes } from "react-router";
import { expect, it } from "vitest";
import { nav, routes } from "../src/routes";

it("lists only pages that have data, and each resolves to a real page", () => {
  expect(nav.map((n) => n.label), "add a nav entry only with its data and page").toEqual(["Machines"]);
  for (const item of nav) {
    const matched = matchRoutes(routes, item.to("acme")) ?? [];
    const leaf = matched[matched.length - 1]?.route;
    expect(leaf?.path, `${item.label} must not fall through to the not-found page`).not.toBe("*");
    expect(leaf, item.label).toBeDefined();
  }
});
