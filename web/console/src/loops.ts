/** Loops as the console shows them (docs/plans/loops.md, phase 2): the
 * starting prompt, what each state means, and what an iteration's check
 * said. Pure, so it is tested without a browser. */
import type { Loop, LoopIteration, LoopState } from "./types";

/** The prompt a new loop starts from. It follows the original loop's habits:
 * state in files, one item per iteration, search first, tests, commit.
 * Hearth does not require this layout; a person edits it freely. */
export const STARTING_PROMPT = `Work from PLAN.md, the plan, and specs/, which say what the result must do. Keep both up to date.

1. Read PLAN.md and pick the most important item not done yet. Do that one item only.
2. Before writing anything, search the code for it. Do not assume it is missing.
3. Write the real thing: no placeholders and no stubs.
4. Run that item's tests and fix what fails.
5. Update PLAN.md: mark the item done, and add anything you found that needs doing.
6. Commit, with a message that says what changed.

If there is no PLAN.md yet, write it from specs/ and commit it.`;

export const LOOP_STATE: Record<LoopState, { label: string; tone: "ok" | "idle" | "busy" | "warn" }> = {
  running: { label: "Running", tone: "busy" },
  paused: { label: "Paused", tone: "idle" },
  stopping: { label: "Stopping", tone: "busy" },
  passed: { label: "Passed", tone: "ok" },
  exhausted: { label: "Out of iterations or tokens", tone: "warn" },
  stalled: { label: "Stalled: no progress", tone: "warn" },
  stopped: { label: "Stopped", tone: "idle" },
  failed: { label: "Failed", tone: "warn" },
};

/** Whether the loop may still start iterations. */
export function isOpen(state: LoopState): boolean {
  return state === "running" || state === "paused" || state === "stopping";
}

/** Tokens the loop may still spend; never below zero. */
export function budgetLeft(l: Pick<Loop, "token_budget" | "tokens_used">): number {
  return Math.max(0, l.token_budget - l.tokens_used);
}

/** What the exit check said after an iteration. */
export function checkResult(it: Pick<LoopIteration, "exit_status">): { label: string; passed: boolean } {
  if (it.exit_status === null) return { label: "did not finish", passed: false };
  if (it.exit_status === 0) return { label: "passed", passed: true };
  return { label: `exit ${it.exit_status}`, passed: false };
}

/** How many iterations have started, of the cap. */
export function progress(l: Pick<Loop, "current" | "max_iterations">): string {
  const n = l.current?.number ?? 0;
  return `${n} of ${l.max_iterations} iteration${l.max_iterations === 1 ? "" : "s"}`;
}
