import { render, screen, cleanup } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, expect, it } from "vitest";
import { TaskEvidence } from "../src/components/TaskEvidence";

afterEach(cleanup);

it("shows an empty state for a task with no linked evidence", () => {
  render(<MemoryRouter><TaskEvidence taskId={42} items={[]} /></MemoryRouter>);
  expect(screen.getByRole("region", { name: "Evidence for task #42" })).toBeTruthy();
  expect(screen.getByText("No linked evidence available to you.")).toBeTruthy();
});

it("shows the recorded status and source for each linked item", () => {
  render(<MemoryRouter><TaskEvidence taskId={42} items={[
    { id: "a", title: "Note", excerpt: "A claim", status: "asserted", source: { kind: "team_note", team: "acme", noteId: 1 } },
    { id: "b", title: "Memory", excerpt: "A reviewed claim", status: "verified", source: { kind: "thread", threadId: "abc", level: 0, idx: 1, eventSeq: 8 } },
  ]} /></MemoryRouter>);
  expect(screen.getByText("asserted")).toBeTruthy();
  expect(screen.getByText("verified")).toBeTruthy();
  expect(screen.getAllByRole("link", { name: "Open source" }).map(a => a.getAttribute("href"))).toEqual(["/notes/acme#note-1", "/threads/abc#event-8"]);
});
