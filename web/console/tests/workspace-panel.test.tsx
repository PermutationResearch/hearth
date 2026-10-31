import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Bot, FileDiff, ListChecks } from "lucide-react";
import { useRef, useState } from "react";
import { afterEach, beforeEach, expect, it } from "vitest";
import { type PanelTab, type PanelTabSpec, WorkspacePanel } from "../src/harness/WorkspacePanel";

const tabs: PanelTabSpec[] = [
  { id: "files", label: "Files", icon: FileDiff, count: 3, content: <p>three changed files</p> },
  { id: "agents", label: "Agents", icon: Bot, content: <p>no subagents</p> },
  { id: "tasks", label: "Tasks", icon: ListChecks, content: <p>no tasks</p> },
];

function Panel({ start = null, covers = false }: { start?: PanelTab | null; covers?: boolean }) {
  const [open, setOpen] = useState<PanelTab | null>(start);
  const sheet = useRef<HTMLElement>(null);
  return (
    <>
      <WorkspacePanel id="side" tabs={tabs} open={open} onOpen={setOpen} covers={covers} sheet={sheet} />
      <output data-testid="open">{open ?? "closed"}</output>
    </>
  );
}

beforeEach(() => {
  try { window.localStorage.clear(); } catch { /* no storage */ }
});
afterEach(cleanup);

it("collapses to a rail of tabs on a wide screen, and a tab opens from it", async () => {
  render(<Panel />);
  const rail = screen.getByRole("navigation", { name: "Side panel" });
  expect(rail.querySelectorAll("button")).toHaveLength(3);
  expect(screen.getByRole("button", { name: "Open Files" }).textContent, "the rail shows the count").toBe("3");
  await userEvent.click(screen.getByRole("button", { name: "Open Agents" }));
  expect(screen.getByTestId("open").textContent).toBe("agents");
  expect(screen.getByRole("tab", { name: "Agents" }).getAttribute("aria-selected")).toBe("true");
  expect(screen.getByRole("tabpanel").textContent).toBe("no subagents");
  expect(screen.queryByRole("navigation", { name: "Side panel" }), "the rail gives way to the panel").toBeNull();
});

it("switches tabs with the arrow keys and closes back to the rail", async () => {
  render(<Panel start="files" />);
  screen.getByRole("tab", { name: /^Files/ }).focus();
  await userEvent.keyboard("{ArrowRight}");
  expect(screen.getByTestId("open").textContent).toBe("agents");
  expect(document.activeElement).toBe(screen.getByRole("tab", { name: "Agents" }));
  await userEvent.keyboard("{ArrowLeft}{ArrowLeft}");
  expect(screen.getByTestId("open").textContent, "it wraps around").toBe("tasks");
  await userEvent.click(screen.getByRole("button", { name: "Close the side panel" }));
  expect(screen.getByTestId("open").textContent).toBe("closed");
  expect(screen.getByRole("navigation", { name: "Side panel" })).toBeTruthy();
});

it("shows no rail where the panel covers the thread", () => {
  render(<Panel covers />);
  expect(screen.queryByRole("navigation", { name: "Side panel" })).toBeNull();
  expect(screen.queryByRole("complementary", { name: "Side panel" })).toBeNull();
});

it("falls back to the first tab when asked for one this thread does not have", () => {
  render(<Panel start="desktop" />);
  expect(screen.getByTestId("open").textContent).toBe("files");
});

it("remembers the width a viewer chose", async () => {
  const { unmount } = render(<Panel start="files" />);
  const handle = screen.getByRole("separator", { name: "Resize the side panel" });
  handle.focus();
  await userEvent.keyboard("{ArrowLeft}");
  const wider = Number(handle.getAttribute("aria-valuenow"));
  expect(wider, "ArrowLeft widens it").toBeGreaterThanOrEqual(320);
  unmount();
  render(<Panel start="files" />);
  expect(Number(screen.getByRole("separator", { name: "Resize the side panel" }).getAttribute("aria-valuenow"))).toBe(wider);
});
