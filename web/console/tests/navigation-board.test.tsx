import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Shell } from "../src/components/Shell";
import { Board, type TaskControls } from "../src/components/TaskViews";
import type { Task } from "../src/types";

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async (url: string) => new Response(JSON.stringify(url.endsWith("/notifications") ? { unread: 0, items: [] } : { user: { id: "u", email: null, display_name: "Alice", instance_admin: false, issuer: "https://idp.test" }, teams: [], login: null })));
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); localStorage.clear(); });

function shell() {
  return render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
    <MemoryRouter><Shell /></MemoryRouter>
  </QueryClientProvider>);
}
it("folds navigation sections independently and remembers the choice", async () => {
  shell();
  const nav = await screen.findByRole("navigation", { name: "Workspace" });
  await userEvent.click(within(nav).getByText("Build"));
  expect(within(nav).queryByRole("link", { name: "Machines" })).toBeNull();
  expect(within(nav).getByRole("link", { name: "Skills" })).toBeTruthy();
  cleanup(); shell();
  const again = await screen.findByRole("navigation", { name: "Workspace" });
  expect(within(again).queryByRole("link", { name: "Machines" })).toBeNull();
  await userEvent.click(within(again).getByText("Build"));
  expect(within(again).getByRole("link", { name: "Machines" })).toBeTruthy();
});
it("closes the desktop sidebar, moves focus to reopen, and remembers closed state", async () => {
  shell();
  await userEvent.click(await screen.findByRole("button", { name: "Close sidebar" }));
  expect(screen.queryByRole("complementary", { name: "Sidebar" })).toBeNull();
  const reopen = screen.getByRole("button", { name: "Open sidebar" });
  expect(document.activeElement).toBe(reopen);
  cleanup(); shell();
  await screen.findByRole("button", { name: "Open sidebar" });
  expect(screen.queryByRole("complementary", { name: "Sidebar" })).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Open sidebar" }));
  expect(screen.getByRole("complementary", { name: "Sidebar" })).toBeTruthy();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Close sidebar" }));
});
const controls: TaskControls = { steer: () => true, open: vi.fn(), start: vi.fn(), close: vi.fn(), release: vi.fn(), machineOf: () => "workspace" };
const task = { id: 123, title: "Verify live Heartbox worker after supervisor fix on an independent scope", state: "stale", status: "open", fleet: { coordinator: "coordinator" }, unblocks: 0, parent: null, open_blockers: [] } as unknown as Task;
it("keeps task numbers intact, explains stopped work, and hides empty columns until requested", async () => {
  render(<MemoryRouter><Board tasks={[task]} controls={controls} showMachine /></MemoryRouter>);
  expect(screen.getByRole("region", { name: "Needs attention 1" })).toBeTruthy();
  expect(screen.queryByRole("region", { name: /^Ready/ })).toBeNull();
  expect(screen.getByText(/previous thread stopped/i)).toBeTruthy();
  expect(screen.getByRole("link", { name: "Review fleet work" }).getAttribute("href")).toBe("/threads/coordinator");
  expect(screen.getByText("#123").classList.contains("task-number")).toBe(true);
  await userEvent.click(screen.getByRole("checkbox", { name: "Show empty columns" }));
  expect(screen.getByRole("region", { name: "Ready 0" })).toBeTruthy();
});
