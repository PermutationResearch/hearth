import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, expect, it, vi } from "vitest";
import { routes } from "../src/routes";
import type { Me } from "../src/types";
const account = (admin = false): Me => ({ user: { id: "u1", email: "owner@example.test", display_name: "Owner", issuer: "https://idp.test", instance_admin: admin }, teams: [], login: "owner" });
function show(path: string, admin = false, refuse = false) {
  let me = account(admin); const posts: unknown[] = [], gets: string[] = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const method = init?.method ?? "GET";
    if (url === "/api/v1/me") return Response.json(me);
    if (url === "/api/v1/me/notifications") return Response.json({ unread: 0, items: [] });
    if (url === "/api/v1/csrf") return Response.json({ csrf: "t" });
    if (url === "/api/v1/teams" && method === "POST") {
      const body = JSON.parse(String(init?.body)); posts.push(body);
      if (refuse) return Response.json({ error: "only an instance admin may create a team" }, { status: 403 });
      me = { ...me, teams: [{ slug: body.slug, name: body.name, role: "owner" }] };
      return Response.json({ id: "t1", ...body }, { status: 201 });
    }
    gets.push(url); return Response.json([], { status: 200 });
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function App() { return useRoutes(routes); }
  render(<QueryClientProvider client={client}><MemoryRouter initialEntries={[path]}><App /></MemoryRouter></QueryClientProvider>);
  return { posts, gets };
}
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });
it("keeps team sections discoverable and explains the missing prerequisite without team API calls", async () => {
  const { gets } = show("/machines");
  const nav = await screen.findByRole("navigation", { name: "Workspace" });
  for (const name of ["Machines", "Tasks", "Teammates", "Notes", "Skills", "Teams", "Papercuts"]) expect(within(nav).getByRole("link", { name })).toBeTruthy();
  expect(await screen.findByRole("table", { name: "Machines" })).toBeTruthy();
  expect(screen.getByRole("link", { name: "View teams" }).getAttribute("href")).toBe("/teams");
  expect(gets.filter(url => url.includes("/api/v1/teams/"))).toEqual([]);
  expect(within(nav).queryByRole("link", { name: "Audit" })).toBeNull();
});
it("lets an instance admin explicitly create a team and refreshes membership", async () => {
  const { posts } = show("/teams", true);
  await userEvent.click(await screen.findByRole("button", { name: "Create team" }));
  const dialog = screen.getByRole("dialog", { name: "Create a team" });
  await userEvent.type(within(dialog).getByLabelText("Team name"), "Research studio");
  await userEvent.type(within(dialog).getByLabelText("Team URL"), "research-studio");
  expect(posts).toEqual([]);
  await userEvent.click(within(dialog).getByRole("button", { name: "Create team" }));
  await waitFor(() => expect(posts).toEqual([{ name: "Research studio", slug: "research-studio" }]));
  expect(await screen.findByRole("link", { name: "Research studio" })).toBeTruthy();
});
it("preserves server refusal and offers no creation authority to ordinary users", async () => {
  show("/teams", true, true);
  await userEvent.click(await screen.findByRole("button", { name: "Create team" }));
  const dialog = screen.getByRole("dialog");
  await userEvent.type(within(dialog).getByLabelText("Team name"), "Research");
  await userEvent.type(within(dialog).getByLabelText("Team URL"), "research");
  await userEvent.click(within(dialog).getByRole("button", { name: "Create team" }));
  expect(await within(dialog).findByRole("alert")).toBeTruthy();
  cleanup(); show("/teams");
  expect(await screen.findByRole("heading", { name: "Teams" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Create team" })).toBeNull();
});
it("shows the teammate workspace and offers setup in place instead of a gate page", async () => {
  const { posts } = show("/teammates", true);
  expect(await screen.findByRole("table", { name: "Teammates" })).toBeTruthy();
  expect(screen.queryByRole("heading", { name: "Teammates need a team" })).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Create team" }));
  expect(screen.getByRole("dialog", { name: "Create a team" })).toBeTruthy();
  expect(posts).toEqual([]);
  await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
  expect(screen.getByRole("table", { name: "Teammates" })).toBeTruthy();
});
