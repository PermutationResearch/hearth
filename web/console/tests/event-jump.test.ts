import { expect, it, vi } from "vitest";
import { jumpToSourceEvent } from "../src/eventJump";

it("opens the named event in the selected conversation only", () => {
  const other = document.createElement("ol");
  const list = document.createElement("ol");
  other.innerHTML = '<li data-search-key="user-8"></li>';
  list.innerHTML = '<li data-search-key="user-8"></li><li data-search-key="agent-9"></li>';
  const wrong = vi.fn();
  const right = vi.fn();
  other.firstElementChild!.scrollIntoView = wrong;
  list.lastElementChild!.scrollIntoView = right;
  expect(jumpToSourceEvent(list, "#event-9")).toBe(true);
  expect(right).toHaveBeenCalledOnce();
  expect(wrong).not.toHaveBeenCalled();
  expect(jumpToSourceEvent(list, "#event-100")).toBe(false);
  expect(jumpToSourceEvent(list, "#event-9] bad")).toBe(false);
});
