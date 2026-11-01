import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { Chip, chipTone, TONES, WaitsOnYou } from "../src/session/chips";
import { StatusBar } from "../src/session/StatusBar";
import type { Thread } from "../src/types";

afterEach(cleanup);

const thread = { id: "th1", state: "running", tokens_used: 18_200 } as unknown as Thread;

it("gives a workstream the same tint every time, one of the eight", () => {
  for (const key of ["th-1", "Check the console tests", "a", ""]) {
    const tone = chipTone(key);
    expect(tone, key).toBe(chipTone(key));
    expect(tone >= 1 && tone <= TONES, `${key}: ${tone}`).toBe(true);
  }
  const tones = new Set(Array.from({ length: 64 }, (_, i) => chipTone(`thread-${i}`)));
  expect(tones.size, "64 threads spread over the tints").toBe(TONES);
});

it("names what a chip and the badge mean, not only colours them", () => {
  render(<><Chip tone={3}>Core simplification</Chip><WaitsOnYou /><WaitsOnYou count={2} /></>);
  expect(screen.getByText("Core simplification").className).toBe("chip tone-3");
  expect(screen.getByText("waits on you")).toBeTruthy();
  expect(screen.getByText("2 wait on you")).toBeTruthy();
});

it("says what waits on the person and whether the view is live, quietly", () => {
  const { rerender, container } = render(<StatusBar t={thread} events={[]} waiting={1} connected />);
  const bar = screen.getByLabelText("Thread status");
  expect(bar.textContent).toContain("1 waits on you");
  expect(bar.textContent).toContain("Working");
  expect(bar.textContent).toContain("18k tokens");
  expect(bar.textContent).toContain("Live");
  expect(container.querySelector("[aria-live]"), "passive: not announced").toBeNull();
  rerender(<StatusBar t={thread} events={[]} waiting={0} connected={false} />);
  expect(bar.textContent).toContain("Nothing waits on you");
  expect(bar.textContent).toContain("Reconnecting");
});
