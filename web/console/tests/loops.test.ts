import { describe, expect, it } from "vitest";
import { budgetLeft, checkResult, isOpen, LOOP_STATE, progress, STARTING_PROMPT } from "../src/loops";
import type { LoopState } from "../src/types";

describe("loops", () => {
  it("the starting prompt keeps the original loop's habits", () => {
    // docs/plans/loops.md: plan in PLAN.md, specs in specs/, one item,
    // search before writing, the item's tests, update the plan, commit.
    for (const habit of ["PLAN.md", "specs/", "one item only", "search the code", "tests", "Update PLAN.md", "Commit"]) {
      expect(STARTING_PROMPT, habit).toContain(habit);
    }
  });

  it("the budget left never goes below zero", () => {
    expect(budgetLeft({ token_budget: 100, tokens_used: 30 })).toBe(70);
    expect(budgetLeft({ token_budget: 100, tokens_used: 130 }), "a last iteration may overrun").toBe(0);
  });

  it("only exit 0 is a passing check", () => {
    expect(checkResult({ exit_status: 0 })).toEqual({ label: "passed", passed: true });
    expect(checkResult({ exit_status: 2 })).toEqual({ label: "exit 2", passed: false });
    expect(checkResult({ exit_status: null })).toEqual({ label: "did not finish", passed: false });
  });

  it("counts the iterations started, of the cap", () => {
    expect(progress({ current: null, max_iterations: 1 })).toBe("0 of 1 iteration");
    expect(progress({ current: { thread: "t", number: 4, state: "idle" }, max_iterations: 10 })).toBe("4 of 10 iterations");
  });

  it("a loop is open while it runs, waits or stops; every state has a label", () => {
    const states = Object.keys(LOOP_STATE) as LoopState[];
    expect(states.filter(isOpen)).toEqual(["running", "paused", "stopping"]);
    expect(states).toHaveLength(8);
  });
});
