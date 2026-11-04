import { render, screen, within, cleanup } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MissionBoard } from "../src/components/MissionBoard";

const { useTasks, useThreads } = vi.hoisted(() => ({ useTasks: vi.fn(), useThreads: vi.fn() }));
vi.mock("../src/queries", () => ({ useTasks, useThreads }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

function show() {
  return render(<MemoryRouter><MissionBoard team="team" machine="box" threadId="parent" /></MemoryRouter>);
}

describe("mission overview", () => {
  it("shows only the coordinator's tasks and direct workers with links to their records", () => {
    useThreads.mockReturnValue({ data: [
      { id: "child", parent_thread_id: "parent", title: "Check tests", state: "waiting_approval" },
      { id: "other", parent_thread_id: "another", title: "Unrelated", state: "running" },
    ] });
    useTasks.mockReturnValue({ data: [
      { id: 7, title: "Implement change", state: "blocked", fleet: { coordinator: "parent" }, claimed_by: null },
      { id: 8, title: "Review result", state: "claimed", fleet: null, claimed_by: "child" },
      { id: 9, title: "Other task", state: "ready", fleet: null, claimed_by: "other" },
    ] });
    show();
    const board = screen.getByRole("region", { name: "Mission overview" });
    expect(within(board).getByText("Implement change")).toBeTruthy();
    expect(within(board).getByText("blocked")).toBeTruthy();
    expect(within(board).getByRole("link", { name: /Review result/ }).getAttribute("href")).toBe("/machines/team/box/tasks?task=8");
    expect(within(board).getByRole("link", { name: "Check tests" }).getAttribute("href")).toBe("/threads/child");
    expect(within(board).getByText("waiting approval")).toBeTruthy();
    expect(within(board).queryByText("Other task")).toBeNull();
    expect(within(board).queryByText("Unrelated")).toBeNull();
  });

  it("reports unavailable data instead of claiming there are no tasks or workers", () => {
    useThreads.mockReturnValue({ error: new Error("Threads unavailable") });
    useTasks.mockReturnValue({ error: new Error("Tasks unavailable") });
    show();
    expect(screen.getAllByRole("alert")).toHaveLength(2);
    expect(screen.queryByText("No related tasks yet.")).toBeNull();
    expect(screen.queryByText("No child workers yet.")).toBeNull();
  });

  it("updates a worker's state without treating an idle thread as completed work", () => {
    useThreads.mockReturnValue({ data: [{ id: "child", parent_thread_id: "parent", title: "Research", state: "running" }] });
    useTasks.mockReturnValue({ data: [{ id: 4, title: "Investigate", state: "claimed", claimed_by: "child" }] });
    const view = show();
    expect(screen.getByText("running")).toBeTruthy();
    useThreads.mockReturnValue({ data: [{ id: "child", parent_thread_id: "parent", title: "Research", state: "idle" }] });
    view.rerender(<MemoryRouter><MissionBoard team="team" machine="box" threadId="parent" /></MemoryRouter>);
    expect(screen.getByText("idle")).toBeTruthy();
    expect(screen.getByText("claimed")).toBeTruthy();
    expect(screen.queryByText("completed")).toBeNull();
  });

  it("brings recorded blockers and workers needing attention to the top", () => {
    useThreads.mockReturnValue({ data: [
      { id: "ok", parent_thread_id: "parent", title: "Working child", state: "running" },
      { id: "stuck", parent_thread_id: "parent", title: "Paused child", state: "paused_access" },
    ] });
    useTasks.mockReturnValue({ data: [
      { id: 1, title: "Ready task", state: "ready", fleet: { coordinator: "parent" } },
      { id: 2, title: "Blocked task", state: "blocked", fleet: { coordinator: "parent" } },
      { id: 3, title: "Stale task", state: "stale", claimed_by: "stuck" },
    ] });
    show();
    expect(screen.getByText("2 blocked or stale tasks · 1 worker needs attention")).toBeTruthy();
    const taskLinks = screen.getByRole("list", { name: "Related tasks" }).querySelectorAll("a");
    expect(Array.from(taskLinks, (link) => link.textContent)).toEqual(["#2 Blocked task", "#3 Stale task", "#1 Ready task"]);
    const workerLinks = screen.getByRole("list", { name: "Child workers" }).querySelectorAll("a");
    expect(Array.from(workerLinks, (link) => link.textContent)).toEqual(["Paused child", "Working child"]);
  });

  it("does not show an attention summary when a source reports an error", () => {
    useThreads.mockReturnValue({ data: [], error: new Error("stale threads") });
    useTasks.mockReturnValue({ data: [] });
    show();
    expect(screen.queryByText(/workers need attention/)).toBeNull();
    expect(screen.getByRole("alert")).toBeTruthy();
  });
});
